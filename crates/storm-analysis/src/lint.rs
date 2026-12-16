//! Oxlint the editor's current snapshot, with no writes to project files.

use std::{
    ffi::OsStr,
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use oxc_allocator::Allocator;
use oxc_diagnostics::Severity;
use oxc_linter::{
    ConfigStore, ConfigStoreBuilder, ExternalPluginStore, FixKind, LintOptions, LintRunner,
    LintServiceOptions, Linter, Message, Oxlintrc, PossibleFixes, RuntimeFileSystem,
};
use oxc_parser::Source;
use oxc_span::SourceType;

const MAX_FINDINGS: usize = 512;

#[derive(Clone, Debug)]
pub struct Finding {
    pub range: Range<usize>,
    pub message: String,
    pub code: String,
    pub error: bool,
    pub fixes: Vec<Fix>,
}

#[derive(Clone, Debug)]
pub struct Fix {
    pub range: Range<usize>,
    pub replacement: String,
    pub title: Option<String>,
}

struct Document<'a> {
    path: &'a Path,
    source: &'a str,
}

impl RuntimeFileSystem for Document<'_> {
    fn read_source<'a>(
        &self,
        path: &Path,
        source_type: SourceType,
        allocator: &'a Allocator,
    ) -> io::Result<Source<'a>> {
        if path == self.path {
            Ok(Source::from_str(self.source, source_type, allocator))
        } else {
            Source::read_from_file_with_source_type(path, source_type, allocator)
        }
    }

    fn write_file(&self, _: &Path, _: &str) -> io::Result<()> {
        Err(io::Error::other("linting an editor snapshot is read-only"))
    }
}

const OVERRIDE: &str = "OXLINT_TSGOLINT_PATH";
const RESOURCE: &str = "Contents/Resources/tsgolint/tsgolint";

fn executable(path: &Path) -> Result<PathBuf, String> {
    let path = path
        .canonicalize()
        .map_err(|error| format!("Cannot locate tsgolint: {error}"))?;
    let metadata = path
        .metadata()
        .map_err(|error| format!("Cannot inspect tsgolint: {error}"))?;
    if !metadata.is_file() {
        return Err("Expected a regular tsgolint file".into());
    }
    #[cfg(unix)]
    rustix::fs::access(&path, rustix::fs::Access::EXEC_OK)
        .map_err(|error| format!("tsgolint is not executable: {error}"))?;
    Ok(path)
}

#[derive(Debug)]
struct Selection<'a> {
    path: PathBuf,
    origin: Origin<'a>,
}

#[derive(Debug)]
enum Origin<'a> {
    File,
    Directory(&'a Path),
    Bundle,
}

fn select_executable(
    configured: Option<&OsStr>,
    current_exe: impl FnOnce() -> io::Result<PathBuf>,
) -> Result<Selection<'_>, String> {
    #[cfg(all(test, unix))]
    tests::DISCOVERIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    if let Some(value) = configured {
        let path = Path::new(value);
        if !path.is_absolute() || value.to_str().is_none() {
            return Err(format!("{OVERRIDE} requires an absolute Unicode path"));
        }
        let metadata = path
            .metadata()
            .map_err(|error| format!("Cannot inspect {OVERRIDE}: {error}"))?;
        return if metadata.is_dir() {
            Ok(Selection {
                path: executable(&path.join("tsgolint"))?,
                origin: Origin::Directory(path),
            })
        } else {
            Ok(Selection {
                path: executable(path)?,
                origin: Origin::File,
            })
        };
    }

    let app = current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(|error| format!("Cannot locate OpenStorm: {error}"))?;
    let bundle = app
        .ancestors()
        .nth(3)
        .filter(|root| root.extension() == Some(OsStr::new("app")))
        .filter(|root| root.join("Contents/MacOS/openstorm") == app)
        .ok_or_else(|| format!("Run OpenStorm from its Mac app bundle or set {OVERRIDE}"))?;
    let expected = bundle.join(RESOURCE);
    let selected = executable(&expected)?;
    if selected != expected {
        return Err("Expected tsgolint at its exact bundled location".into());
    }
    Ok(Selection {
        path: selected,
        origin: Origin::Bundle,
    })
}

// The pinned runner reads the environment itself. Until T92 can pass the
// selected file directly, only enable it for an unambiguous explicit path.
fn require_explicit_runner(
    configured: Option<&OsStr>,
    current_exe: impl FnOnce() -> io::Result<PathBuf>,
) -> Result<(), String> {
    let selected = select_executable(configured, current_exe)?;
    match selected.origin {
        Origin::Bundle => Err("Bundled type-aware lint requires child supervision".into()),
        Origin::Directory(dir) if dir.join("tsrs-lint").is_file() => {
            let path = selected.path.display();
            Err(format!("Set {OVERRIDE} to the file {path}"))
        }
        Origin::Directory(_) | Origin::File => Ok(()),
    }
}

/// Native rules run in process. Only opted-in projects need a lint helper.
pub fn lint(root: &Path, path: &Path, source: &str) -> Result<Vec<Finding>, String> {
    let path_arg = [Arc::from(path.as_os_str())];
    let filesystem = Document { path, source };
    let mut plugins = ExternalPluginStore::new(false);
    let config_file = root.join(".oxlintrc.json");
    let (builder, type_aware) = if config_file.is_file() {
        let config = Oxlintrc::from_file(&config_file).map_err(|error| error.to_string())?;
        let type_aware = config.options.type_aware == Some(true);
        (
            ConfigStoreBuilder::from_oxlintrc(false, config, None, &mut plugins, None)
                .map_err(|error| error.to_string())?,
            type_aware,
        )
    } else {
        (ConfigStoreBuilder::default(), false)
    };
    if type_aware {
        require_explicit_runner(std::env::var_os(OVERRIDE).as_deref(), || {
            if cfg!(target_os = "macos") {
                std::env::current_exe()
            } else {
                Err(io::Error::other(format!("Set {OVERRIDE} outside macOS")))
            }
        })?;
    }
    let config = builder
        .build(&mut plugins)
        .map_err(|error| error.to_string())?;
    let config = ConfigStore::new(config, Default::default(), plugins);
    let linter =
        Linter::new(LintOptions::default(), config, None).with_fix(FixKind::SafeFixOrSuggestion);
    let runner = LintRunner::builder(LintServiceOptions::new(root), linter)
        .with_type_aware(type_aware)
        .with_silent(true)
        .with_fix_kind(FixKind::SafeFixOrSuggestion)
        .build()?;
    let mut findings: Vec<_> = runner
        .run_source(&path_arg, &filesystem)?
        .into_iter()
        .filter_map(|message| finding(message, source))
        .collect();
    findings.sort_unstable_by(|a, b| {
        (a.range.start, a.range.end, &a.code).cmp(&(b.range.start, b.range.end, &b.code))
    });
    findings.truncate(MAX_FINDINGS);
    Ok(findings)
}

fn finding(message: Message, source: &str) -> Option<Finding> {
    let range = message.span.start as usize..message.span.end as usize;
    source.get(range.clone())?;
    let fixes = match message.fixes {
        PossibleFixes::None => Vec::new(),
        PossibleFixes::Single(fix) => vec![fix],
        PossibleFixes::Multiple(fixes) => fixes,
    };
    Some(Finding {
        range,
        message: message.error.message.chars().take(500).collect(),
        code: message.error.code.to_string(),
        error: message.error.severity == Severity::Error,
        fixes: fixes
            .into_iter()
            .filter_map(|fix| {
                let range = fix.span.start as usize..fix.span.end as usize;
                let original = source.get(range.clone())?;
                (fix.content.len() <= 64 * 1024 && fix.content != original).then(|| Fix {
                    range,
                    replacement: fix.content.into_owned(),
                    title: fix.message.map(|title| title.into_owned()),
                })
            })
            .take(8)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    use super::*;

    // Assertions run in a fresh --exact child, isolated from other lint tests.
    #[cfg(unix)]
    pub(super) static DISCOVERIES: AtomicU64 = AtomicU64::new(0);

    fn fixture(name: &str) -> std::path::PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "openstorm-lint-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        root.canonicalize().unwrap()
    }

    #[cfg(unix)]
    fn helper(path: &Path) {
        use std::os::unix::fs::PermissionsExt;

        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\necho ran >> \"$LINT_MARKER\"\nexit 1\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lint_selection() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

        let root = fixture("selection");
        let bundle = root.join("Other Applications/Storm Preview.app");
        let app = bundle.join("Contents/MacOS/openstorm");
        let binary = bundle.join("Contents/Resources/tsgolint/tsgolint");
        helper(&app);
        let launch = || Ok(app.clone());
        assert!(select_executable(None, launch).is_err());
        helper(&binary);
        assert_eq!(select_executable(None, launch).unwrap().path, binary);
        assert!(require_explicit_runner(None, launch).is_err());

        let dir = root.join("custom bin");
        let file = dir.join("tsgolint");
        let custom = root.join("renamed");
        helper(&file);
        helper(&custom);
        let explicit = |path: &Path| {
            select_executable(Some(path.as_os_str()), launch).map(|selection| selection.path)
        };
        assert_eq!(explicit(&custom).unwrap(), custom);
        assert_eq!(explicit(&dir).unwrap(), file);
        assert!(require_explicit_runner(Some(dir.as_os_str()), launch).is_ok());

        // Root may execute a file with only the other-execute bit set.
        if file.metadata().unwrap().uid() != 0 {
            fs::set_permissions(&file, fs::Permissions::from_mode(0o645)).unwrap();
            assert!(explicit(&file).is_err());
            assert!(explicit(&dir).is_err());
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o645)).unwrap();
            assert!(select_executable(None, launch).is_err());
            for path in [&file, &binary] {
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
            assert_eq!(explicit(&file).unwrap(), file);
            assert_eq!(explicit(&dir).unwrap(), file);
            assert_eq!(select_executable(None, launch).unwrap().path, binary);
        }

        helper(&dir.join("tsrs-lint"));
        assert!(require_explicit_runner(Some(file.as_os_str()), launch).is_ok());
        assert_eq!(explicit(&dir).unwrap(), file);
        assert!(require_explicit_runner(Some(dir.as_os_str()), launch).is_err());
        fs::remove_file(&file).unwrap();
        assert!(explicit(&dir).is_err());
        assert!(explicit(&file).is_err());
        assert!(explicit(Path::new("")).is_err());
        assert!(explicit(Path::new("./tsgolint")).is_err());
        let invalid = root.join(OsStr::from_bytes(b"bad-\xff"));
        assert!(explicit(&invalid).unwrap_err().contains("Unicode"));

        helper(&root.join("Plain/Contents/Resources/tsgolint/tsgolint"));
        for name in [
            "openstorm",
            "Plain/Contents/MacOS/openstorm",
            "Bad.app/bin/openstorm",
            "Other Applications/Storm Preview.app/Contents/MacOS/renamed",
        ] {
            let outside = root.join(name);
            helper(&outside);
            assert!(select_executable(None, || Ok(outside)).is_err());
        }
        let link = root.join("openstorm-link");
        symlink(&app, &link).unwrap();
        assert_eq!(select_executable(None, || Ok(link)).unwrap().path, binary);

        fs::remove_file(&binary).unwrap();
        fs::create_dir(&binary).unwrap();
        assert!(select_executable(None, launch).is_err());
        fs::remove_dir(&binary).unwrap();
        fs::write(&binary, "not executable").unwrap();
        assert!(select_executable(None, launch).is_err());
        assert!(explicit(&binary).is_err());
        fs::remove_file(&binary).unwrap();
        symlink(&custom, &binary).unwrap();
        assert!(select_executable(None, launch).is_err());
        let resources = bundle.join("Contents/Resources");
        fs::remove_dir_all(&resources).unwrap();
        helper(&root.join("escape/tsgolint/tsgolint"));
        symlink(root.join("escape"), resources).unwrap();
        assert!(select_executable(None, launch).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    // Re-enter just this test with a private cwd and environment. Other tests
    // (including the real Linux smoke) never see the decoys or overrides.
    #[cfg(unix)]
    fn isolated(name: &str, overrides: &[Option<&OsStr>]) -> bool {
        use std::process::Command;

        if std::env::var_os("OPENSTORM_LINT_CASE").as_deref() == Some(OsStr::new(name)) {
            return false;
        }
        let root = fixture(name);
        let project = root.join("project");
        let cwd = root.join("cwd");
        let bin = root.join("bin");
        let marker = root.join("launched");
        let finished = root.join("finished");
        for dir in [
            project.join("node_modules/.bin"),
            root.join("node_modules/.bin"),
            cwd.clone(),
            bin.clone(),
        ] {
            for file in ["tsrs-lint", "tsgolint"] {
                helper(&dir.join(file));
            }
        }
        for value in overrides {
            let _ = fs::remove_file(project.join(".oxlintrc.json"));
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .arg("--exact")
                .arg(format!("lint::tests::{name}"))
                .current_dir(&cwd)
                .env("OPENSTORM_LINT_CASE", name)
                .env("LINT_MARKER", &marker)
                .env("PATH", &bin)
                .env_remove(OVERRIDE);
            if let Some(value) = value {
                child.env(OVERRIDE, value);
            }
            let status = child.status().unwrap();
            assert!(!marker.exists(), "a lint helper ran with {value:?}");
            assert!(status.success(), "{name} failed with {value:?}");
            fs::remove_file(&finished).expect("the selected test must run");
        }
        fs::remove_dir_all(root).unwrap();
        true
    }

    #[cfg(unix)]
    #[test]
    fn lint_decoys() {
        use std::os::unix::ffi::OsStrExt;

        if isolated(
            "lint_decoys",
            &[
                None,
                Some(OsStr::new("")),
                Some(OsStr::new("./tsgolint")),
                Some(OsStr::from_bytes(b"/bad-\xff")),
            ],
        ) {
            return;
        }
        let project = Path::new("../project").canonicalize().unwrap();
        fs::write(
            project.join(".oxlintrc.json"),
            r#"{"options":{"typeAware":true}}"#,
        )
        .unwrap();
        let path = project.join("source.ts");
        fs::write(&path, "debugger;").unwrap();
        let error = lint(&project, &path, "debugger;").unwrap_err();
        assert!(error.contains(OVERRIDE), "{error}");
        assert_eq!(DISCOVERIES.load(Ordering::Relaxed), 1);
        fs::write("../finished", "").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lint_denied_override() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let name = "lint_denied_override";
        if std::env::var_os("OPENSTORM_LINT_CASE").as_deref() != Some(OsStr::new(name)) {
            let dir = fixture("denied");
            let file = dir.join("tsgolint");
            helper(&file);
            if file.metadata().unwrap().uid() != 0 {
                fs::set_permissions(&file, fs::Permissions::from_mode(0o645)).unwrap();
                let overrides = [Some(file.as_os_str()), Some(dir.as_os_str())];
                assert!(isolated(name, &overrides));
            }
            fs::remove_dir_all(dir).unwrap();
            return;
        }

        let project = Path::new("../project").canonicalize().unwrap();
        fs::write(
            project.join(".oxlintrc.json"),
            r#"{"options":{"typeAware":true}}"#,
        )
        .unwrap();
        let path = project.join("source.ts");
        fs::write(&path, "debugger;").unwrap();
        let error = lint(&project, &path, "debugger;").unwrap_err();
        assert!(error.contains("not executable"), "{error}");
        assert_eq!(DISCOVERIES.load(Ordering::Relaxed), 1);
        fs::write("../finished", "").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lint_opt_out() {
        let relative = OsStr::new("./tsgolint");
        let broken = [Some(relative), Some(OsStr::new("/missing"))];
        if isolated("lint_opt_out", &broken) {
            return;
        }
        let project = Path::new("../project").canonicalize().unwrap();
        let path = project.join("source.ts");
        fs::write(&path, "").unwrap();
        let disabled = r#"{"options":{"typeAware":false}}"#;
        for config in [None, Some("{}"), Some(disabled)] {
            if let Some(config) = config {
                fs::write(project.join(".oxlintrc.json"), config).unwrap();
            }
            let findings = lint(&project, &path, "debugger;").unwrap();
            assert_eq!(DISCOVERIES.load(Ordering::Relaxed), 0, "{config:?}");
            assert!(findings.iter().any(|f| f.code.contains("no-debugger")));
        }
        fs::write("../finished", "").unwrap();
    }

    #[test]
    fn lint_uses_unsaved_text_and_project_configuration() {
        let root = fixture("snapshot");
        let path = root.join("source.ts");
        fs::write(&path, "const saved = 'unchanged';").unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"rules":{"no-debugger":"error"}}"#,
        )
        .unwrap();
        let source = "const icon = '🚀'; console.log(icon);\ndebugger;\n";
        let findings = lint(&root, &path, source).unwrap();
        let debugger = findings
            .iter()
            .find(|f| f.code.contains("no-debugger"))
            .unwrap();
        assert!(debugger.error);
        assert_eq!(&source[debugger.range.clone()], "debugger;");
        let fixed = source.replace("debugger;", "");
        assert!(
            !lint(&root, &path, &fixed)
                .unwrap()
                .iter()
                .any(|f| f.code.contains("no-debugger"))
        );
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "const saved = 'unchanged';"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires OXLINT_TSGOLINT_PATH pointing to the pinned tsgolint binary"]
    fn tsgolint_reports_type_aware_rule_against_the_current_snapshot() {
        let root = fixture("type-aware");
        let path = root.join("source.ts");
        let saved = "export async function build() {}\n";
        fs::write(&path, saved).unwrap();
        fs::write(root.join("tsconfig.json"), r#"{"include":["*.ts"]}"#).unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{"options":{"typeAware":true},"rules":{"typescript/no-floating-promises":"error"}}"#,
        )
        .unwrap();
        let source = format!("{saved}build();\n");
        let findings = lint(&root, &path, &source).unwrap();
        assert!(
            findings
                .iter()
                .any(|f| f.error && f.code.contains("no-floating-promises")),
            "{findings:?}"
        );
        assert!(
            !lint(&root, &path, saved)
                .unwrap()
                .iter()
                .any(|f| f.code.contains("no-floating-promises"))
        );
        assert_eq!(fs::read_to_string(path).unwrap(), saved);
        fs::remove_dir_all(root).unwrap();
    }
}
