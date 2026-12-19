use super::*;

#[gpui_kit::test]
fn markdown_dispatch(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for (path, expected) in [
        ("README.MD", Some(Language::Markdown)),
        ("guide.MarkDown", Some(Language::Markdown)),
        ("main.Ts", Some(Language::TypeScript)),
        ("view.JSX", Some(Language::JavaScript)),
        ("app.json", Some(Language::Json)),
        ("theme.css", Some(Language::Css)),
        ("data.unknown", None),
    ] {
        let actual = Highlighter::for_path(Path::new(path)).map(|h| h.language());
        assert_eq!(actual, expected, "{path}");
    }
    let (editor, cx) = open(cx, "# Title", Some("guide.MarkDown".into()));
    run_highlights(&editor, cx);
    assert_eq!(kind_in(&editor, cx, 0, "Title"), Some(TokenKind::Type));
    cx.simulate_keystrokes("cmd-/");
    assert_eq!(state(&editor, cx).0, "<!-- # Title -->");
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(state(&editor, cx).0, "# Title");
    run_highlights(&editor, cx);
    assert_eq!(kind_in(&editor, cx, 0, "Title"), Some(TokenKind::Type));
}

fn assert_runs(
    editor: &Entity<Editor>,
    cx: &mut VisualTestContext,
    row: usize,
    expected: &[(Range<usize>, TokenKind, u32, u32)],
) {
    cx.update(|window, cx| {
        let editor = editor.read(cx);
        let styled = editor.styled_line(row, 200);
        for appearance in [WindowAppearance::Light, WindowAppearance::Dark] {
            let frame = editor.frame(editor.bounds.origin, appearance, true, window);
            let (_, line, _) = frame.lines.iter().find(|(n, _, _)| *n == row).unwrap();
            let mut start = 0;
            let mut colors = Vec::new();
            for &(len, color) in &line.colors {
                colors.push((start..start + len, color));
                start += len;
            }
            for (bytes, kind, light, dark) in expected {
                let hex = match appearance {
                    WindowAppearance::Light => *light,
                    _ => *dark,
                };
                assert_eq!(styled.kind_at(bytes.start), Some(*kind));
                assert!(colors.contains(&(bytes.clone(), rgb(hex).into())));
            }
        }
    });
}

const TITLE: &str = "# Hi [x](url) `z`";

fn check_block(editor: &Entity<Editor>, cx: &mut VisualTestContext, row: usize) {
    use TokenKind::*;

    assert_runs(
        editor,
        cx,
        row,
        &[
            (0..1, PunctuationSpecial, 0x0b7285, 0x56b6c2),
            (2..5, Type, 0x9a5b00, 0xe5c07b),
            (6..7, Property, 0x0550ae, 0x82aaff),
            (9..12, StringSpecial, 0x0b7285, 0x4ec9b0),
            (15..16, String, 0x1a7f37, 0x98c379),
        ],
    );
    assert_runs(
        editor,
        cx,
        row + 2,
        &[
            (0..3, Punctuation, 0x57606a, 0x9aa3b2),
            (3..5, String, 0x1a7f37, 0x98c379),
        ],
    );
    assert_runs(editor, cx, row + 3, &[(0..3, String, 0x1a7f37, 0x98c379)]);
}

#[gpui_kit::test]
async fn syntax_editor_paint(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let text = format!("{TITLE}\n\n```ts\n*x*\n```\n\n").repeat(120);
    let (editor, cx) = open(cx, &text, Some("README.Md".into()));
    run_highlights(&editor, cx);
    check_block(&editor, cx, 0);

    // Complete the worker before editing again so cancellation cannot hide a stale delivery.
    let pending = editor.update(cx, |editor, cx| {
        editor.replace(0..TITLE.len(), "**old**", cx);
        let rope = editor.buffer().rope().clone();
        let job = editor.highlighter.as_mut().unwrap().request(&rope, 0..1);
        let job = job.unwrap();
        cx.background_executor().spawn(async move { job.run() })
    });
    let output = pending.await;
    let before = dropped_results(&editor, cx);
    editor.update(cx, |editor, cx| {
        editor.replace(0..7, "`new`", cx);
        let spans = editor.highlighter.as_ref().unwrap().spans().to_vec();
        editor.finish_highlight(output, cx);
        let highlighter = editor.highlighter.as_ref().unwrap();
        assert_eq!(highlighter.dropped(), before + 1);
        assert_eq!(highlighter.cancelled(), 0);
        assert_eq!(highlighter.spans(), spans);
    });
    let edited = [(1..4, TokenKind::String, 0x1a7f37, 0x98c379)];
    run_highlights(&editor, cx);
    assert_runs(&editor, cx, 0, &edited);
    cx.simulate_keystrokes("cmd-z");
    run_highlights(&editor, cx);
    let old = [(2..5, TokenKind::Keyword, 0x8250df, 0xc678dd)];
    assert_runs(&editor, cx, 0, &old);
    cx.simulate_keystrokes("shift-cmd-z");
    run_highlights(&editor, cx);
    assert_runs(&editor, cx, 0, &edited);
    assert_eq!(kind_in(&editor, cx, 420, "Hi"), None);
    editor.update(cx, |editor, cx| {
        editor.scroll_by(420. * f64::from(editor.metrics.line_height), cx);
    });
    run_highlights(&editor, cx);
    check_block(&editor, cx, 420);
}
