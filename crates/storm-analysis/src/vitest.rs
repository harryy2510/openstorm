use std::path::Path;

use oxc_ast::{
    AstKind,
    ast::{Argument, Expression, IdentifierReference},
};
use oxc_semantic::{Scoping, Semantic};
use oxc_span::GetSpan as _;

use crate::{ByteRange, Import, ImportedName, byte_range};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TestDeclaration {
    pub name: String,
    pub range: ByteRange,
    pub suite: bool,
}

pub(crate) fn declarations(
    path: &Path,
    semantic: &Semantic<'_>,
    imports: &[Import],
) -> Vec<TestDeclaration> {
    let standard_test_path = path
        .file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".test") || name.ends_with(".spec"));
    let vitest_imports: Vec<_> = imports
        .iter()
        .filter(|import| import.source.text == "vitest" && !import.type_only)
        .collect();
    if vitest_imports.is_empty() && !standard_test_path {
        return Vec::new();
    }
    let scoping = semantic.scoping();
    semantic
        .nodes()
        .iter()
        .filter_map(|node| {
            let AstKind::CallExpression(call) = node.kind() else {
                return None;
            };
            let Argument::StringLiteral(name) = call.arguments.first()? else {
                return None;
            };
            let suite = match origin(&call.callee, scoping, &vitest_imports, standard_test_path)? {
                "describe" | "suite" => true,
                "test" | "it" => false,
                _ => return None,
            };
            Some(TestDeclaration {
                name: name
                    .value
                    .chars()
                    .take(200)
                    .map(|character| character.to_char().unwrap_or('\u{fffd}'))
                    .collect(),
                range: byte_range(call.callee.span()),
                suite,
            })
        })
        .take(512)
        .collect()
}

fn origin<'a>(
    callee: &'a Expression<'a>,
    scope: &Scoping,
    imports: &[&'a Import],
    globals: bool,
) -> Option<&'a str> {
    match callee.get_inner_expression() {
        Expression::Identifier(identifier) => match binding(identifier, scope, imports) {
            Some(Some(ImportedName::Named(name))) => Some(&name.text),
            Some(None) if globals => Some(identifier.name.as_str()),
            _ => None,
        },
        Expression::StaticMemberExpression(member) => {
            let property = member.property.name.as_str();
            if matches!(
                property,
                "only" | "concurrent" | "sequential" | "skip" | "todo"
            ) {
                return origin(&member.object, scope, imports, globals);
            }
            let Expression::Identifier(identifier) = member.object.get_inner_expression() else {
                return None;
            };
            matches!(
                binding(identifier, scope, imports),
                Some(Some(ImportedName::Namespace))
            )
            .then_some(property)
        }
        _ => None,
    }
}

/// A resolved non-Vitest symbol must not be mistaken for an implicit global.
fn binding<'a>(
    identifier: &IdentifierReference<'_>,
    scope: &Scoping,
    imports: &[&'a Import],
) -> Option<Option<&'a ImportedName>> {
    let Some(symbol) = scope
        .get_reference(identifier.reference_id.get()?)
        .symbol_id()
    else {
        return Some(None);
    };
    let span = byte_range(scope.symbol_span(symbol));
    imports
        .iter()
        .find(|import| import.local.range == span)
        .map(|import| Some(&import.imported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_imports_and_globals_without_mistaking_shadowed_calls() {
        let source = r#"import { describe as group, test as check } from 'vitest';
import * as vt from 'vitest';
group('🧪 suite', () => {
  check('same', () => {});
  vt.it.concurrent('other', () => {});
  it('global', () => {});
  function nested(check: Function) { check('shadowed', () => {}); }
});"#;
        let facts = crate::analyze(Path::new("case.test.ts"), source).unwrap();
        let tests: Vec<_> = facts
            .tests
            .iter()
            .map(|test| {
                (
                    test.name.as_str(),
                    test.suite,
                    &source[test.range.start as usize..test.range.end as usize],
                )
            })
            .collect();
        assert_eq!(
            tests,
            [
                ("🧪 suite", true, "group"),
                ("same", false, "check"),
                ("other", false, "vt.it.concurrent"),
                ("global", false, "it"),
            ]
        );
        assert!(
            crate::analyze(Path::new("helper.ts"), "it('helper', () => {});")
                .unwrap()
                .tests
                .is_empty()
        );
    }
}
