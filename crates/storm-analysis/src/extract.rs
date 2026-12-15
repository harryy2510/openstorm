//! Extract an expression where a declaration can be inserted without changing evaluation order.

use std::{collections::BTreeSet, path::Path};

use oxc_allocator::Allocator;
use oxc_ast::{
    AstKind,
    ast::{Expression, FunctionType, TSType},
};
use oxc_parser::Parser;
use oxc_semantic::{AstNode, Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::{identifier::is_identifier_part, operator::UnaryOperator};

use crate::{ByteRange, Name, byte_range, valid_rename_name};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtractKind {
    Variable,
    Function,
}

const CONTROL_FLOW: &str = "This selection cannot be moved without changing when it runs.";

pub fn extract_expression(
    path: &Path,
    source: &str,
    selection: ByteRange,
    name: &str,
    kind: ExtractKind,
) -> Result<Vec<(Name, String)>, &'static str> {
    let source_type = SourceType::from_path(path).map_err(|_| "Unsupported source file.")?;
    if !valid_rename_name(name) || matches!(name, "arguments" | "eval" | "await" | "yield" | "let")
    {
        return Err("Enter a valid name for the extracted declaration.");
    }
    let selected = source
        .get(selection.start as usize..selection.end as usize)
        .filter(|text| !text.trim().is_empty())
        .ok_or("Select a JavaScript or TypeScript expression.")?;
    let start = selection.start + (selected.len() - selected.trim_start().len()) as u32;
    let selection = Span::new(start, start + selected.trim().len() as u32);
    let arena = Allocator::new();
    let parsed = Parser::new(&arena, source, source_type).parse();
    if parsed.fatal_error || !parsed.diagnostics.is_empty() {
        return Err("Fix the syntax errors before extracting an expression.");
    }
    let built = SemanticBuilder::new()
        .with_build_nodes(true)
        .with_check_syntax_error(true)
        .build(&parsed.program);
    if !built.diagnostics.is_empty() {
        return Err("Fix the syntax errors before extracting an expression.");
    }
    let semantic = built.semantic;
    let nodes = semantic.nodes();
    let selected = nodes
        .iter()
        .find(|node| node.span() == selection && expression(node.kind()))
        .ok_or("Select one complete expression.")?;
    let (insertion, annotation) =
        insertion_point(&semantic, selected, source_type.is_typescript())?;
    let annotation = annotation.map_or("", |span| span.source_text(source));

    if nodes.iter().any(|node| match node.kind() {
        AstKind::BindingIdentifier(binding) => binding.name.as_str() == name,
        AstKind::IdentifierReference(reference) => reference.name.as_str() == name,
        _ => false,
    }) {
        return Err("The name is already in use in this file.");
    }
    if nodes.iter().any(|node| {
        let span = node.span();
        selection.start <= span.start && span.end <= selection.end
            && matches!(node.kind(), AstKind::IdentifierReference(reference) if reference.name.as_str() == "eval")
    }) {
        return Err("An expression that uses eval cannot be extracted.");
    }
    let selected_text = selection.source_text(source);
    let (definition, mut replacement) = match kind {
        ExtractKind::Variable => (
            format!("const {name}{annotation} = ({selected_text});"),
            name.to_owned(),
        ),
        ExtractKind::Function => function(
            &semantic,
            selected,
            insertion,
            selected_text,
            name,
            annotation,
            source_type.is_typescript(),
        )?,
    };
    // Replacing a parenthesized expression can join its new name to return or throw.
    if source[..selection.start as usize]
        .chars()
        .next_back()
        .is_some_and(is_identifier_part)
    {
        replacement.insert(0, ' ');
    }
    if kind == ExtractKind::Variable
        && source[selection.end as usize..]
            .chars()
            .next()
            .is_some_and(is_identifier_part)
    {
        replacement.push(' ');
    }
    let prefix = &source[..insertion as usize];
    let indent = prefix.rsplit('\n').next().unwrap_or_default();
    let separator = if indent.chars().all(|c| matches!(c, ' ' | '\t')) {
        let newline = if source.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        format!("{newline}{indent}")
    } else {
        " ".into()
    };
    let declaration = format!("{definition}{separator}");
    let replaced = Name {
        text: selected_text.to_owned(),
        range: byte_range(selection),
    };
    if insertion == selection.start {
        return Ok(vec![(replaced, format!("{declaration}{replacement}"))]);
    }
    Ok(vec![
        (
            Name {
                text: String::new(),
                range: insertion..insertion,
            },
            declaration,
        ),
        (replaced, replacement),
    ])
}

fn expression(kind: AstKind<'_>) -> bool {
    matches!(
        kind,
        AstKind::IdentifierReference(_)
            | AstKind::ThisExpression(_)
            | AstKind::BooleanLiteral(_)
            | AstKind::NullLiteral(_)
            | AstKind::NumericLiteral(_)
            | AstKind::BigIntLiteral(_)
            | AstKind::StringLiteral(_)
            | AstKind::RegExpLiteral(_)
            | AstKind::TemplateLiteral(_)
            | AstKind::BinaryExpression(_)
            | AstKind::LogicalExpression(_)
            | AstKind::ConditionalExpression(_)
            | AstKind::ArrayExpression(_)
            | AstKind::ObjectExpression(_)
            | AstKind::ParenthesizedExpression(_)
            | AstKind::CallExpression(_)
            | AstKind::NewExpression(_)
            | AstKind::StaticMemberExpression(_)
            | AstKind::ComputedMemberExpression(_)
            | AstKind::ChainExpression(_)
            | AstKind::UnaryExpression(_)
    )
}

fn insertion_point(
    semantic: &Semantic<'_>,
    selected: &AstNode<'_>,
    typescript: bool,
) -> Result<(u32, Option<Span>), &'static str> {
    let nodes = semantic.nodes();
    let mut current = selected.span();
    let mut statement = None;
    let mut annotation = None;
    let mut whole_expression = true;
    for (id, parent) in nodes.ancestors_enumerated(selected.id()) {
        match parent.kind() {
            AstKind::Program(_) | AstKind::BlockStatement(_) | AstKind::FunctionBody(_) => {
                return statement
                    .map(|start| (start, annotation))
                    .ok_or(CONTROL_FLOW);
            }
            AstKind::BinaryExpression(binary) if binary.left.span() == current => {
                whole_expression = false;
            }
            AstKind::LogicalExpression(logical) if logical.left.span() == current => {
                whole_expression = false;
            }
            AstKind::ConditionalExpression(conditional) if conditional.test.span() == current => {
                whole_expression = false;
            }
            AstKind::ParenthesizedExpression(_) => {}
            AstKind::ReturnStatement(_) => {
                if typescript && whole_expression {
                    annotation = return_annotation(semantic, id)?;
                }
                statement = Some(parent.span().start);
            }
            AstKind::ExpressionStatement(_) | AstKind::ThrowStatement(_) => {
                statement = Some(parent.span().start);
            }
            AstKind::VariableDeclarator(declaration)
                if declaration
                    .init
                    .as_ref()
                    .is_some_and(|init| init.span() == current) =>
            {
                if whole_expression {
                    annotation = declaration.type_annotation.as_ref().map(|ty| ty.span);
                }
            }
            AstKind::VariableDeclaration(declaration)
                if declaration
                    .declarations
                    .first()
                    .is_some_and(|decl| decl.span == current) =>
            {
                statement = Some(parent.span().start);
            }
            AstKind::ExportNamedDeclaration(_) if statement.is_some() => {
                statement = Some(parent.span().start);
            }
            _ => return Err(CONTROL_FLOW),
        }
        if statement.is_some()
            && !matches!(
                nodes.parent_kind(id),
                AstKind::Program(_)
                    | AstKind::BlockStatement(_)
                    | AstKind::FunctionBody(_)
                    | AstKind::ExportNamedDeclaration(_)
            )
        {
            return Err(CONTROL_FLOW);
        }
        current = parent.span();
    }
    Err(CONTROL_FLOW)
}

fn return_annotation(
    semantic: &Semantic<'_>,
    statement: oxc_syntax::node::NodeId,
) -> Result<Option<Span>, &'static str> {
    let Some((annotation, special, inferred_context)) = semantic
        .nodes()
        .ancestors_enumerated(statement)
        .find_map(|(_, node)| match node.kind() {
            AstKind::Function(function) => Some((
                function.return_type.as_deref(),
                function.r#async || function.generator,
                function.r#type == FunctionType::FunctionExpression,
            )),
            AstKind::ArrowFunctionExpression(arrow) => {
                Some((arrow.return_type.as_deref(), arrow.r#async, true))
            }
            _ => None,
        })
    else {
        return Ok(None);
    };
    match annotation {
        Some(annotation)
            if !special && !matches!(annotation.type_annotation, TSType::TSTypePredicate(_)) =>
        {
            Ok(Some(annotation.span))
        }
        None if !inferred_context && !special => Ok(None),
        _ => Err("The return expression's contextual type cannot be preserved."),
    }
}

// TypeScript widens a literal inferred through an arrow return, even when the
// original const declaration kept its literal type. Leave explicit types alone.
fn inferred_literal(semantic: &Semantic<'_>, selected: &AstNode<'_>) -> bool {
    for (id, parent) in semantic.nodes().ancestors_enumerated(selected.id()) {
        match parent.kind() {
            AstKind::ParenthesizedExpression(_) => {}
            AstKind::VariableDeclarator(decl) => {
                let Some(init) = &decl.init else {
                    return false;
                };
                let AstKind::VariableDeclaration(binding) = semantic.nodes().parent_kind(id) else {
                    return false;
                };
                let value = init.without_parentheses();
                if let Expression::UnaryExpression(unary) = value {
                    return binding.kind.is_const()
                        && match unary.argument {
                            Expression::NumericLiteral(_) => unary.operator.is_arithmetic(),
                            Expression::BigIntLiteral(_) => {
                                unary.operator == UnaryOperator::UnaryNegation
                            }
                            _ => false,
                        };
                }
                return binding.kind.is_const()
                    && (matches!(
                        value,
                        Expression::BooleanLiteral(_)
                            | Expression::NumericLiteral(_)
                            | Expression::BigIntLiteral(_)
                            | Expression::StringLiteral(_)
                    ) || value.is_no_substitution_template());
            }
            _ => return false,
        }
    }
    false
}

fn function(
    semantic: &Semantic<'_>,
    selected: &AstNode<'_>,
    insertion: u32,
    text: &str,
    name: &str,
    annotation: &str,
    typescript: bool,
) -> Result<(String, String), &'static str> {
    let scope = semantic.scoping();
    let selection = selected.span();
    let mut parameters = BTreeSet::new();
    for node in semantic.nodes().iter().filter(|node| {
        let span = node.span();
        selection.start <= span.start && span.end <= selection.end
    }) {
        match node.kind() {
            AstKind::AwaitExpression(_)
            | AstKind::YieldExpression(_)
            | AstKind::Super(_)
            | AstKind::Function(_)
            | AstKind::ArrowFunctionExpression(_)
            | AstKind::Class(_) => {
                return Err(
                    "This expression contains control flow that cannot move into a function.",
                );
            }
            AstKind::IdentifierReference(identifier) => {
                let reference = identifier
                    .reference_id
                    .get()
                    .ok_or("The expression has an unresolved binding.")?;
                let reference = scope.get_reference(reference);
                let Some(symbol) = reference.symbol_id() else {
                    continue;
                };
                // Mutable and late-initialized bindings stay in the arrow's lexical scope so their
                // value is still read at the corresponding point in the original expression.
                if reference.is_read()
                    && scope.symbol_flags(symbol).is_const_variable()
                    && scope.symbol_scope_id(symbol) == selected.scope_id()
                    && semantic.symbol_declaration(symbol).span().end <= insertion
                {
                    parameters.insert(identifier.name.as_str());
                }
            }
            _ => {}
        }
    }
    if parameters.is_empty() {
        let narrow = typescript && annotation.is_empty() && inferred_literal(semantic, selected);
        let assertion = if narrow { " as const" } else { "" };
        return Ok((
            format!("const {name} = (){annotation} => ({text}){assertion};"),
            format!("{name}()"),
        ));
    }
    let arguments = parameters.iter().copied().collect::<Vec<_>>().join(", ");
    let definition = if typescript {
        let types = parameters
            .iter()
            .map(|name| format!("{name}: typeof {name}"))
            .collect::<Vec<_>>()
            .join("; ");
        // A destructured parameter annotated inline would resolve the type query to its own binding.
        let mut input = "inputs".to_owned();
        while semantic.nodes().iter().any(|node| match node.kind() {
            AstKind::IdentifierReference(reference) => reference.name.as_str() == input,
            AstKind::BindingIdentifier(binding) => binding.name.as_str() == input,
            _ => false,
        }) || input == name
        {
            input.push('_');
        }
        format!(
            "const {name} = ({input}: {{ {types} }}){annotation} => {{ const {{ {arguments} }} = {input}; return ({text}); }};"
        )
    } else {
        format!("const {name} = ({{ {arguments} }}) => ({text});")
    };
    Ok((definition, format!("{name}({{ {arguments} }})")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(source: &str, expression: &str, kind: ExtractKind) -> Result<String, &'static str> {
        let start = source.find(expression).unwrap() as u32;
        let end = start + expression.len() as u32;
        let mut result = source.to_owned();
        for (range, value) in
            extract_expression(Path::new("demo.ts"), source, start..end, "part", kind)?
                .into_iter()
                .rev()
        {
            result.replace_range(range.range.start as usize..range.range.end as usize, &value);
        }
        Ok(result)
    }

    #[test]
    fn extracts_in_position_and_keeps_captured_and_parameter_bindings_distinct() {
        let source =
            "function f() {\n  const base = 1;\n  let offset = 2;\n  return base + offset;\n}";
        assert_eq!(
            extract(source, "base + offset", ExtractKind::Variable).unwrap(),
            "function f() {\n  const base = 1;\n  let offset = 2;\n  const part = (base + offset);\n  return part;\n}"
        );
        assert_eq!(
            extract(source, "base + offset", ExtractKind::Function).unwrap(),
            "function f() {\n  const base = 1;\n  let offset = 2;\n  const part = (inputs: { base: typeof base }) => { const { base } = inputs; return (base + offset); };\n  return part({ base });\n}"
        );
    }

    #[test]
    fn rejects_operations_whose_order_or_scope_would_change() {
        for (source, selected) in [
            ("if (enabled) run();", "run()"),
            ("const x = enabled && run();", "run()"),
            ("const x = before() + run();", "run()"),
            ("while (enabled) run();", "run()"),
            ("const x = eval('part');", "eval('part')"),
        ] {
            assert!(extract(source, selected, ExtractKind::Variable).is_err());
            assert!(extract(source, selected, ExtractKind::Function).is_err());
        }
    }

    #[test]
    fn reads_outer_constants_at_their_original_position() {
        let source =
            "const early = run();\nconst outer = 1;\nfunction run() { return before() + outer; }";
        assert_eq!(
            extract(source, "before() + outer", ExtractKind::Function).unwrap(),
            "const early = run();\nconst outer = 1;\nfunction run() { const part = () => (before() + outer); return part(); }"
        );
    }

    #[test]
    fn keeps_adjacent_return_and_throw_separate_from_the_new_name() {
        for (keyword, expression) in [("return", "(1)"), ("throw", "(error)")] {
            let source = format!("function f(){{{keyword}{expression};}}");
            assert_eq!(
                extract(&source, expression, ExtractKind::Variable).unwrap(),
                format!("function f(){{const part = ({expression}); {keyword} part;}}")
            );
            assert_eq!(
                extract(&source, expression, ExtractKind::Function).unwrap(),
                format!("function f(){{const part = () => ({expression}); {keyword} part();}}")
            );
        }
    }

    #[test]
    fn keeps_the_replacement_separate_from_a_following_operator() {
        assert_eq!(
            extract(r#"const ok = "x"in obj;"#, r#""x""#, ExtractKind::Variable).unwrap(),
            "const part = (\"x\");\nconst ok = part in obj;"
        );
    }

    #[test]
    fn keeps_inferred_const_literals_narrow_through_function_returns() {
        for literal in ["1", "-1", "'ok'", "true", "42n", "-42n", "`hello`"] {
            let source = format!("const x = {literal}; const y: {literal} = x;");
            assert_eq!(
                extract(&source, literal, ExtractKind::Function).unwrap(),
                format!(
                    "const part = () => ({literal}) as const;\nconst x = part(); const y: {literal} = x;"
                )
            );
        }
    }

    #[test]
    fn preserves_the_contextual_type_of_a_typed_initializer() {
        let source = r#"const value: {kind: "ok"} = ({kind: "ok"});"#;
        let selection = r#"({kind: "ok"})"#;
        assert_eq!(
            extract(source, selection, ExtractKind::Variable).unwrap(),
            "const part: {kind: \"ok\"} = (({kind: \"ok\"}));\nconst value: {kind: \"ok\"} = part;"
        );
        assert_eq!(
            extract(source, selection, ExtractKind::Function).unwrap(),
            "const part = (): {kind: \"ok\"} => (({kind: \"ok\"}));\nconst value: {kind: \"ok\"} = part();"
        );
    }

    #[test]
    fn preserves_annotated_return_types_without_copying_predicate_or_async_types() {
        let source = r#"function getValue(): { kind: "ok" } { return {kind: "ok"}; }"#;
        let selection = r#"{kind: "ok"}"#;
        for (kind, expected) in [
            (
                ExtractKind::Variable,
                r#"function getValue(): { kind: "ok" } { const part: { kind: "ok" } = ({kind: "ok"}); return part; }"#,
            ),
            (
                ExtractKind::Function,
                r#"function getValue(): { kind: "ok" } { const part = (): { kind: "ok" } => ({kind: "ok"}); return part(); }"#,
            ),
        ] {
            assert_eq!(extract(source, selection, kind).unwrap(), expected);
        }
        for source in [
            "async function getValue(): Promise<number> { return 1; }",
            "const getValue: () => number = () => { return 1; };",
            "function isString(value: unknown): value is string { return typeof value === 'string'; }",
        ] {
            let expression = source
                .split_once("return ")
                .unwrap()
                .1
                .split_once(';')
                .unwrap()
                .0;
            assert!(extract(source, expression, ExtractKind::Variable).is_err());
        }
    }
}
