use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use storm_format::MAX_FORMAT_BYTES;

use crate::editor::tests::open;
use crate::editor::{Editor, Motion};

fn directory(name: &str) -> PathBuf {
    let id = std::process::id();
    let dir = std::env::temp_dir().join(format!("storm-selection-{name}-{id}"));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(".prettierrc"), "{}").unwrap();
    dir
}

fn select(view: &Entity<Editor>, cx: &mut VisualTestContext, start: usize, end: usize) {
    view.update(cx, |editor, cx| {
        editor.select_to(start, false, cx);
        editor.select_to(end, true, cx);
    });
}

fn text(view: &Entity<Editor>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |editor, _| editor.buffer().rope().to_string())
}

#[derive(Debug, PartialEq)]
struct State {
    text: String,
    selection: (usize, usize),
    version: u64,
    dirty: bool,
    undo: bool,
    redo: bool,
}

fn state(view: &Entity<Editor>, cx: &VisualTestContext) -> State {
    view.read_with(cx, |editor, _| {
        let buffer = editor.buffer();
        State {
            text: buffer.rope().to_string(),
            selection: (editor.anchor, editor.head),
            version: buffer.version(),
            dirty: buffer.is_modified(),
            undo: buffer.can_undo(),
            redo: buffer.can_redo(),
        }
    })
}

#[gpui_kit::test]
fn reformat_selected_argument(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = directory("argument");
    for config in ["{}", r#"{"semi":false}"#] {
        fs::write(dir.join(".prettierrc"), config).unwrap();
        for ext in ["js", "ts", "jsx", "tsx"] {
            let path = dir.join(format!("arg.{ext}"));
            let (view, cx) = open(cx, "send(a+b, c);", Some(path));
            select(&view, cx, 5, 8);
            cx.simulate_keystrokes("alt-cmd-l");
            assert_eq!(text(&view, cx), "send(a + b, c);");
            assert_eq!(state(&view, cx).selection, (5, 10));
        }
    }

    let original = "const π=0;\r\n2*(a+b);\r\nnext(  1 );";
    for reversed in [false, true] {
        let (view, cx) = open(cx, original, Some(dir.join("group.ts")));
        view.update(cx, |editor, cx| editor.replace(8..9, "1", cx));
        let before = "const π=1;\r\n2*(a+b);\r\nnext(  1 );";
        let after = "const π=1;\r\n2*(a + b);\r\nnext(  1 );";
        let start = "const π=1;\r\n2*".chars().count();
        let endpoints = |end| match reversed {
            true => (end, start),
            false => (start, end),
        };
        let (anchor, head) = endpoints(start + 5);
        select(&view, cx, anchor, head);
        cx.simulate_keystrokes("alt-cmd-l");
        assert_eq!(text(&view, cx), after);
        assert_eq!(state(&view, cx).selection, endpoints(start + 7));
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(text(&view, cx), before);
        cx.simulate_keystrokes("shift-cmd-z");
        assert_eq!(text(&view, cx), after);
        cx.simulate_keystrokes("cmd-z cmd-z");
        assert_eq!(text(&view, cx), original);
        assert!(!state(&view, cx).undo);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn reformat_selected_text(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = directory("text");
    fs::write(dir.join(".prettierrc"), r#"{"semi":false}"#).unwrap();
    for (source, selected) in [
        ("send('a+b');", "a+b"),
        ("// a+b\nx();", "a+b"),
        ("/* a+b */ x();", "a+b"),
        ("const x=<b>a+b</b>;", "a+b"),
        ("send(alpha);", "lph"),
        ("send('a+b', c);", "b', c"),
        ("send(a/*keep*/+b);", "a/*keep*/+b"),
        ("foo();\n(bar)();", "foo();"),
    ] {
        let (view, cx) = open(cx, source, Some(dir.join("text.tsx")));
        view.update(cx, |editor, cx| {
            editor.replace(source.len()..source.len(), " ", cx);
            editor.replace(0..0, " ", cx);
        });
        cx.simulate_keystrokes("cmd-z");
        let start = source.find(selected).unwrap();
        select(&view, cx, start, start + selected.len());
        let before = state(&view, cx);
        cx.simulate_keystrokes("alt-cmd-l");
        assert_eq!(state(&view, cx), before);
        view.read_with(cx, |editor, _| assert!(editor.format_error.is_none()));
        cx.simulate_keystrokes("shift-cmd-z");
        assert_eq!(text(&view, cx), format!(" {source} "));
        cx.simulate_keystrokes("cmd-z cmd-z");
        assert_eq!(text(&view, cx), source);
    }
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn reformat_selected_statement(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = directory("statement");
    let config = dir.join(".prettierrc");
    let source = "prev(  );\nconst x={a:1};\nnext(  );";
    let compact = r#"{"semi":false,"bracketSpacing":false}"#;
    for (options, expected) in [
        ("{}", "prev(  );\nconst x = { a: 1 };\nnext(  );"),
        (compact, "prev(  );\nconst x = {a: 1}\nnext(  );"),
    ] {
        fs::write(&config, options).unwrap();
        let (view, cx) = open(cx, source, Some(dir.join("statement.ts")));
        let start = source.find("const").unwrap();
        select(&view, cx, start, start + "const x={a:1};".len());
        cx.simulate_keystrokes("alt-cmd-l");
        let formatted = state(&view, cx);
        assert_eq!(formatted.text, expected);
        cx.simulate_keystrokes("alt-cmd-l");
        assert_eq!(state(&view, cx), formatted);
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(text(&view, cx), source);
        assert!(!state(&view, cx).undo);
    }
    fs::write(&config, "{}").unwrap();
    {
        let (view, cx) = open(cx, "send(a+b); const = ;", Some(dir.join("error.ts")));
        select(&view, cx, 5, 8);
        let before = state(&view, cx);
        cx.simulate_keystrokes("alt-cmd-l");
        assert_eq!(state(&view, cx), before);
        view.read_with(cx, |editor, _| assert!(editor.format_error.is_some()));
    }
    for save in [false, true] {
        let path = dir.join("whole.ts");
        let (view, cx) = open(cx, "send(a+b);", Some(path.clone()));
        view.update(cx, |editor, cx| {
            editor.replace(0..0, "x=1;\n", cx);
            editor.set_format_on_save(save);
        });
        if save {
            select(&view, cx, 10, 13);
            view.update(cx, |editor, _| editor.hold_next_format());
            cx.simulate_keystrokes("cmd-s");
            view.update(cx, |editor, cx| {
                editor.select_to(0, false, cx);
                let job = editor.formatting.as_ref().unwrap();
                assert!(!job.cancel.load(Ordering::Relaxed));
                editor.release_format(cx);
            });
            cx.run_until_parked();
        } else {
            cx.simulate_keystrokes("alt-cmd-l");
        }
        let expected = "x = 1;\nsend(a + b);\n";
        assert_eq!(text(&view, cx), expected);
        if save {
            assert_eq!(fs::read_to_string(path).unwrap(), expected);
            assert!(!state(&view, cx).dirty);
        }
    }
    for (file, prefix) in [("a.json", "["), ("a.jsonc", "[// keep\n")] {
        let source = format!("{prefix}{{\"x\":1}},  2]");
        let (view, cx) = open(cx, &source, Some(dir.join(file)));
        select(&view, cx, prefix.len(), prefix.len() + 7);
        cx.simulate_keystrokes("alt-cmd-l");
        assert_eq!(text(&view, cx), format!("{prefix}{{ \"x\": 1 }},  2]"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn reformat_selection_stale(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = directory("stale");
    let config = dir.join(".prettierrc");
    let source = "send(a+b, c);\nnext();";
    for error in [false, true] {
        for change in ["selection", "round trip", "split", "queued"] {
            fs::write(&config, if error { "{" } else { "{}" }).unwrap();
            let (view, cx) = open(cx, source, Some(dir.join("stale.ts")));
            let split = view.update(cx, Editor::split);
            select(&view, cx, 5, 8);
            view.update(cx, |editor, _| editor.hold_next_format());
            cx.simulate_keystrokes("alt-cmd-l");
            view.read_with(cx, |editor, _| {
                let result = editor.held_format.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(result.is_err(), error);
                if let Ok(result) = result {
                    assert_eq!(result.edits.len(), 1);
                }
            });
            let moved = matches!(change, "selection" | "round trip");
            if moved {
                view.update(cx, |editor, cx| {
                    editor.select_to(5, false, cx);
                    let job = editor.formatting.as_ref().unwrap();
                    assert!(job.cancel.load(Ordering::Relaxed));
                });
                if change == "round trip" {
                    view.update(cx, |editor, cx| editor.select_to(8, true, cx));
                    assert_eq!(state(&view, cx).selection, (5, 8));
                } else {
                    select(&view, cx, 8, 5);
                }
            } else {
                split.update(cx, |editor, cx| {
                    let offset = source.find("next").unwrap();
                    if change == "queued" {
                        editor.delay_next_row(offset);
                        editor.move_caret(Motion::Down, false, cx);
                    } else {
                        editor.select_to(offset, false, cx);
                    }
                    editor.type_text("x", cx);
                });
            }
            let before = state(&view, cx);
            if change == "queued" {
                assert_eq!(before.text, source);
                view.read_with(cx, |editor, _| {
                    assert!(!editor.input_order.borrow().is_empty());
                });
            }
            view.update(cx, Editor::release_format);
            assert_eq!(state(&view, cx), before);
            cx.run_until_parked();
            view.read_with(cx, |editor, _| assert!(editor.format_error.is_none()));
            let expected = if moved {
                source
            } else {
                "send(a+b, c);\nxnext();"
            };
            assert_eq!(text(&view, cx), expected);
            assert_eq!(state(&view, cx).selection, before.selection);
            fs::write(&config, "{}").unwrap();
            cx.simulate_keystrokes("alt-cmd-l");
            assert_eq!(text(&view, cx), expected.replace("a+b", "a + b"));
            cx.simulate_keystrokes("cmd-z");
            assert_eq!(text(&view, cx), expected);
            if !moved {
                cx.simulate_keystrokes("cmd-z");
            }
            assert_eq!(text(&view, cx), source);
            assert!(!state(&view, cx).undo);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[gpui_kit::test]
fn reformat_selection_limits(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let dir = directory("limits");
    {
        fs::write(dir.join(".prettierrc"), "{").unwrap();
        let source = format!("send(a+b);\n{}", " ".repeat(MAX_FORMAT_BYTES));
        let (view, cx) = open(cx, &source, Some(dir.join("large.js")));
        select(&view, cx, 5, 8);
        let before = state(&view, cx);
        cx.simulate_keystrokes("alt-cmd-l");
        assert_eq!(state(&view, cx), before);
        view.read_with(cx, |editor, _| {
            let error = editor.format_error.as_deref().unwrap();
            assert!(error.contains(&source.len().to_string()));
        });
    }
    {
        fs::write(dir.join(".prettierrc"), "{}").unwrap();
        // Changing both quotes keeps the entire literal in the tightened edit.
        let source = format!("send('{}');", "a".repeat(MAX_FORMAT_BYTES / 2));
        let (view, cx) = open(cx, &source, Some(dir.join("history.ts")));
        view.update(cx, |editor, cx| editor.replace(0..0, " ", cx));
        select(&view, cx, 6, source.len() - 1);
        let before = state(&view, cx);
        view.update(cx, |editor, _| editor.hold_next_format());
        cx.simulate_keystrokes("alt-cmd-l");
        view.read_with(cx, |editor, _| {
            let held = editor.held_format.as_ref().unwrap().as_ref().unwrap();
            let edit = &held.as_ref().unwrap().edits[0];
            assert!(edit.range.len() + edit.text.len() > MAX_FORMAT_BYTES);
            assert!(before.text.len() < MAX_FORMAT_BYTES);
        });
        view.update(cx, Editor::release_format);
        assert_eq!(state(&view, cx), before);
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(text(&view, cx), source);
        assert!(!state(&view, cx).undo);
    }
    let (view, cx) = open(cx, "send(a+b);", Some(dir.join("cancel.ts")));
    select(&view, cx, 5, 8);
    view.update(cx, |editor, cx| {
        assert!(editor.format_buffer(None, cx));
        let cancel = editor.formatting.as_ref().unwrap().cancel.clone();
        editor.replace(0..0, " ", cx);
        assert!(cancel.load(Ordering::Relaxed));
    });
    cx.run_until_parked();
    assert_eq!(text(&view, cx), " send(a+b);");
    fs::remove_dir_all(dir).unwrap();
}
