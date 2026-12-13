//! JSON and JSON with comments, formatted the way Prettier prints `.json`: an object stays
//! open when the source has a newline after its `{`, and any other object or array is joined
//! on one line when it fits. Strings, numbers and comments are kept as written. The reader is
//! lenient (comments, single-quoted strings, trailing commas, bare words) and the output has no
//! trailing commas. The same reader serves the `.oxfmtrc.json` and `.prettierrc` files.

use crate::options::{EndOfLine, FormatOptions, IndentStyle};

/// Containers nested deeper than this are refused, so a hostile file cannot overflow the stack.
const MAX_DEPTH: usize = 200;

#[derive(Debug)]
pub(crate) struct SyntaxError {
    pub message: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tok {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Str,
    Atom,
    LineComment,
    BlockComment,
}

impl Tok {
    fn is_comment(self) -> bool {
        matches!(self, Self::LineComment | Self::BlockComment)
    }
}

#[derive(Clone, Copy, Debug)]
struct Token {
    tok: Tok,
    start: usize,
    end: usize,
    /// Line breaks between the previous token and this one.
    newlines: u32,
}

fn error(message: &str, start: usize, end: usize) -> SyntaxError {
    SyntaxError {
        message: message.to_string(),
        start,
        end,
    }
}

fn lex(src: &str) -> Result<Vec<Token>, SyntaxError> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = if src.starts_with('\u{feff}') { 3 } else { 0 };
    let mut newlines = 0u32;
    while i < bytes.len() {
        let c = bytes[i];
        let (tok, end) = match c {
            b'\n' => {
                newlines = newlines.saturating_add(1);
                i += 1;
                continue;
            }
            b'\r' => {
                if bytes.get(i + 1) != Some(&b'\n') {
                    newlines = newlines.saturating_add(1);
                }
                i += 1;
                continue;
            }
            b' ' | b'\t' | 0x0b | 0x0c => {
                i += 1;
                continue;
            }
            b'{' => (Tok::LBrace, i + 1),
            b'}' => (Tok::RBrace, i + 1),
            b'[' => (Tok::LBracket, i + 1),
            b']' => (Tok::RBracket, i + 1),
            b',' => (Tok::Comma, i + 1),
            b':' => (Tok::Colon, i + 1),
            b'"' | b'\'' => (Tok::Str, string_end(bytes, i)?),
            b'/' => match bytes.get(i + 1) {
                Some(b'/') => {
                    let mut end = i + 2;
                    while end < bytes.len() && bytes[end] != b'\n' && bytes[end] != b'\r' {
                        end += 1;
                    }
                    while end > i + 2 && matches!(bytes[end - 1], b' ' | b'\t') {
                        end -= 1;
                    }
                    (Tok::LineComment, end)
                }
                Some(b'*') => match src[i + 2..].find("*/") {
                    Some(at) => (Tok::BlockComment, i + 2 + at + 2),
                    None => return Err(error("unterminated comment", i, src.len())),
                },
                _ => return Err(error("unexpected '/'", i, i + 1)),
            },
            _ => {
                let mut end = i + 1;
                while end < bytes.len()
                    && !matches!(
                        bytes[end],
                        b' ' | b'\t'
                            | b'\n'
                            | b'\r'
                            | b'{'
                            | b'}'
                            | b'['
                            | b']'
                            | b','
                            | b':'
                            | b'"'
                            | b'\''
                            | b'/'
                    )
                {
                    end += 1;
                }
                (Tok::Atom, end)
            }
        };
        tokens.push(Token {
            tok,
            start: i,
            end,
            newlines,
        });
        newlines = 0;
        i = end;
    }
    Ok(tokens)
}

/// The offset just after the closing quote of the string that starts at `start`.
fn string_end(bytes: &[u8], start: usize) -> Result<usize, SyntaxError> {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' | b'\r' => return Err(error("line break in a string", start, i)),
            c if c == quote => return Ok(i + 1),
            _ => i += 1,
        }
    }
    Err(error("unterminated string", start, bytes.len()))
}

#[derive(Debug)]
pub(crate) struct Comment {
    text: String,
}

#[derive(Debug)]
pub(crate) enum Value {
    Scalar(String),
    Array(Container),
    Object(Container),
}

#[derive(Debug)]
pub(crate) struct Node {
    pub value: Value,
    /// Width of the node printed on one line, or `None` when it cannot be (comments, blank
    /// lines, or an object the source kept open).
    flat: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct Container {
    pub items: Vec<Item>,
    /// Comments after the last item, or the only content of an empty container.
    dangling: Vec<Comment>,
}

#[derive(Debug)]
pub(crate) struct Item {
    leading: Vec<Comment>,
    /// The key as written, quotes included. `None` in an array.
    pub key: Option<String>,
    pub node: Node,
    /// Comments on the same line after the value.
    trailing: Vec<Comment>,
    blank_before: bool,
}

#[derive(Debug)]
pub(crate) struct Document {
    leading: Vec<Comment>,
    pub root: Option<Node>,
    trailing: Vec<Comment>,
}

struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

pub(crate) fn parse_document(src: &str) -> Result<Document, SyntaxError> {
    let tokens = lex(src)?;
    let mut parser = Parser {
        src,
        tokens,
        pos: 0,
        depth: 0,
    };
    let leading = parser.comments();
    if parser.peek().is_none() {
        return Ok(Document {
            leading,
            root: None,
            trailing: Vec::new(),
        });
    }
    let root = parser.value()?;
    let trailing = parser.comments();
    if let Some(token) = parser.peek() {
        return Err(error(
            "unexpected content after the value",
            token.start,
            token.end,
        ));
    }
    Ok(Document {
        leading,
        root: Some(root),
        trailing,
    })
}

impl Parser<'_> {
    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.pos).copied()
    }

    fn end_error(&self, message: &str) -> SyntaxError {
        error(message, self.src.len(), self.src.len())
    }

    fn token_error(&self, message: &str, token: Token) -> SyntaxError {
        error(message, token.start, token.end)
    }

    fn comment(&self, token: Token) -> Comment {
        let raw = &self.src[token.start..token.end];
        Comment {
            text: raw.replace("\r\n", "\n").replace('\r', "\n"),
        }
    }

    /// Takes the comments that follow, whatever line they are on.
    fn comments(&mut self) -> Vec<Comment> {
        let mut found = Vec::new();
        while let Some(token) = self.peek() {
            if !token.tok.is_comment() {
                break;
            }
            found.push(self.comment(token));
            self.pos += 1;
        }
        found
    }

    /// Takes the comments that start on the line the previous token ended on.
    fn same_line_comments(&mut self) -> Vec<Comment> {
        let mut found = Vec::new();
        while let Some(token) = self.peek() {
            if !token.tok.is_comment() || token.newlines > 0 {
                break;
            }
            found.push(self.comment(token));
            self.pos += 1;
        }
        found
    }

    fn value(&mut self) -> Result<Node, SyntaxError> {
        let Some(token) = self.peek() else {
            return Err(self.end_error("expected a value"));
        };
        match token.tok {
            Tok::Str | Tok::Atom => {
                self.pos += 1;
                let text = self.src[token.start..token.end].to_string();
                let flat = Some(text.chars().count());
                Ok(Node {
                    value: Value::Scalar(text),
                    flat,
                })
            }
            Tok::LBrace => self.container(true),
            Tok::LBracket => self.container(false),
            _ => Err(self.token_error("expected a value", token)),
        }
    }

    fn container(&mut self, object: bool) -> Result<Node, SyntaxError> {
        let open = self.tokens[self.pos];
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.token_error("nesting is too deep", open));
        }
        self.pos += 1;
        let close = if object { Tok::RBrace } else { Tok::RBracket };
        let closer = if object { "'}'" } else { "']'" };
        let expand = object && self.peek().is_some_and(|token| token.newlines > 0);

        let mut items: Vec<Item> = Vec::new();
        let mut dangling = Vec::new();
        loop {
            let blank_before = self.peek().is_some_and(|token| token.newlines >= 2);
            let leading = self.comments();
            let Some(token) = self.peek() else {
                return Err(self.token_error("unterminated container", open));
            };
            if token.tok == close {
                self.pos += 1;
                dangling = leading;
                break;
            }
            let key = if object {
                if !matches!(token.tok, Tok::Str | Tok::Atom) {
                    return Err(self.token_error("expected a key", token));
                }
                self.pos += 1;
                match self.peek() {
                    Some(colon) if colon.tok == Tok::Colon => self.pos += 1,
                    Some(other) => return Err(self.token_error("expected ':'", other)),
                    None => return Err(self.end_error("expected ':'")),
                }
                Some(self.src[token.start..token.end].to_string())
            } else {
                None
            };
            let node = self.value()?;
            let mut trailing = self.same_line_comments();
            let last = match self.peek() {
                Some(next) if next.tok == Tok::Comma => {
                    self.pos += 1;
                    trailing.extend(self.same_line_comments());
                    false
                }
                Some(next) if next.tok == close => {
                    self.pos += 1;
                    true
                }
                Some(next) => {
                    return Err(self.token_error(&format!("expected ',' or {closer}"), next));
                }
                None => return Err(self.token_error("unterminated container", open)),
            };
            items.push(Item {
                leading,
                key,
                node,
                trailing,
                blank_before,
            });
            if last {
                break;
            }
        }
        self.depth -= 1;
        if let Some(first) = items.first_mut() {
            first.blank_before = false;
        }
        let flat = flat_width(&items, &dangling, object, expand);
        let container = Container { items, dangling };
        let value = if object {
            Value::Object(container)
        } else {
            Value::Array(container)
        };
        Ok(Node { value, flat })
    }
}

/// Width of a container on one line, or `None` when it has to stay broken.
fn flat_width(items: &[Item], dangling: &[Comment], object: bool, expand: bool) -> Option<usize> {
    if !dangling.is_empty() {
        return None;
    }
    if items.is_empty() {
        return Some(2);
    }
    if object && expand {
        return None;
    }
    let mut width = 0usize;
    for item in items {
        if !item.leading.is_empty() || !item.trailing.is_empty() || item.blank_before {
            return None;
        }
        width = width.saturating_add(item.node.flat?);
        if let Some(key) = &item.key {
            width = width.saturating_add(key.chars().count() + 2);
        }
    }
    let separators = 2 * (items.len() - 1);
    let brackets = if object { 4 } else { 2 };
    Some(width.saturating_add(separators + brackets))
}

struct Printer {
    out: String,
    /// One level of indent: a tab, or `tab_width` spaces.
    unit: String,
    indent_width: usize,
    print_width: usize,
}

impl Printer {
    fn indent(&mut self, level: usize) {
        for _ in 0..level {
            self.out.push_str(&self.unit);
        }
    }

    /// Prints `node` starting at column `col`, with `trail` characters (a comma) after it.
    fn node(&mut self, node: &Node, level: usize, col: usize, trail: usize) {
        let (container, object) = match &node.value {
            Value::Scalar(text) => {
                self.out.push_str(text);
                return;
            }
            Value::Array(container) => (container, false),
            Value::Object(container) => (container, true),
        };
        if container.items.is_empty() && container.dangling.is_empty() {
            self.out.push_str(if object { "{}" } else { "[]" });
            return;
        }
        if node
            .flat
            .is_some_and(|flat| col.saturating_add(flat).saturating_add(trail) <= self.print_width)
        {
            self.flat(node);
            return;
        }
        self.out.push(if object { '{' } else { '[' });
        let count = container.items.len();
        for (index, item) in container.items.iter().enumerate() {
            self.out.push('\n');
            if item.blank_before {
                self.out.push('\n');
            }
            for comment in &item.leading {
                self.indent(level + 1);
                self.out.push_str(&comment.text);
                self.out.push('\n');
            }
            self.indent(level + 1);
            let mut col = (level + 1) * self.indent_width;
            if let Some(key) = &item.key {
                self.out.push_str(key);
                self.out.push_str(": ");
                col += key.chars().count() + 2;
            }
            let last = index + 1 == count;
            self.node(&item.node, level + 1, col, usize::from(!last));
            if !last {
                self.out.push(',');
            }
            for comment in &item.trailing {
                self.out.push(' ');
                self.out.push_str(&comment.text);
            }
        }
        for comment in &container.dangling {
            self.out.push('\n');
            self.indent(level + 1);
            self.out.push_str(&comment.text);
        }
        self.out.push('\n');
        self.indent(level);
        self.out.push(if object { '}' } else { ']' });
    }

    fn flat(&mut self, node: &Node) {
        let (container, object) = match &node.value {
            Value::Scalar(text) => {
                self.out.push_str(text);
                return;
            }
            Value::Array(container) => (container, false),
            Value::Object(container) => (container, true),
        };
        if container.items.is_empty() {
            self.out.push_str(if object { "{}" } else { "[]" });
            return;
        }
        self.out.push_str(if object { "{ " } else { "[" });
        for (index, item) in container.items.iter().enumerate() {
            if index > 0 {
                self.out.push_str(", ");
            }
            if let Some(key) = &item.key {
                self.out.push_str(key);
                self.out.push_str(": ");
            }
            self.flat(&item.node);
        }
        self.out.push_str(if object { " }" } else { "]" });
    }
}

/// Formats `text`. `eol` is the resolved line ending (never `Auto`).
pub(crate) fn format(
    text: &str,
    options: &FormatOptions,
    eol: EndOfLine,
) -> Result<String, SyntaxError> {
    let document = parse_document(text)?;
    let mut printer = Printer {
        out: String::with_capacity(text.len()),
        unit: match options.indent_style {
            IndentStyle::Tabs => "\t".to_string(),
            IndentStyle::Spaces => " ".repeat(usize::from(options.tab_width)),
        },
        indent_width: usize::from(options.tab_width),
        print_width: usize::from(options.print_width),
    };
    if text.starts_with('\u{feff}') {
        printer.out.push('\u{feff}');
    }
    let mut wrote = false;
    for comment in &document.leading {
        printer.out.push_str(&comment.text);
        printer.out.push('\n');
        wrote = true;
    }
    if let Some(root) = &document.root {
        printer.node(root, 0, 0, 0);
        printer.out.push('\n');
        wrote = true;
    }
    for comment in &document.trailing {
        printer.out.push_str(&comment.text);
        printer.out.push('\n');
        wrote = true;
    }
    let mut out = printer.out;
    if !wrote {
        out.clear();
    }
    if eol != EndOfLine::Lf {
        out = out.replace('\n', eol.as_str());
    }
    Ok(out)
}
