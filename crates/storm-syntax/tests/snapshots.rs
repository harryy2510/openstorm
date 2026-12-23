//! Highlight spans for a small sample of each language. Each line of a snapshot is the token
//! kind and the span's text between bars. Read a changed snapshot before accepting it.

use std::ops::Range;

use storm_syntax::{Language, SyntaxTree, TokenKind};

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

#[test]
fn syntax_paths() {
    use std::path::Path;
    use storm_syntax::CommentStyle;

    for (path, expected) in [
        ("page.HtMl", Some(Language::Html)),
        ("page.HTM", Some(Language::Html)),
        ("theme.ScSs", Some(Language::Scss)),
        ("theme.CsS", Some(Language::Css)),
        ("page.JsX", Some(Language::JavaScript)),
        ("page.html.bak", None),
        ("theme.sass", None),
    ] {
        assert_eq!(Language::from_path(Path::new(path)), expected, "{path}");
    }
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(OsStr::from_bytes(b"page.html\xff"));
        assert_eq!(Language::from_path(path), None);
        let path = Path::new(OsStr::from_bytes(b"\xff.scss"));
        assert_eq!(Language::from_path(path), Some(Language::Scss));
    }
    for (language, name, style) in [
        (Language::Html, "html", CommentStyle::Block("<!--", "-->")),
        (Language::Scss, "scss", CommentStyle::Line("//")),
    ] {
        assert!(Language::ALL.contains(&language));
        assert_eq!(language.name(), name);
        assert_eq!(language.comment_style(), Some(style));
    }
}

#[test]
fn html_scss_queries() {
    let html = r#"<p id="one">hi</p><!-- ok -->"#;
    assert_eq!(
        snapshot(Language::Html, html),
        [
            "punctuation.bracket |<|",
            "tag |p|",
            "attribute |id|",
            "string |one|",
            "punctuation.bracket |>|",
            "punctuation.bracket |</|",
            "tag |p|",
            "punctuation.bracket |>|",
            "comment |<!-- ok -->|",
        ]
    );

    let scss = "$ink: red; @mixin box { .inner { color: $ink; } } .outer { @include box; }";
    assert_eq!(
        snapshot(Language::Scss, scss),
        [
            "variable |$ink|",
            "string |red|",
            "keyword |@mixin|",
            "function |box|",
            "property |inner|",
            "property |color|",
            "variable |$ink|",
            "property |outer|",
            "keyword |@include|",
            "function |box|",
        ]
    );
    assert_scss_spans(
        ".outer { .child { color: $ink; } }",
        [
            (10..15, "child", TokenKind::Property),
            (18..23, "color", TokenKind::Property),
            (25..29, "$ink", TokenKind::Variable),
        ],
    );
    assert_scss_spans(
        "@use 'library'; library.$color: blue; .a { color: library.$color; }",
        [
            (16..30, "library.$color", TokenKind::Variable),
            (32..36, "blue", TokenKind::String),
            (43..48, "color", TokenKind::Property),
            (50..64, "library.$color", TokenKind::Variable),
        ],
    );
    let css = snapshot(Language::Css, scss);
    assert!(!css.iter().any(|token| token == "variable |$ink|"));
    assert!(!css.iter().any(|token| token == "function |box|"));
}

fn assert_scss_spans<const N: usize>(text: &str, expected: [(Range<usize>, &str, TokenKind); N]) {
    let mut tree = SyntaxTree::new(Language::Scss).unwrap();
    tree.parse(text).unwrap();
    assert!(!tree.has_errors());
    let spans = tree.highlights(text, 0..text.len());
    for (range, token, kind) in expected {
        assert_eq!(&text[range.clone()], token);
        assert!(
            spans.iter().any(|s| s.range == range && s.kind == kind),
            "expected {kind:?} at {range:?} for {token:?}, actual spans {spans:?}"
        );
    }
}
