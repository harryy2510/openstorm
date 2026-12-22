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
    source: &str,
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
    const LIMIT: usize = 512;
    let mut tests: Vec<_> = semantic
        .nodes()
        .iter()
        .filter_map(|node| {
            let AstKind::CallExpression(call) = node.kind() else {
                return None;
            };
            let name = match call.arguments.first()? {
                Argument::StringLiteral(literal) => literal.value,
                Argument::TemplateLiteral(template) => template.single_quasi()?,
                _ => return None,
            };
            let suite = suite_flag(&call.callee, scoping, &vitest_imports, standard_test_path)?;
            Some(TestDeclaration {
                name: name
                    .chars()
                    .take(200)
                    .map(|character| character.to_char().unwrap_or('\u{fffd}'))
                    .collect(),
                range: byte_range(call.callee.span()),
                suite,
            })
        })
        .take(LIMIT + 1)
        .collect();
    // File:line cannot distinguish two declarations on the same row. If the
    // cutoff splits a row, remove the entire row rather than offer a partial run.
    if tests.len() > LIMIT {
        let extra = tests.pop().unwrap();
        let before = &source[..extra.range.start as usize];
        let start = before.rfind(['\r', '\n']).map_or(0, |index| index + 1);
        while tests
            .last()
            .is_some_and(|test| test.range.start as usize >= start)
        {
            tests.pop();
        }
    }
    tests
}

fn suite_flag(
    mut callee: &Expression<'_>,
    scope: &Scoping,
    imports: &[&Import],
    globals: bool,
) -> Option<bool> {
    // Each modifier constrains the whole chain, including through aliases.
    let mut allow_test = true;
    let mut allow_suite = true;
    while let Expression::StaticMemberExpression(member) = callee.get_inner_expression() {
        match member.property.name.as_str() {
            "fails" => allow_suite = false,
            "shuffle" => allow_test = false,
            "only" | "concurrent" | "sequential" | "skip" | "todo" => {}
            _ => break,
        }
        callee = &member.object;
    }
    let name = match callee.get_inner_expression() {
        Expression::Identifier(identifier) => match binding(identifier, scope, imports) {
            Some(Some(ImportedName::Named(name))) => name.text.as_str(),
            Some(None) if globals => identifier.name.as_str(),
            _ => return None,
        },
        Expression::StaticMemberExpression(member) => {
            let Expression::Identifier(identifier) = member.object.get_inner_expression() else {
                return None;
            };
            let Some(Some(ImportedName::Namespace)) = binding(identifier, scope, imports) else {
                return None;
            };
            member.property.name.as_str()
        }
        _ => return None,
    };
    match name {
        "describe" | "suite" if allow_suite => Some(true),
        "test" | "it" if allow_test => Some(false),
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
        // Oxc leaves value references to type-only imports unresolved.
        // Such an import must not turn into a Vitest global in a test file.
        if scope
            .get_root_binding(identifier.name)
            .is_some_and(|id| scope.symbol_flags(id).is_type_import())
        {
            return None;
        }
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
    fn vitest_modifier_kind() {
        let path = Path::new("modifiers.test.ts");
        let mut source = String::from(
            "import { test as check, suite as group } from 'vitest';\nimport * as vt from 'vitest';\n",
        );
        let mut expected = Vec::new();
        for (callee, name, suite) in [
            ("check.concurrent.fails", "🧪", false),
            ("vt.it.fails.only", "失败", false),
            ("test.fails", "é", false),
            ("it.only.fails", "it", false),
            ("vt.describe.shuffle.concurrent", "循環", true),
            ("group.only.shuffle", "🌐", true),
            ("suite.shuffle", "suite", true),
            ("describe.shuffle.only", "describe", true),
        ] {
            for quote in ['\'', '`'] {
                let start = source.len() as u32;
                source.push_str(callee);
                expected.push(TestDeclaration {
                    name: name.into(),
                    range: start..source.len() as u32,
                    suite,
                });
                source.push_str(&format!("({quote}{name}{quote}, fn);\r\n"));
            }
        }
        source.push_str(
            r#"check.shuffle.only('wrong', fn);
vt.it.concurrent.shuffle.fails('wrong', fn);
group.shuffle.fails('wrong', fn);
vt.describe.fails.concurrent('wrong', fn);
suite.only.fails.shuffle('wrong', fn);
test.fails.unknown('unknown', fn);
describe.unknown.shuffle('unknown', fn);
test.fails(`dynamic ${name}`, fn);
suite.shuffle(variable, fn);
function nested(check: any, vt: any, describe: any) {
  check.fails('shadowed', fn);
  vt.suite.shuffle('shadowed', fn);
  describe.shuffle('shadowed', fn);
}"#,
        );
        assert_eq!(crate::analyze(path, &source).unwrap().tests, expected);

        let types = r#"import type { test } from 'vitest';
import { type suite } from 'vitest';
test.fails('type', fn);
suite.shuffle('inline', fn);"#;
        assert!(crate::analyze(path, types).unwrap().tests.is_empty());

        for modified in ["test.fails", "describe.shuffle"] {
            for (first, second) in [("test", modified), (modified, "test")] {
                let mut source = "it('first', fn);\r\n".repeat(511);
                source.push_str(&format!("{first}('a', fn); {second}('b', fn);"));
                let tests = crate::analyze(path, &source).unwrap().tests;
                assert_eq!(tests.len(), 511);
                assert!(tests.iter().all(|test| test.name == "first"));
            }
        }
    }

    #[test]
    fn vitest_static_templates() {
        let path = Path::new("names.test.ts");
        let long = "🧪".repeat(200);
        for delimiter in ['\'', '`'] {
            let mut source = String::from(
                "import { test as check } from 'vitest';\nimport * as vt from 'vitest';\n",
            );
            let mut expected = Vec::new();
            let multiline = if delimiter == '`' { "a\r\nb" } else { "a\\nb" };
            let overflow = format!("{long}x");
            for (callee, raw, name, suite) in [
                ("check.only", "🧪 \\u03bb\\t", "🧪 λ\t", false),
                ("vt.describe.skip", multiline, "a\nb", true),
                ("vt.suite", "", "", true),
                ("test.concurrent", overflow.as_str(), long.as_str(), false),
                ("it.todo", "\\x61", "a", false),
                ("describe.sequential", "中文", "中文", true),
                ("suite", "global", "global", true),
            ] {
                let start = source.len() as u32;
                source.push_str(callee);
                expected.push(TestDeclaration {
                    name: name.into(),
                    range: start..source.len() as u32,
                    suite,
                });
                source.push_str(&format!("({delimiter}{raw}{delimiter}, () => {{}});\n"));
            }
            assert_eq!(crate::analyze(path, &source).unwrap().tests, expected);
        }

        let excluded = r#"import type { test } from 'vitest';
import { type describe } from 'vitest';
import * as vt from 'vitest';
test(`type`, fn);
describe(`inline`, fn);
it(`dynamic ${value}`, fn);
it(tag`tagged`, fn);
function nested(it: Function, vt: any) {
  it(`shadowed`, fn);
  vt.test(`shadowed namespace`, fn);
}"#;
        assert!(crate::analyze(path, excluded).unwrap().tests.is_empty());

        for row in ["it('a', fn); it(`b`, fn);", "it(`a`, fn); it('b', fn);"] {
            let mut source = "it('first', fn);\r\n".repeat(511);
            source.push_str(row);
            let tests = crate::analyze(path, &source).unwrap().tests;
            assert_eq!(tests.len(), 511);
            assert!(tests.iter().all(|test| test.name == "first"));
        }
    }

    #[test]
    fn marker_limit_does_not_split_an_ambiguous_line() {
        let path = Path::new("many.test.ts");
        let mut source = "it('first', () => {});\n".repeat(511);
        source.push_str("it('a', () => {}); it('b', () => {});");
        let facts = crate::analyze(path, &source).unwrap();
        assert_eq!(facts.tests.len(), 511);
        assert!(facts.tests.iter().all(|test| test.name == "first"));
        let separate = source.replace("; it('b'", ";\nit('b'");
        let facts = crate::analyze(path, &separate).unwrap();
        assert_eq!(facts.tests.len(), 512);
        assert_eq!(facts.tests.last().unwrap().name, "a");
    }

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
