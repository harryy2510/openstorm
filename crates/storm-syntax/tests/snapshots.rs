//! Highlight spans for a small sample of each language. Each line of a snapshot is the token
//! kind and the span's text between bars. Read a changed snapshot before accepting it.

use storm_syntax::{Language, SyntaxTree};

fn snapshot(language: Language, text: &str) -> Vec<String> {
    let mut tree = SyntaxTree::new(language).unwrap();
    tree.parse(text).unwrap();
    tree.highlights(text, 0..text.len())
        .iter()
        .map(|span| {
            format!(
                "{} |{}|",
                span.kind.name(),
                text[span.range.clone()].replace('\n', "\\n")
            )
        })
        .collect()
}

#[test]
fn typescript_spans() {
    let text = "interface Foo { bar: string }\nconst x: number = 42; // done\n";
    assert_eq!(
        snapshot(Language::TypeScript, text),
        [
            "keyword |interface|",
            "type |Foo|",
            "punctuation.bracket |{|",
            "property |bar|",
            "type.builtin |string|",
            "punctuation.bracket |}|",
            "keyword |const|",
            "variable |x|",
            "type.builtin |number|",
            "operator |=|",
            "number |42|",
            "punctuation |;|",
            "comment |// done|",
        ]
    );
}

#[test]
fn tsx_spans() {
    let text = "const el = <div className=\"a\">hi</div>;\n";
    assert_eq!(
        snapshot(Language::Tsx, text),
        [
            "keyword |const|",
            "variable |el|",
            "operator |=|",
            "punctuation.bracket |<|",
            "tag |div|",
            "attribute |className|",
            "operator |=|",
            "string |\"a\"|",
            "punctuation.bracket |>|",
            "punctuation.bracket |</|",
            "tag |div|",
            "punctuation.bracket |>|",
            "punctuation |;|",
        ]
    );
}

#[test]
fn javascript_spans() {
    let text = "const total = items.length + 1;\nfunction add(a, b) { return a + b; }\n";
    assert_eq!(
        snapshot(Language::JavaScript, text),
        [
            "keyword |const|",
            "variable |total|",
            "operator |=|",
            "variable |items|",
            "punctuation |.|",
            "property |length|",
            "operator |+|",
            "number |1|",
            "punctuation |;|",
            "keyword |function|",
            "function |add|",
            "punctuation.bracket |(|",
            "variable |a|",
            "punctuation |,|",
            "variable |b|",
            "punctuation.bracket |)|",
            "punctuation.bracket |{|",
            "keyword |return|",
            "variable |a|",
            "operator |+|",
            "variable |b|",
            "punctuation |;|",
            "punctuation.bracket |}|",
        ]
    );
}

#[test]
fn json_spans() {
    let text = r#"{"name": "storm", "n": [1, true, null], "e": "x\ty"}"#;
    assert_eq!(
        snapshot(Language::Json, text),
        [
            "property |\"name\"|",
            "string |\"storm\"|",
            "property |\"n\"|",
            "number |1|",
            "constant.builtin |true|",
            "constant.builtin |null|",
            "property |\"e\"|",
            "string |\"x|",
            "escape |\\t|",
            "string |y\"|",
        ]
    );
}

#[test]
fn css_spans() {
    let text = ".btn:hover { margin: 4px auto; }\n";
    assert_eq!(
        snapshot(Language::Css, text),
        [
            "punctuation |.|",
            "property |btn|",
            "punctuation |:|",
            "attribute |hover|",
            "punctuation.bracket |{|",
            "property |margin|",
            "punctuation |:|",
            "number |4|",
            "type |px|",
            "punctuation |;|",
            "punctuation.bracket |}|",
        ]
    );
}
