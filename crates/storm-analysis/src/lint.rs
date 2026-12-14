//! Oxlint the editor's current snapshot, with no writes to project files.

use std::{io, ops::Range, path::Path, sync::Arc};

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

/// Run native rules in process. Type-aware rules use the explicitly
/// configured tsgolint binary only when the project opts into them.
pub fn lint(root: &Path, path: &Path, source: &str) -> Result<Vec<Finding>, String> {
    let path_arg = [Arc::from(path.as_os_str())];
    let filesystem = Document { path, source };
    let mut plugins = ExternalPluginStore::new(false);
    let config_file = root.join(".oxlintrc.json");
    let (builder, type_aware) = if config_file.is_file() {
        let config = Oxlintrc::from_file(&config_file).map_err(|error| error.to_string())?;
        let type_aware = config.options.type_aware == Some(true)
            && std::env::var_os("OXLINT_TSGOLINT_PATH").is_some();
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
