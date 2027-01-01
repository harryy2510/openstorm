use std::ops::{ControlFlow, Range};
use std::sync::atomic::AtomicBool;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    Expression, JSXMemberExpression, Program, Statement, TSImportTypeQualifier, TSType, TSTypeName,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{ContentEq, GetSpan, Span};
use tree_sitter::{ParseOptions, ParseState};

use super::{format, source_type};
use crate::edits::{Edit, tighten};
use crate::{EndOfLine, FormatError, FormatOptions, Language, MAX_FORMAT_BYTES, check_cancel};

// Oxc recurses before it can return a tree to Selection. Check nesting with
// tree-sitter's heap stack first. Bound parser work independently of literal
// length, then walk iteratively and discard this tree before calling Oxc.
fn can_parse(text: &str, language: Language, cancel: &AtomicBool) -> Result<bool, FormatError> {
    let grammar = match language {
        Language::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        Language::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
        Language::JavaScript | Language::Jsx => tree_sitter_javascript::LANGUAGE,
        Language::Json => return Ok(false),
    };
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&grammar.into()).is_err() {
        return Ok(false);
    }
    // The pinned parser polls roughly every 100 operations.
    let mut polls = 0;
    let mut progress = |_: &ParseState| {
        polls += 1;
        if polls >= 2048 || check_cancel(cancel).is_err() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let tree = parser.parse_with_options(
        &mut |byte, _| text.as_bytes().get(byte..).unwrap_or_default(),
        None,
        Some(ParseOptions::new().progress_callback(&mut progress)),
    );
    check_cancel(cancel)?;
    let Some(tree) = tree else {
        return Ok(false);
    };
    // Recovery can hide nesting. Only trust Oxc to diagnose such input when
    // the byte count alone bounds the number of nested tokens.
    if tree.root_node().has_error() && text.len() > 64 {
        return Ok(false);
    }
    let mut cursor = tree.walk();
    loop {
        check_cancel(cancel)?;
        if cursor.depth() > 64 {
            return Ok(false);
        }
        // A shallow token can hide executable code from the depth walk.
        // HTML comments depend on source mode. Hashbangs must start at byte
        // zero and tree-sitter includes the CR of CRLF in the token.
        let node = cursor.node();
        match node.kind() {
            "html_comment" => return Ok(false),
            "hash_bang_line" => {
                let Some(line) = text.get(node.byte_range()) else {
                    return Ok(false);
                };
                let body = line.strip_suffix('\r').unwrap_or(line);
                if node.start_byte() != 0 || body.contains(['\r', '\u{2028}', '\u{2029}']) {
                    return Ok(false);
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(true);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Statement,
    Expression,
    Group,
}

struct Selection {
    target: Span,
    role: Option<Role>,
    depth: usize,
    too_deep: bool,
}

impl Selection {
    // A long left-associated expression can have a shallow parse stack but a
    // very deep visitor and ContentEq stack. Stop before either grows unbounded.
    fn descend(&mut self, walk: impl FnOnce(&mut Self)) {
        if self.depth >= 64 {
            self.too_deep = true;
        } else if !self.too_deep {
            self.depth += 1;
            walk(self);
            self.depth -= 1;
        }
    }

    fn find(program: &Program<'_>, target: Span) -> Option<Role> {
        // Program::content_eq omits comments. Never extract a range that could
        // discard one, including a comment inside a parenthesized expression.
        for comment in &program.comments {
            if comment.span.start < target.end && comment.span.end > target.start {
                return None;
            }
        }
        let mut selection = Self {
            target,
            role: None,
            depth: 0,
            too_deep: false,
        };
        selection.visit_program(program);
        if selection.too_deep {
            return None;
        }
        selection.role
    }
}

impl<'a> Visit<'a> for Selection {
    // The parser builds suffixes and dotted names iteratively. Their walkers
    // recurse without passing through visit_expression or visit_statement.
    fn visit_ts_type(&mut self, ty: &TSType<'a>) {
        self.descend(|visitor| walk::walk_ts_type(visitor, ty));
    }

    fn visit_ts_type_name(&mut self, name: &TSTypeName<'a>) {
        self.descend(|visitor| walk::walk_ts_type_name(visitor, name));
    }

    fn visit_ts_import_type_qualifier(&mut self, qualifier: &TSImportTypeQualifier<'a>) {
        self.descend(|visitor| walk::walk_ts_import_type_qualifier(visitor, qualifier));
    }

    fn visit_jsx_member_expression(&mut self, member: &JSXMemberExpression<'a>) {
        self.descend(|visitor| walk::walk_jsx_member_expression(visitor, member));
    }

    fn visit_statement(&mut self, statement: &Statement<'a>) {
        if statement.span() == self.target {
            self.role = Some(Role::Statement);
        }
        self.descend(|visitor| walk::walk_statement(visitor, statement));
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        if self.role.is_none() && expression.span() == self.target {
            self.role = match expression {
                Expression::ParenthesizedExpression(_) => Some(Role::Group),
                _ => Some(Role::Expression),
            };
        }
        self.descend(|visitor| walk::walk_expression(visitor, expression));
    }
}

// Print an initializer so an object cannot become a block. Extract only its
// parsed span: neither a document terminator nor a wrapper belongs in the edit.
fn expression_text(
    source: &str,
    language: Language,
    options: &FormatOptions,
    eol: EndOfLine,
    grouped: bool,
) -> Option<String> {
    let wrapper = format!("const x = {source};");
    let printed = format(&wrapper, language, options, eol).ok()?;
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, &printed, source_type(language)).parse();
    if !parsed.diagnostics.is_empty() {
        return None;
    }
    let [Statement::VariableDeclaration(declaration)] = parsed.program.body.as_slice() else {
        return None;
    };
    let [declarator] = declaration.declarations.as_slice() else {
        return None;
    };
    let value = declarator.init.as_ref()?;
    let text = value.span().source_text(&printed);
    if grouped && !matches!(value, Expression::ParenthesizedExpression(_)) {
        Some(format!("({text})"))
    } else {
        Some(text.to_owned())
    }
}

/// Return a replacement for an exact JS-family syntax node, or no edit if its
/// role or grouping is uncertain. Input and output offsets are document bytes.
pub fn format_selection(
    document: &str,
    range: Range<usize>,
    language: Language,
    options: &FormatOptions,
    cancel: &AtomicBool,
) -> Result<Option<Edit>, FormatError> {
    check_cancel(cancel)?;
    if document.len() > MAX_FORMAT_BYTES {
        return Err(FormatError::TooLarge {
            len: document.len(),
            max: MAX_FORMAT_BYTES,
        });
    }
    let Some(source) = document.get(range.clone()) else {
        return Ok(None);
    };
    if language == Language::Json || source.is_empty() {
        return Ok(None);
    }
    options.validate()?;
    if !can_parse(document, language, cancel)? {
        return Ok(None);
    }
    let arena = Allocator::default();
    let kind = source_type(language);
    let original = Parser::new(&arena, document, kind).parse();
    check_cancel(cancel)?;
    if let Some(error) = original.diagnostics.first() {
        let label = error.labels.first();
        let start = label.map_or(0, |label| label.offset() as usize);
        return Err(FormatError::Syntax {
            message: error.message.to_string(),
            start,
            end: start + label.map_or(0, |label| label.len() as usize),
        });
    }
    let target = Span::new(range.start as u32, range.end as u32);
    let Some(role) = Selection::find(&original.program, target) else {
        return Ok(None);
    };
    check_cancel(cancel)?;
    let eol = options.end_of_line.resolve(document);
    let replacement = match role {
        Role::Statement => format(source, language, options, eol)
            .ok()
            .map(|text| text.trim_end_matches(['\r', '\n']).to_owned()),
        _ => expression_text(source, language, options, eol, role == Role::Group),
    };
    check_cancel(cancel)?;
    let Some(text) = replacement.filter(|text| text != source) else {
        return Ok(None);
    };
    if document.len() - source.len() + text.len() > MAX_FORMAT_BYTES {
        return Ok(None);
    }
    let mut candidate = document.to_owned();
    candidate.replace_range(range.clone(), &text);
    if !can_parse(&candidate, language, cancel)? {
        return Ok(None);
    }
    let parsed = Parser::new(&arena, &candidate, kind).parse();
    check_cancel(cancel)?;
    let updated = Span::new(target.start, target.start + text.len() as u32);
    // Even a clean parse can have absorbed the next statement through ASI.
    let safe = parsed.diagnostics.is_empty()
        && Selection::find(&parsed.program, updated) == Some(role)
        && original.program.comments.len() == parsed.program.comments.len()
        && original.program.content_eq(&parsed.program);
    check_cancel(cancel)?;
    if !safe {
        return Ok(None);
    }
    Ok(tighten(document, &text, range, 0..text.len()))
}
