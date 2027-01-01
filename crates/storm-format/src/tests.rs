use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::*;

/// A fresh directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("openstorm-format-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn file(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(text: &str, language: Language, options: &FormatOptions) -> String {
    format_to_string(text, language, options, &AtomicBool::new(false)).unwrap()
}

fn fmt(text: &str, language: Language) -> String {
    run(text, language, &FormatOptions::default())
}

fn edits(text: &str, language: Language) -> Result<Vec<Edit>, FormatError> {
    format(
        text,
        language,
        &FormatOptions::default(),
        &AtomicBool::new(false),
    )
}

// Snapshots for the pinned Oxc printer and the JSON formatter.

#[test]
fn typescript_is_formatted() {
    let text = "const a = {b:1,c:[1,2,3]}\nfunction f(x:number,y:string){return x+y}\n";
    assert_eq!(
        fmt(text, Language::TypeScript),
        "const a = { b: 1, c: [1, 2, 3] };\nfunction f(x: number, y: string) {\n  return x + y;\n}\n"
    );
}

#[test]
fn tsx_is_formatted() {
    let text = "const el = <div className='a'>{x}</div>\n";
    assert_eq!(
        fmt(text, Language::Tsx),
        "const el = <div className=\"a\">{x}</div>;\n"
    );
}

#[test]
fn javascript_is_formatted() {
    let text = "var a = function(){ return 1 }\n";
    assert_eq!(
        fmt(text, Language::JavaScript),
        "var a = function () {\n  return 1;\n};\n"
    );
}

#[test]
fn jsx_is_formatted() {
    let text = "const el = <b id='x'>hi</b>\n";
    assert_eq!(fmt(text, Language::Jsx), "const el = <b id=\"x\">hi</b>;\n");
}

#[test]
fn json_is_formatted() {
    let text = "{\"a\":1,\"b\":[1,2,3],\"c\":{\"d\":null}}";
    assert_eq!(
        fmt(text, Language::Json),
        "{ \"a\": 1, \"b\": [1, 2, 3], \"c\": { \"d\": null } }\n"
    );
}

#[test]
fn json_object_stays_open_when_the_source_opens_it() {
    let text = "{\n\"a\":1,\n\"b\":[1,2]}";
    assert_eq!(
        fmt(text, Language::Json),
        "{\n  \"a\": 1,\n  \"b\": [1, 2]\n}\n"
    );
}

#[test]
fn json_array_that_does_not_fit_gets_one_element_per_line() {
    let text = "[1111111111,2222222222,3333333333,4444444444,5555555555,6666666666,7777777777,8888888888,9999999999]";
    assert_eq!(
        fmt(text, Language::Json),
        "[\n  1111111111,\n  2222222222,\n  3333333333,\n  4444444444,\n  5555555555,\n  6666666666,\n  7777777777,\n  8888888888,\n  9999999999\n]\n"
    );
}

#[test]
fn json_keeps_comments_and_one_blank_line() {
    let text = "{\n  // c\n  \"a\": 1, // t\n\n\n  \"b\": 2\n}\n";
    assert_eq!(
        fmt(text, Language::Json),
        "{\n  // c\n  \"a\": 1, // t\n\n  \"b\": 2\n}\n"
    );
}

#[test]
fn json_drops_trailing_commas_and_keeps_strings_as_written() {
    let text = "{\"a\": 'x\\n', \"b\": [1, 2,],}";
    assert_eq!(
        fmt(text, Language::Json),
        "{ \"a\": 'x\\n', \"b\": [1, 2] }\n"
    );
}

#[test]
fn empty_json_containers_and_empty_text_are_stable() {
    assert_eq!(fmt("{ }", Language::Json), "{}\n");
    assert_eq!(fmt("[\n]", Language::Json), "[]\n");
    assert_eq!(fmt("  \n", Language::Json), "");
}

// A file with a syntax error returns an error and no edits.

#[test]
fn a_syntax_error_returns_an_error_and_no_edits_in_every_language() {
    let cases = [
        ("const = ;", Language::TypeScript),
        ("const a = <div>;", Language::Tsx),
        ("function (", Language::JavaScript),
        ("const a = <div", Language::Jsx),
        ("{\"a\": }", Language::Json),
    ];
    for (text, language) in cases {
        let result = edits(text, language);
        assert!(
            matches!(result, Err(FormatError::Syntax { .. })),
            "{language:?}: {result:?}"
        );
    }
}

#[test]
fn a_syntax_error_reports_a_position_inside_the_text() {
    let text = "const a = 1;\nconst = ;\n";
    let Err(FormatError::Syntax { start, end, .. }) = edits(text, Language::TypeScript) else {
        panic!("expected a syntax error");
    };
    assert!(start <= end && end <= text.len());
    assert!(start >= "const a = 1;\n".len());
}

#[test]
fn malformed_json_is_rejected() {
    for text in [
        "{\"a\":1 \"b\":2}",
        "[1,2",
        "{} {}",
        "{\"a\" 1}",
        "[,1]",
        "\"open",
        "/* open",
    ] {
        assert!(
            matches!(edits(text, Language::Json), Err(FormatError::Syntax { .. })),
            "{text}"
        );
    }
}

#[test]
fn json_nesting_past_the_limit_is_an_error_not_a_stack_overflow() {
    let text = "[".repeat(1_000) + &"]".repeat(1_000);
    assert!(matches!(
        edits(&text, Language::Json),
        Err(FormatError::Syntax { .. })
    ));
}

// Config options change the output.

#[test]
fn single_quote_option_changes_quotes() {
    let text = "const s = \"hi\";\n";
    assert_eq!(fmt(text, Language::TypeScript), text);
    let options = FormatOptions {
        quote_style: QuoteStyle::Single,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(text, Language::TypeScript, &options),
        "const s = 'hi';\n"
    );
}

#[test]
fn semicolon_option_removes_semicolons() {
    let options = FormatOptions {
        semicolons: false,
        ..FormatOptions::default()
    };
    assert_eq!(
        run("const a = 1;\n", Language::TypeScript, &options),
        "const a = 1\n"
    );
}

#[test]
fn print_width_option_changes_wrapping() {
    let text = "const o = { a: 1, b: 2 };\n";
    assert_eq!(fmt(text, Language::TypeScript), text);
    let options = FormatOptions {
        print_width: 10,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(text, Language::TypeScript, &options),
        "const o =\n  {\n    a: 1,\n    b: 2,\n  };\n"
    );
}

#[test]
fn trailing_comma_option_drops_the_last_comma() {
    let options = FormatOptions {
        print_width: 10,
        trailing_comma: TrailingComma::None,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(
            "const o = { a: 1, b: 2 };\n",
            Language::TypeScript,
            &options
        ),
        "const o =\n  {\n    a: 1,\n    b: 2\n  };\n"
    );
}

#[test]
fn tab_width_and_tabs_change_the_indent() {
    let text = "function f() {\nreturn 1;\n}\n";
    let wide = FormatOptions {
        tab_width: 4,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(text, Language::JavaScript, &wide),
        "function f() {\n    return 1;\n}\n"
    );
    let tabs = FormatOptions {
        indent_style: IndentStyle::Tabs,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(text, Language::JavaScript, &tabs),
        "function f() {\n\treturn 1;\n}\n"
    );
}

#[test]
fn json_follows_the_indent_and_width_options() {
    let text = "{\n\"a\":[1,2]}";
    let wide = FormatOptions {
        tab_width: 4,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(text, Language::Json, &wide),
        "{\n    \"a\": [1, 2]\n}\n"
    );
    let tabs = FormatOptions {
        indent_style: IndentStyle::Tabs,
        ..FormatOptions::default()
    };
    assert_eq!(run(text, Language::Json, &tabs), "{\n\t\"a\": [1, 2]\n}\n");
    let narrow = FormatOptions {
        print_width: 8,
        ..FormatOptions::default()
    };
    assert_eq!(
        run("{\n\"a\":[1,2]}", Language::Json, &narrow),
        "{\n  \"a\": [\n    1,\n    2\n  ]\n}\n"
    );
}

#[test]
fn invalid_option_ranges_are_rejected() {
    let cancel = AtomicBool::new(false);
    let width = FormatOptions {
        print_width: 0,
        ..FormatOptions::default()
    };
    assert!(matches!(
        format("a;", Language::TypeScript, &width, &cancel),
        Err(FormatError::InvalidOptions(_))
    ));
    let tab = FormatOptions {
        tab_width: 25,
        ..FormatOptions::default()
    };
    assert!(matches!(
        format("{}", Language::Json, &tab, &cancel),
        Err(FormatError::InvalidOptions(_))
    ));
}

// Config files.

#[test]
fn prettierrc_options_are_read() {
    let text = r#"{
        "printWidth": 100, "tabWidth": 4, "useTabs": true, "semi": false,
        "singleQuote": true, "jsxSingleQuote": true, "quoteProps": "consistent",
        "trailingComma": "es5", "bracketSpacing": false, "bracketSameLine": true,
        "arrowParens": "avoid", "endOfLine": "crlf", "objectWrap": "collapse"
    }"#;
    let options = options_from_json(text).unwrap();
    assert_eq!(
        options,
        FormatOptions {
            print_width: 100,
            tab_width: 4,
            indent_style: IndentStyle::Tabs,
            semicolons: false,
            quote_style: QuoteStyle::Single,
            jsx_quote_style: QuoteStyle::Single,
            quote_props: QuoteProps::Consistent,
            trailing_comma: TrailingComma::Es5,
            bracket_spacing: false,
            bracket_same_line: true,
            arrow_parens: ArrowParens::AsNeeded,
            end_of_line: EndOfLine::Crlf,
            object_wrap: ObjectWrap::Collapse,
        }
    );
}

#[test]
fn oxfmtrc_with_comments_and_unused_keys_is_read() {
    let text = "// formatter\n{ /* x */ \"semi\": false, // y\n \"$schema\": \"./schema.json\",\n \"overrides\": [{ \"files\": \"*.ts\" }],\n}";
    let options = options_from_json(text).unwrap();
    assert_eq!(
        options,
        FormatOptions {
            semicolons: false,
            ..FormatOptions::default()
        }
    );
}

#[test]
fn an_empty_config_gives_the_defaults() {
    assert_eq!(options_from_json("{}").unwrap(), FormatOptions::default());
    assert_eq!(options_from_json("").unwrap(), FormatOptions::default());
}

#[test]
fn config_options_change_the_output() {
    let options = options_from_json("{\"semi\": false, \"singleQuote\": true}").unwrap();
    assert_eq!(
        run("const s = \"x\";\n", Language::TypeScript, &options),
        "const s = 'x'\n"
    );
}

#[test]
fn bad_config_values_name_the_key() {
    for (text, key) in [
        ("{\"printWidth\": 0}", "printWidth"),
        ("{\"printWidth\": \"wide\"}", "printWidth"),
        ("{\"tabWidth\": 99}", "tabWidth"),
        ("{\"semi\": \"yes\"}", "semi"),
        ("{\"trailingComma\": \"some\"}", "trailingComma"),
        ("{\"arrowParens\": 1}", "arrowParens"),
        ("{\"useTabs\": [true]}", "useTabs"),
    ] {
        match options_from_json(text) {
            Err(ConfigError::Invalid { key: found, .. }) => assert_eq!(found, key, "{text}"),
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn a_config_that_is_not_json_is_a_syntax_error() {
    assert!(matches!(
        options_from_json("semi: false\n"),
        Err(ConfigError::Syntax(_))
    ));
    assert!(matches!(
        options_from_json("[1]"),
        Err(ConfigError::Syntax(_))
    ));
}

#[test]
fn find_config_returns_the_nearest_file_up_the_tree() {
    let dir = TempDir::new("find-config");
    let outer = dir.file(".prettierrc", "{}");
    let inner = dir.file("sub/.oxfmtrc.json", "{}");
    fs::create_dir_all(dir.path().join("sub/deep")).unwrap();
    fs::create_dir_all(dir.path().join("other")).unwrap();

    assert_eq!(find_config(&dir.path().join("sub/deep")), Some(inner));
    assert_eq!(find_config(&dir.path().join("other")), Some(outer));
}

#[test]
fn load_config_reads_a_file_and_reports_a_missing_or_huge_one() {
    let dir = TempDir::new("load-config");
    let path = dir.file(".prettierrc", "{\"tabWidth\": 8}");
    assert_eq!(load_config(&path).unwrap().tab_width, 8);

    assert!(matches!(
        load_config(&dir.path().join("missing")),
        Err(ConfigError::Io(_))
    ));

    let huge = dir.file(
        ".prettierrc.json",
        &" ".repeat(MAX_CONFIG_BYTES as usize + 1),
    );
    assert!(matches!(load_config(&huge), Err(ConfigError::TooLarge(_))));
}

#[test]
fn language_comes_from_the_extension() {
    for (name, language) in [
        ("a.ts", Language::TypeScript),
        ("a.mts", Language::TypeScript),
        ("a.tsx", Language::Tsx),
        ("a.js", Language::JavaScript),
        ("a.cjs", Language::JavaScript),
        ("a.jsx", Language::Jsx),
        ("a.JSON", Language::Json),
        ("tsconfig.jsonc", Language::Json),
    ] {
        assert_eq!(
            Language::from_path(Path::new(name)),
            Some(language),
            "{name}"
        );
    }
    assert_eq!(Language::from_path(Path::new("README.md")), None);
    assert_eq!(Language::from_path(Path::new("Makefile")), None);
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_has_no_language() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let path = Path::new(OsStr::from_bytes(b"a.t\xffs"));
    assert_eq!(Language::from_path(path), None);
}

// Edits.

#[test]
fn edits_applied_to_the_input_give_the_formatted_text() {
    let cases = [
        (
            "const a = {b:1,c:[1,2,3]}\nfunction f(x:number,y:string){return x+y}\n",
            Language::TypeScript,
        ),
        ("const el = <div className='a'>{x}</div>\n", Language::Tsx),
        (
            "var a = function(){ return 1 }\nvar b = 2\n",
            Language::JavaScript,
        ),
        ("const el = <b id='x'>hi</b>\n", Language::Jsx),
        ("{\"a\":1,\n\"b\":[1,2,3]}", Language::Json),
    ];
    for (text, language) in cases {
        let formatted = fmt(text, language);
        let list = edits(text, language).unwrap();
        assert!(!list.is_empty(), "{language:?}");
        assert_eq!(apply_edits(text, &list), formatted, "{language:?}");
    }
}

#[test]
fn a_changed_line_gives_one_edit_that_leaves_the_other_lines_alone() {
    let text = "const a = 1;\nconst b=2;\nconst c = 3;\n";
    let list = edits(text, Language::TypeScript).unwrap();
    assert_eq!(
        list,
        [Edit {
            start: 20,
            end: 21,
            text: " = ".to_string()
        }]
    );
    assert_eq!(
        apply_edits(text, &list),
        "const a = 1;\nconst b = 2;\nconst c = 3;\n"
    );
}

#[test]
fn text_that_is_already_formatted_gives_no_edits() {
    let text = "const a = 1;\n";
    assert_eq!(edits(text, Language::TypeScript).unwrap(), []);
    assert_eq!(edits("{ \"a\": 1 }\n", Language::Json).unwrap(), []);
}

#[test]
fn two_far_apart_changes_give_two_edits() {
    let mut text = String::from("const first=1;\n");
    for i in 0..200 {
        text.push_str(&format!("const v{i} = {i};\n"));
    }
    text.push_str("const last=2;\n");
    let list = edits(&text, Language::TypeScript).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].end < list[1].start);
    assert!(list[1].end - list[0].start > 2000);
    assert_eq!(apply_edits(&text, &list), fmt(&text, Language::TypeScript));
}

#[test]
fn crlf_input_keeps_crlf_line_endings() {
    assert_eq!(
        fmt("const a = 1\r\nconst b = 2\r\n", Language::TypeScript),
        "const a = 1;\r\nconst b = 2;\r\n"
    );
    assert_eq!(
        fmt("{\r\n\"a\": 1\r\n}\r\n", Language::Json),
        "{\r\n  \"a\": 1\r\n}\r\n"
    );
    // Only the semicolon changes, so the edit does not touch the line ends.
    let text = "const a = 1\r\nconst b = 2;\r\n";
    let list = edits(text, Language::TypeScript).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].text, ";");
}

#[test]
fn end_of_line_option_overrides_the_text() {
    let options = FormatOptions {
        end_of_line: EndOfLine::Lf,
        ..FormatOptions::default()
    };
    assert_eq!(
        run(
            "const a = 1\r\nconst b = 2\r\n",
            Language::TypeScript,
            &options
        ),
        "const a = 1;\nconst b = 2;\n"
    );
    let crlf = FormatOptions {
        end_of_line: EndOfLine::Crlf,
        ..FormatOptions::default()
    };
    assert_eq!(
        run("{\n\"a\": 1\n}\n", Language::Json, &crlf),
        "{\r\n  \"a\": 1\r\n}\r\n"
    );
}

#[test]
fn a_utf8_bom_in_json_is_kept() {
    assert_eq!(
        fmt("\u{feff}{\"a\":1}", Language::Json),
        "\u{feff}{ \"a\": 1 }\n"
    );
}

#[test]
fn text_over_the_size_limit_is_refused() {
    let text = "a".repeat(MAX_FORMAT_BYTES + 1);
    assert_eq!(
        edits(&text, Language::JavaScript),
        Err(FormatError::TooLarge {
            len: MAX_FORMAT_BYTES + 1,
            max: MAX_FORMAT_BYTES
        })
    );
}

#[test]
fn a_cancelled_run_returns_cancelled_and_no_edits() {
    let cancel = AtomicBool::new(true);
    for language in [Language::TypeScript, Language::Json] {
        assert_eq!(
            format("const a=1", language, &FormatOptions::default(), &cancel),
            Err(FormatError::Cancelled)
        );
    }
}

#[test]
fn a_long_single_line_json_array_is_formatted_into_lines() {
    let text = format!("[{}1]", "1,".repeat(200_000));
    let formatted = fmt(&text, Language::Json);
    assert_eq!(formatted.lines().count(), 200_003);
    let list = edits(&text, Language::Json).unwrap();
    assert_eq!(apply_edits(&text, &list), formatted);
}

// The diff on its own.

#[test]
fn edits_between_texts_apply_back_to_the_new_text() {
    // A small generator of line lists, so repeated lines, inserts and deletes all occur.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move |modulo: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % modulo
    };
    let words = ["a", "b", "}", "", "é", "long line here", "c"];
    for _ in 0..300 {
        let make = |next: &mut dyn FnMut(u64) -> u64| {
            let count = next(12);
            let mut text = String::new();
            for _ in 0..count {
                text.push_str(words[next(words.len() as u64) as usize]);
                text.push('\n');
            }
            if next(4) == 0 {
                text.push_str("tail");
            }
            text
        };
        let old = make(&mut next);
        let new = make(&mut next);
        let list = minimal_edits(&old, &new);
        assert_eq!(apply_edits(&old, &list), new, "{old:?} -> {new:?}");
        for pair in list.windows(2) {
            assert!(pair[0].end <= pair[1].start, "{old:?} -> {new:?}");
        }
        for edit in &list {
            assert!(old.is_char_boundary(edit.start) && old.is_char_boundary(edit.end));
        }
    }
}

#[test]
fn edits_stay_on_char_boundaries_in_multibyte_text() {
    let old = "héllo wörld\n";
    let new = "héllo wörld!\n";
    let list = minimal_edits(old, new);
    assert_eq!(
        list,
        [Edit {
            start: old.len() - 1,
            end: old.len() - 1,
            text: "!".to_string()
        }]
    );
}

#[test]
fn repeated_lines_are_handled_without_a_table_per_line_pair() {
    let old = "}\n".repeat(50_000);
    let new = "}\n".repeat(49_999);
    let list = minimal_edits(&old, &new);
    assert_eq!(apply_edits(&old, &list), new);
}

#[test]
fn a_changed_line_between_unique_lines_is_found_as_one_edit() {
    let old = "one\ntwo\nthree\nfour\nfive\n";
    let new = "one\ntwo\n3\nfour\nfive\n";
    let list = minimal_edits(old, new);
    assert_eq!(list.len(), 1);
    assert_eq!(apply_edits(old, &list), new);
    assert!(list[0].start >= "one\ntwo\n".len());
    assert!(list[0].end <= "one\ntwo\nthree\n".len());
}

#[test]
fn selection_uses_document_bytes_and_rejects_uncertain_ranges() {
    let source = "π({a:1});";
    let language = Language::TypeScript;
    let options = FormatOptions::default();
    let cancel = AtomicBool::new(false);
    let select = |range| format_selection(source, range, language, &options, &cancel);
    let edit = select(3..8).unwrap().unwrap();
    assert_eq!(apply_edits(source, &[edit]), "π({ a: 1 });");
    assert_eq!(select(1..8), Ok(None));
    assert_eq!(select(3..9), Ok(None));
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(select(3..8), Err(FormatError::Cancelled));
}

#[test]
fn selection_declines_deep_expression_trees() {
    let source = format!("send(a+b);{}x;", "x+".repeat(10_000));
    let language = Language::JavaScript;
    let options = FormatOptions::default();
    let cancel = AtomicBool::new(false);
    let result = format_selection(&source, 5..8, language, &options, &cancel);
    assert_eq!(result, Ok(None));
}

#[test]
fn selection_bounds_type_and_jsx_chains() {
    let options = FormatOptions::default();
    let cancel = AtomicBool::new(false);
    for depth in [3, 100_000] {
        let dots = ".B".repeat(depth);
        for neighbor in [
            format!("type T = number{};", "[]".repeat(depth)),
            format!("type T = A{dots};"),
            format!(r#"type T = import("m").A{dots};"#),
            format!("const el = <A{dots} />;"),
        ] {
            let source = format!("send(a+b); {neighbor}");
            let edit = format_selection(&source, 5..8, Language::Tsx, &options, &cancel).unwrap();
            if depth == 3 {
                let actual = apply_edits(&source, &[edit.unwrap()]);
                assert_eq!(actual, format!("send(a + b); {neighbor}"));
            } else {
                assert_eq!(edit, None);
            }
        }
    }
}

#[test]
fn selection_bounds_parser_recursion() {
    let options = FormatOptions::default();
    let cancel = AtomicBool::new(false);
    let language = Language::JavaScript;
    for depth in [3, 256, 1_000_000] {
        for expression in [
            format!("{}y", "!".repeat(depth)),
            format!("{}y{}", "(".repeat(depth), ")".repeat(depth)),
        ] {
            let neighbor = format!("const x = {expression};");
            let source = format!("send(a+b); {neighbor}");
            let edit = format_selection(&source, 5..8, language, &options, &cancel).unwrap();
            if depth == 3 {
                let actual = apply_edits(&source, &[edit.unwrap()]);
                assert_eq!(actual, format!("send(a + b); {neighbor}"));
            } else {
                assert_eq!(edit, None);
            }
        }
    }
}

#[test]
fn selection_declines_hidden_hashbang_code() {
    let options = FormatOptions::default();
    let cancel = AtomicBool::new(false);
    let select = |source: &str| {
        let start = source.find("a+b").unwrap();
        let range = start..start + 3;
        format_selection(source, range, Language::JavaScript, &options, &cancel).unwrap()
    };
    let unary = "!".repeat(1_000_000);
    for separator in ['\r', '\u{2028}', '\u{2029}'] {
        let source = format!("#!/usr/bin/env node{separator}const x = {unary}y;\nsend(a+b);");
        assert_eq!(select(&source), None);
        assert_eq!(select(&format!("\u{feff}{source}")), None);
    }
    let html = format!("<!-- comment\rconst x = {unary}y;\nsend(a+b);");
    assert_eq!(select(&html), None);
    for eol in ["\n", "\r\n"] {
        let source = format!("#!/usr/bin/env node{eol}const x = !!!y;{eol}send(a+b);");
        let plus = source.find('+').unwrap();
        let edit = select(&source).unwrap();
        let actual = (edit.start, edit.end, edit.text.as_str());
        assert_eq!(actual, (plus, plus + 1, " + "));
    }
}
