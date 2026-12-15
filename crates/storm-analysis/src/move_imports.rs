use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use crate::{Name, ProjectIndex, analyze, is_supported};

pub type ImportMoveEdits = BTreeMap<PathBuf, Vec<(Name, String)>>;

impl ProjectIndex {
    /// Plan edits against the old paths. The caller moves the file after preview validation.
    pub fn move_imports(
        &self,
        from: &Path,
        to: &Path,
        open: &BTreeMap<PathBuf, String>,
        cancel: &AtomicBool,
    ) -> Result<ImportMoveEdits, String> {
        let from = self
            .index_path(from)
            .ok_or("Source is outside the project.")?;
        let to = self
            .index_path(to)
            .ok_or("Destination is outside the project.")?;
        let destination = to.parent().ok_or("Choose a destination folder.")?;
        if destination.canonicalize().ok().as_deref() != Some(destination) {
            return Err("Choose an existing project folder without symbolic links.".into());
        }
        match std::fs::symlink_metadata(&to) {
            Ok(_) => return Err(format!("{} already exists.", to.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        if !is_supported(&from) || from.extension() != to.extension() {
            return Err("Keep the original JavaScript or TypeScript extension.".into());
        }
        if from.canonicalize().ok().as_deref() != Some(from.as_path()) {
            return Err("Choose a source file without symbolic links.".into());
        }
        let paths: BTreeSet<_> = self
            .dependents(&from)
            .map(Path::to_path_buf)
            .chain(open.keys().filter_map(|path| self.index_path(path)))
            .chain(std::iter::once(from.clone()))
            .collect();
        let mut edits = BTreeMap::new();
        for path in paths {
            if cancel.load(Ordering::Acquire) {
                return Err("Move preview cancelled.".into());
            }
            let Some(text) = open
                .get(&path)
                .map(String::as_str)
                .or_else(|| self.indexed_source(&path))
            else {
                if path == from {
                    return Err("The source file is outside the analysis index.".into());
                }
                continue;
            };
            let Some(facts) = analyze(&path, text) else {
                continue;
            };
            if facts.fatal_syntax_error && path == from {
                return Err("Fix source syntax errors before moving the file.".into());
            }
            let new_importer = if path == from { &to } else { &path };
            for request in facts.requests {
                let specifier = &request.specifier.text;
                let relative = specifier.starts_with("./") || specifier.starts_with("../");
                let Some(target) = self.resolve_path(&path, specifier) else {
                    if path == from && relative && from.parent() != to.parent() {
                        return Err(format!(
                            "Cannot resolve {specifier:?} from {}.",
                            path.display()
                        ));
                    }
                    continue;
                };
                let imports_moved_file = target == from;
                if !imports_moved_file && !(path == from && relative) {
                    continue;
                }
                let target = if imports_moved_file { &to } else { &target };
                let rewritten = relative_specifier(new_importer, target, specifier)?;
                if rewritten == *specifier {
                    continue;
                }
                if imports_moved_file
                    && self
                        .resolve_path(new_importer, &rewritten)
                        .is_some_and(|resolved| resolved != from)
                {
                    return Err(format!(
                        "{rewritten:?} already resolves to a different file from {}.",
                        new_importer.display()
                    ));
                }
                let span = request.specifier.range;
                let original = &text[span.start as usize..span.end as usize];
                let replacement = quoted_specifier(original, &rewritten)?;
                edits.entry(path.clone()).or_insert_with(Vec::new).push((
                    Name {
                        text: original.to_owned(),
                        range: span,
                    },
                    replacement,
                ));
            }
        }
        Ok(edits)
    }
}

fn relative_specifier(importer: &Path, target: &Path, original: &str) -> Result<String, String> {
    let parent = importer
        .parent()
        .ok_or("The importer has no parent folder.")?;
    let shared = parent
        .ancestors()
        .find(|path| target.starts_with(path))
        .ok_or("The source and target do not share a filesystem root.")?;
    let mut relative = PathBuf::new();
    for _ in parent.strip_prefix(shared).unwrap().components() {
        relative.push("..");
    }
    relative.push(target.strip_prefix(shared).unwrap());
    match (
        Path::new(original).extension().and_then(|ext| ext.to_str()),
        relative.extension().and_then(|ext| ext.to_str()),
    ) {
        (Some("js"), Some("ts" | "tsx")) => {
            relative.set_extension("js");
        }
        (Some("mjs"), Some("mts")) => {
            relative.set_extension("mjs");
        }
        (Some("cjs"), Some("cts")) => {
            relative.set_extension("cjs");
        }
        (Some("js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx"), _) => {}
        (_, Some("js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx")) => {
            // A dot in a stem such as `user.model` does not request a TypeScript extension.
            relative.set_extension("");
        }
        _ => {}
    }
    let relative = relative
        .to_str()
        .ok_or("An import path is not valid UTF-8.")?;
    if relative.starts_with("../") {
        Ok(relative.to_owned())
    } else {
        Ok(format!("./{relative}"))
    }
}

fn quoted_specifier(original: &str, path: &str) -> Result<String, &'static str> {
    let quote = original
        .chars()
        .next()
        .filter(|quote| matches!(quote, '\'' | '"'))
        .filter(|quote| original.ends_with(*quote))
        .ok_or("Cannot safely rewrite this module specifier.")?;
    if path.chars().any(|character| character.is_control()) {
        return Err("Cannot write an import path containing control characters.");
    }
    let mut output = String::new();
    output.push(quote);
    for character in path.chars() {
        if character == quote || character == '\\' {
            output.push('\\');
        }
        output.push(character);
    }
    output.push(quote);
    Ok(output)
}
