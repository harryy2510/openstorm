use std::{collections::BTreeSet, path::Path};

use oxc_allocator::Allocator;
use oxc_ast::ast::{ImportDeclarationSpecifier, ImportOrExportKind, Statement};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

use crate::{Name, analyze};

/// Remove unused imports while keeping module evaluation and explicit type-only syntax.
pub fn optimize_imports(path: &Path, text: &str) -> Result<Vec<(Name, String)>, &'static str> {
    let source_type = SourceType::from_path(path).map_err(|_| "Unsupported source file.")?;
    let facts = analyze(path, text).ok_or("Unsupported source file.")?;
    if !facts.syntax_errors.is_empty() || facts.fatal_syntax_error {
        return Err("Fix syntax errors before optimizing imports.");
    }
    let unused: BTreeSet<_> = facts
        .bindings
        .iter()
        .filter(|binding| binding.flags.is_import() && binding.references.is_empty())
        .map(|binding| binding.name.range.start)
        .collect();
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, text, source_type).parse();
    let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut edits = Vec::new();
    for statement in &parsed.program.body {
        let Statement::ImportDeclaration(import) = statement else {
            continue;
        };
        let Some(specifiers) = import.specifiers.as_ref() else {
            continue;
        };
        let original = import.span.source_text(text);
        // Keep comments attached to their declaration. Import phases and attributes can
        // constrain which forms are valid, so preserve those declarations verbatim.
        if import.phase.is_some()
            || import.with_clause.is_some()
            || original.contains("//")
            || original.contains("/*")
        {
            continue;
        }
        let declaration_is_type = import.import_kind == ImportOrExportKind::Type;
        let mut bare = None;
        let mut named = Vec::new();
        let mut had_runtime = false;
        let mut kept_runtime = false;
        let mut removed = false;
        for item in specifiers {
            let (local, is_named, is_type) = match item {
                ImportDeclarationSpecifier::ImportSpecifier(item) => (
                    &item.local,
                    true,
                    item.import_kind == ImportOrExportKind::Type,
                ),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(item) => {
                    (&item.local, false, false)
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(item) => {
                    (&item.local, false, false)
                }
            };
            let is_runtime = !(declaration_is_type || is_type);
            had_runtime |= is_runtime;
            // A classic JSX transform can read a configured factory without a source reference.
            if unused.contains(&local.span.start) && !(source_type.is_jsx() && is_runtime) {
                removed = true;
                continue;
            }
            kept_runtime |= is_runtime;
            let source = item.span().source_text(text);
            if is_named {
                named.push(source);
            } else {
                bare = Some(source);
            }
        }
        if !removed {
            continue;
        }
        let mut replacement = String::new();
        let source = &text[import.source.span.start as usize..import.span.end as usize];
        if had_runtime && !kept_runtime {
            replacement.push_str("import ");
            replacement.push_str(source);
        } else if !declaration_is_type && bare.is_none() && named.is_empty() {
            // With verbatimModuleSyntax, an inline type import still evaluates the module.
            replacement.push_str("import {} from ");
            replacement.push_str(source);
        }
        if bare.is_some() || !named.is_empty() {
            if !replacement.is_empty() {
                replacement.push_str(line_ending);
            }
            replacement.push_str(if declaration_is_type {
                "import type "
            } else {
                "import "
            });
            if let Some(bare) = bare {
                replacement.push_str(bare);
                if !named.is_empty() {
                    replacement.push_str(", ");
                }
            }
            if !named.is_empty() {
                replacement.push_str("{ ");
                replacement.push_str(&named.join(", "));
                replacement.push_str(" }");
            }
            replacement.push_str(" from ");
            replacement.push_str(source);
        }
        edits.push((
            Name {
                text: original.to_owned(),
                range: import.span.start..import.span.end,
            },
            replacement,
        ));
    }
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn optimize(path: &str, source: &str) -> String {
        let mut result = source.to_owned();
        for (original, edit) in optimize_imports(Path::new(path), source)
            .unwrap()
            .into_iter()
            .rev()
        {
            result.replace_range(
                original.range.start as usize..original.range.end as usize,
                &edit,
            );
        }
        result
    }

    #[test]
    fn unused_imports_keep_module_effects_comments_and_referenced_types() {
        let source = concat!(
            "import './startup';\n",
            "import startup, { type Widget, type Unused, extra } from './widgets';\n",
            "import type { Other } from './types';\n",
            "import { /* retained */ legacy } from './legacy';\n",
            "import { read, unused } from './io';\n",
            "const result: Widget = read();\n",
        );
        assert_eq!(
            optimize("app.ts", source),
            concat!(
                "import './startup';\n",
                "import './widgets';\n",
                "import { type Widget } from './widgets';\n",
                "\n",
                "import { /* retained */ legacy } from './legacy';\n",
                "import { read } from './io';\n",
                "const result: Widget = read();\n",
            ),
        );
    }

    #[test]
    fn inline_types_preserve_the_verbatim_module_request() {
        let source = "import { type Unused } from './init';";
        assert_eq!(optimize("app.ts", source), "import {} from './init';");
    }

    #[test]
    fn jsx_keeps_runtime_bindings_for_configured_factories() {
        let source = "import { h, Fragment } from 'preact';\nexport const x = <div />;";
        assert_eq!(optimize("app.tsx", source), source);
    }
}
