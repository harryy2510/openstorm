//! Oxlint the editor's current snapshot, with no writes to project files.

use std::{
    ffi::OsStr,
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use oxc_allocator::Allocator;
use oxc_diagnostics::Severity;
use oxc_linter::{
    ConfigStore, ConfigStoreBuilder, ExternalPluginStore, FixKind, LintOptions, LintRunner,
    LintServiceOptions, Linter, Message, Oxlintrc, PossibleFixes, RuntimeFileSystem,
};
use oxc_parser::Source;
use oxc_span::SourceType;

mod child;
mod snapshot;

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

fn select_executable(
    configured: Option<&OsStr>,
    current_exe: impl FnOnce() -> io::Result<PathBuf>,
) -> Result<PathBuf, String> {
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
            executable(&path.join("tsgolint"))
        } else {
            executable(path)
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
    Ok(selected)
}

/// Native rules run in process. Only opted-in projects need a lint helper.
pub fn lint(root: &Path, path: &Path, source: &str) -> Result<Vec<Finding>, String> {
    lint_cancellable(root, path, source, &AtomicBool::new(false))
}

/// Run on the background analysis worker. Set `cancelled` when replacing the snapshot.
pub fn lint_cancellable(
    root: &Path,
    path: &Path,
    source: &str,
    cancelled: &AtomicBool,
) -> Result<Vec<Finding>, String> {
    let report = lint_report(root, path, source, cancelled)?;
    match report.helper_error {
        Some(error) => Err(error),
        None => Ok(report.findings),
    }
}

/// A helper failure must not discard the independent in-process pass.
pub struct LintReport {
    pub findings: Vec<Finding>,
    pub helper_error: Option<String>,
}

pub fn lint_report(
    root: &Path,
    path: &Path,
    source: &str,
    cancelled: &AtomicBool,
) -> Result<LintReport, String> {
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
    let config = builder
        .build(&mut plugins)
        .map_err(|error| error.to_string())?;
    let config = ConfigStore::new(config, Default::default(), plugins);
    let resolved = type_aware.then(|| config.resolve(path));
    let linter =
        Linter::new(LintOptions::default(), config, None).with_fix(FixKind::SafeFixOrSuggestion);
    let runner = LintRunner::builder(LintServiceOptions::new(root), linter)
        .with_type_aware(false)
        .with_silent(true)
        .with_fix_kind(FixKind::SafeFixOrSuggestion)
        .build()?;
    let mut findings: Vec<_> = runner
        .run_source(&path_arg, &filesystem)?
        .into_iter()
        .filter_map(|message| finding(message, source))
        .collect();
    let mut helper_error = None;
    if let Some(config) = resolved {
        let run = || {
            let configured = std::env::var_os(OVERRIDE);
            let helper = select_executable(configured.as_deref(), || {
                if cfg!(target_os = "macos") {
                    std::env::current_exe()
                } else {
                    Err(io::Error::other(format!("Set {OVERRIDE} outside macOS")))
                }
            })?;
            let directives = runner.directives_coordinator().take(path);
            let request = snapshot::Request::new(path, source, &config, directives)?;
            let output = child::run(&helper, &request.input, cancelled, Duration::from_secs(10))?;
            request.decode(&output)
        };
        match run() {
            Ok(typed) => findings.extend(typed),
            Err(error) => helper_error = Some(error),
        }
    }
    findings.sort_unstable_by(|a, b| {
        (a.range.start, a.range.end, &a.code).cmp(&(b.range.start, b.range.end, &b.code))
    });
    findings.truncate(MAX_FINDINGS);
    Ok(LintReport {
        findings,
        helper_error,
    })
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
        assert_eq!(select_executable(None, launch).unwrap(), binary);
        assert!(select_executable(None, launch).unwrap().is_absolute());

        let dir = root.join("custom bin");
        let file = dir.join("tsgolint");
        let custom = root.join("renamed");
        helper(&file);
        helper(&custom);
        let explicit = |path: &Path| select_executable(Some(path.as_os_str()), launch);
        assert_eq!(explicit(&custom).unwrap(), custom);
        assert_eq!(explicit(&dir).unwrap(), file);
        assert!(explicit(&dir).unwrap().is_absolute());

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
            assert_eq!(select_executable(None, launch).unwrap(), binary);
        }

        helper(&dir.join("tsrs-lint"));
        assert_eq!(explicit(&file).unwrap(), file);
        assert_eq!(explicit(&dir).unwrap(), file);
        assert_ne!(explicit(&dir).unwrap(), dir.join("tsrs-lint"));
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
        assert_eq!(select_executable(None, || Ok(link)).unwrap(), binary);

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

    #[cfg(unix)]
    fn script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;

        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lint_snapshot() {
        let name = "lint_snapshot";
        if std::env::var_os("OPENSTORM_LINT_CASE").as_deref() != Some(OsStr::new(name)) {
            let bin = fixture("snapshot bin");
            helper(&bin.join("tsrs-lint"));
            script(
                &bin.join("tsgolint"),
                r#"#!/usr/bin/python3 -I
import json, struct, sys
assert sys.argv[1:] == ["headless", "-fix", "-fix-suggestions"]
request = json.load(sys.stdin)
assert request["version"] == 2
config, = request["configs"]
path, = config["file_paths"]
rules = {entry["name"]: entry for entry in config["rules"]}
assert rules["no-floating-promises"]["options"]["ignoreVoid"] is False
assert "await-thenable" not in rules and "no-debugger" not in rules
source = request["source_overrides"][path].encode()
assert open(path, "rb").read() == b"saved();"
assert source.endswith(b"build();\r\n")
first, last = source.index(b"build()"), source.rindex(b"build()")
assert first < last
def frame(item):
    payload = json.dumps(item).encode()
    sys.stdout.buffer.write(struct.pack("<IB",len(payload),1)+payload)
def send(rule, pos, label=False):
    span = {"pos":pos, "end":pos+7}
    frame({
        "kind":0, "rule":rule, "file_path":path,
        "message":{"id":"pending", "description":"pending promise"},
        "range":{"pos":0,"end":0} if label else span,
        "labeled_ranges":[{"range":span,"label":"call"}],
        "fixes":[{"range":{"pos":pos,"end":pos},"text":"void "}],
        "suggestions":[{"message":{"id":"wrap","description":"wrap the call"},
                        "fixes":[{"range":{"pos":pos+7,"end":pos+7},"text":")"},
                                 {"range":{"pos":pos,"end":pos},"text":"use("}]}]
    })
rocket = source.index("🚀".encode())
if b"bad-span" in source or b"bad-edit" in source:
    span = {"pos":last, "end":last+7}
    edit = {"pos":rocket, "end":rocket+4}
    if b"bad-span" in source:
        span["pos"] = rocket+1
    else:
        edit["end"] = rocket+1
    frame({"kind":0, "rule":"no-floating-promises", "file_path":path,
           "message":{"id":"pending", "description":"pending promise"},
           "range":span, "fixes":[{"range":edit, "text":""}]})
    sys.exit(0)
deletion = {"range":{"pos":0,"end":1}, "text":""}
frame({"kind":1, "file_path":path+".other.ts", "range":{"pos":0,"end":1},
       "message":{"id":"internal","description":"foreign diagnostic"},
       "fixes":[deletion],
       "suggestions":[{"message":{"id":"delete","description":"delete"},
                       "fixes":[deletion]}]})
send("no-floating-promises", first, True)
send("no-floating-promises", last)
send("await-thenable", last)
"#,
            );
            assert!(isolated(name, &[Some(bin.as_os_str())]));
            fs::remove_dir_all(bin).unwrap();
            return;
        }

        let root = Path::new("../project").canonicalize().unwrap();
        let path = root.join("source.ts");
        fs::write(&path, "saved();").unwrap();
        fs::write(
            root.join(".oxlintrc.json"),
            r#"{
                "options":{"typeAware":true},
                "rules":{"no-debugger":"error","typescript/no-floating-promises":"error"},
                "overrides":[{"files":["**/*.ts"],"rules":{
                    "typescript/no-floating-promises":["warn",{"ignoreVoid":false}],
                    "typescript/await-thenable":"off"
                }}]
            }"#,
        )
        .unwrap();
        let source = concat!(
            "debugger; // 🚀\r\n",
            "// eslint-disable-next-line @typescript-eslint/no-floating-promises\r\n",
            "build();\r\n",
            "build();\r\n",
        );
        for case in ["bad-span", "bad-edit"] {
            let malformed = source.replace('🚀', &format!("🚀 {case}"));
            let error = lint(&root, &path, &malformed).unwrap_err();
            assert_eq!(error, "Invalid tsgolint frame", "{case}");
            assert_eq!(fs::read(&path).unwrap(), b"saved();");
            let recovered = lint(&root, &path, source).unwrap();
            assert!(
                recovered
                    .iter()
                    .any(|f| f.code.contains("no-floating-promises"))
            );
            assert_eq!(fs::read(&path).unwrap(), b"saved();");
        }
        let findings = lint(&root, &path, source).unwrap();
        let internal = findings
            .iter()
            .find(|f| f.code == "typescript(internal)")
            .unwrap();
        assert_eq!(internal.range, 0..0);
        assert!(internal.fixes.is_empty());
        let debugger = findings.iter().find(|f| f.code.contains("no-debugger"));
        assert!(debugger.unwrap().error);
        assert!(!findings.iter().any(|f| f.code.contains("await-thenable")));
        let calls: Vec<_> = findings
            .iter()
            .filter(|f| f.code.contains("no-floating-promises"))
            .collect();
        assert_eq!(calls.len(), 1);
        let call = calls[0];
        let pos = source.rfind("build()").unwrap();
        assert_eq!(call.range, pos..pos + 7);
        assert!(!call.error);
        assert_eq!(call.fixes.len(), 2);
        assert_eq!(call.fixes[0].range, pos..pos);
        assert_eq!(call.fixes[0].replacement, "void ");
        assert_eq!(call.fixes[1].range, call.range);
        assert_eq!(call.fixes[1].replacement, "use(build())");
        assert_eq!(call.fixes[1].title.as_deref(), Some("wrap the call"));
        assert_eq!(fs::read(path).unwrap(), b"saved();");
        fs::write("../finished", "").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lint_child_limits() {
        use std::{os::unix::fs::symlink, sync::mpsc, thread, time::Instant};

        use rustix::process::{Pid, test_kill_process};

        let root = fixture("limits");
        let binary = root.join("tsgolint");
        // A concurrent fork can inherit a writer to a generated executable (ETXTBSY).
        let helper = Path::new("src/lint/limits.sh").canonicalize().unwrap();
        symlink(helper, &binary).unwrap();
        let case = root.join("tsgolint.case");
        let path = root.join("file.ts");
        let source = "x".repeat(512 * 1024);
        let mut plugins = ExternalPluginStore::new(false);
        let config = ConfigStoreBuilder::default().build(&mut plugins).unwrap();
        let config = ConfigStore::new(config, Default::default(), plugins);
        let state = config.resolve(&path);
        let request = snapshot::Request::new(&path, &source, &state, None).unwrap();
        let input = &request.input;
        let normal = Duration::from_secs(10);
        let run = |timeout, cancelled: &AtomicBool| {
            let before = child::JOINED.get();
            let result = child::run(&binary, input, cancelled, timeout);
            let error = result.as_ref().err();
            assert_eq!(child::JOINED.get(), before + 1, "{error:?}");
            result.and_then(|bytes| request.decode(&bytes))
        };
        let recover = || {
            let payload = r#"{"kind":1,"message":{"id":"ok","description":"recovered"}}"#;
            let size = payload.len();
            assert!(size < 256);
            let body = format!(
                "/bin/cat >/dev/null\nprintf '\\{size:03o}\\000\\000\\000\\001{payload}'\n"
            );
            fs::write(&case, body).unwrap();
            let result = run(normal, &AtomicBool::new(false)).unwrap();
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].message, "recovered");
        };

        for cancel in [true, false] {
            let stall = "echo $$ > \"$0.pid\"\nexec /bin/sleep 30\n";
            fs::write(&case, stall).unwrap();
            let pid_file = root.join("tsgolint.pid");
            let cancelled = AtomicBool::new(false);
            let short = Duration::from_secs(1);
            let timeout = if cancel { normal } else { short };
            let (done, completion) = mpsc::channel();
            thread::scope(|scope| {
                scope.spawn(|| {
                    let before = child::JOINED.get();
                    let error = child::run(&binary, input, &cancelled, timeout).unwrap_err();
                    assert_eq!(child::JOINED.get(), before + 1, "{error}");
                    done.send(error).unwrap();
                });
                let start = Instant::now();
                let pid = loop {
                    if let Ok(text) = fs::read_to_string(&pid_file)
                        && let Ok(raw) = text.trim().parse()
                    {
                        break Pid::from_raw(raw).unwrap();
                    }
                    assert!(start.elapsed() < normal, "helper did not start");
                    thread::sleep(Duration::from_millis(5));
                };
                if cancel {
                    cancelled.store(true, Ordering::Release);
                }
                let error = completion.recv_timeout(Duration::from_secs(3)).unwrap();
                let expected = if cancel { "cancelled" } else { "timed out" };
                assert!(error.contains(expected), "{error}");
                assert_eq!(test_kill_process(pid), Err(rustix::io::Errno::SRCH));
            });
            fs::remove_file(pid_file).unwrap();
            recover();
        }

        for (command, expected) in [
            ("exec /usr/bin/yes", "output limit"),
            ("exec /usr/bin/yes >&2", "output limit"),
            ("/bin/cat >/dev/null; exit 23", "23"),
            (r"printf '\377\377\377\377\001'", "frame"),
            (r"printf '\001\000\000\000\001{'", "frame"),
            (r"printf '\000\000'", "frame"),
        ] {
            let read = if expected == "frame" {
                "/bin/cat >/dev/null"
            } else {
                ":"
            };
            let body = format!("{read}\n{command}\n");
            fs::write(&case, body).unwrap();
            let error = run(normal, &AtomicBool::new(false)).unwrap_err();
            assert!(error.contains(expected) && error.len() < 512, "{error}");
            recover();
        }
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
        let source = format!(
            "{saved}// 🚀\n// oxlint-disable-next-line no-floating-promises\nbuild();\nbuild();\n"
        );
        let findings = lint(&root, &path, &source).unwrap();
        let calls: Vec<_> = findings
            .iter()
            .filter(|f| f.code.contains("no-floating-promises"))
            .collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].range.start, source.rfind("build()").unwrap());
        assert_eq!(fs::read_to_string(path).unwrap(), saved);
        fs::remove_dir_all(root).unwrap();
    }
}
