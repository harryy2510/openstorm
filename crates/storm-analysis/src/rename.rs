//! Source-preserving renames for bindings which can be resolved within one file.

use std::{collections::BTreeMap, path::Path};

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::{
    identifier::is_identifier_name,
    keyword::is_reserved_keyword,
    module_record::{ExportExportName, ExportLocalName, ImportImportName},
};

use crate::{Name, byte_range};

pub fn valid_rename_name(name: &str) -> bool {
    name.len() <= 256 && is_identifier_name(name) && !is_reserved_keyword(name)
}

/// Returns `None` when a project-wide symbol or member requires the language server.
/// Renaming the local half of an import or export alias preserves its public spelling.
pub fn rename_binding(
    path: &Path,
    source: &str,
    byte: u32,
    replacement: &str,
) -> Result<Option<Vec<(Name, String)>>, &'static str> {
    let source_type = SourceType::from_path(path).map_err(|_| "Unsupported source file.")?;
    if !valid_rename_name(replacement) {
        return Err("Enter a valid JavaScript or TypeScript identifier.");
    }
    let arena = Allocator::new();
    let parsed = Parser::new(&arena, source, source_type).parse();
    if !parsed.diagnostics.is_empty() || parsed.fatal_error {
        return Ok(None);
    }
    let built = SemanticBuilder::new()
        .with_build_nodes(true)
        .with_check_syntax_error(true)
        .build(&parsed.program);
    if !built.diagnostics.is_empty() {
        return Ok(None);
    }
    let semantic = built.semantic;
    let scoping = semantic.scoping();
    let references = |id| {
        semantic
            .symbol_references(id)
            .map(|reference| semantic.reference_span(reference))
    };
    let declarations = |id| {
        std::iter::once(scoping.symbol_span(id)).chain(
            scoping
                .symbol_redeclarations(id)
                .iter()
                .map(|entry| entry.span),
        )
    };
    let mut matched = None;
    for id in scoping.symbol_ids() {
        let spans = declarations(id).chain(references(id));
        for span in spans {
            if span.start <= byte && byte < span.end {
                matched = Some((id, true));
                break;
            }
            if span.end == byte && matched.is_none() {
                matched = Some((id, false));
            }
        }
        if matches!(matched, Some((_, true))) {
            break;
        }
    }
    let Some((id, _)) = matched else {
        return Ok(None);
    };
    let old_name = scoping.symbol_name(id);
    if old_name == replacement {
        return Err("The name is unchanged.");
    }
    let scope = semantic.symbol_scope(id);
    let module = &parsed.module_record;
    let mut formatted = BTreeMap::new();
    let mut exported_locals = Vec::new();
    if scope == scoping.root_scope_id() {
        for export in &module.local_export_entries {
            let ExportLocalName::Name(local) = &export.local_name else {
                continue;
            };
            if local.name.as_str() != old_name {
                continue;
            }
            let ExportExportName::Name(exported) = &export.export_name else {
                continue;
            };
            exported_locals.push(local.span);
            if local.span == exported.span {
                if declarations(id).all(|declaration| declaration != local.span) {
                    formatted.insert(local.span.start, format!("{replacement} as {old_name}"));
                } else {
                    return Ok(None);
                }
            }
        }
    }
    for import in &module.import_entries {
        if import.local_name.span != scoping.symbol_span(id) {
            continue;
        }
        if let ImportImportName::Name(imported) = &import.import_name
            && imported.span == import.local_name.span
        {
            formatted.insert(imported.span.start, format!("{old_name} as {replacement}"));
        }
    }
    let scopes_match = |candidate| {
        scoping
            .scope_ancestors(candidate)
            .any(|ancestor| ancestor == scope)
    };
    for node in semantic.nodes().iter() {
        match node.kind() {
            AstKind::IdentifierReference(reference)
                if reference.name.as_str() == replacement && scopes_match(node.scope_id()) =>
            {
                return Err("The name is already referenced in this binding's scope.");
            }
            AstKind::BindingIdentifier(binding)
                if binding.name.as_str() == replacement && scopes_match(node.scope_id()) =>
            {
                return Err("The name is already declared in this binding's scope.");
            }
            AstKind::ObjectProperty(property)
                if property.shorthand && property.key.span().source_text(source) == old_name =>
            {
                formatted.insert(
                    property.key.span().start,
                    format!("{old_name}: {replacement}"),
                );
            }
            AstKind::BindingProperty(property)
                if property.shorthand && property.key.span().source_text(source) == old_name =>
            {
                formatted.insert(
                    property.key.span().start,
                    format!("{old_name}: {replacement}"),
                );
            }
            AstKind::AssignmentTargetPropertyIdentifier(property)
                if property.binding.name.as_str() == old_name =>
            {
                formatted.insert(
                    property.binding.span.start,
                    format!("{old_name}: {replacement}"),
                );
            }
            _ => {}
        }
    }
    let edits = declarations(id)
        .chain(references(id))
        .chain(exported_locals)
        .map(|span: Span| {
            let replacement = formatted
                .get(&span.start)
                .cloned()
                .unwrap_or_else(|| replacement.to_owned());
            (
                span.start,
                (
                    Name {
                        text: span.source_text(source).to_owned(),
                        range: byte_range(span),
                    },
                    replacement,
                ),
            )
        })
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .collect();
    Ok(Some(edits))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rename(source: &str, token: &str, new: &str) -> Result<Option<String>, &'static str> {
        let byte = source.find(token).unwrap() as u32;
        rename_binding(Path::new("x.ts"), source, byte, new).map(|edits| {
            edits.map(|edits| {
                let mut result = source.to_owned();
                for (name, replacement) in edits.into_iter().rev() {
                    result.replace_range(
                        name.range.start as usize..name.range.end as usize,
                        &replacement,
                    );
                }
                result
            })
        })
    }

    #[test]
    fn renames_exact_binding_and_preserves_shorthand_keys_and_aliases() {
        let source = "import {value} from './x'; const result = '😀' + value; console.log({result}); export {result as publicName}; {const result = 5; console.log(result)}";
        let converted = rename(source, "result = '😀'", "edited").unwrap().unwrap();
        assert_eq!(
            converted,
            "import {value} from './x'; const edited = '😀' + value; console.log({result: edited}); export {edited as publicName}; {const result = 5; console.log(result)}"
        );
        assert!(
            rename(source, "value}", "local")
                .unwrap()
                .unwrap()
                .starts_with("import {value as local}")
        );
        assert_eq!(
            rename("const { x } = value; const y = { x };", "x }", "newName")
                .unwrap()
                .unwrap(),
            "const { x: newName } = value; const y = { x: newName };"
        );
    }

    #[test]
    fn rejects_capture_and_defers_public_declarations_and_members() {
        assert!(rename("let x = 1; { let taken = 2; f(x); }", "x =", "taken").is_err());
        assert_eq!(rename("export const item = 5;", "item", "thing"), Ok(None));
        assert_eq!(rename("foo.member();", "member", "thing"), Ok(None));
    }
}
