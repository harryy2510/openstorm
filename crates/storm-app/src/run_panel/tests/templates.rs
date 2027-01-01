use super::*;

#[gpui_kit::test]
async fn vitest_template_gutter(cx: &mut TestAppContext) {
    let source = concat!(
        "test('same', () => {});\r\n",
        "describe(`first\r\n",
        "second`, () => {\r\n",
        "  test(`s\\u0061me`, () => {});\r\n",
        "});\r\n",
        "it('quoted', fn); it(`template`, fn);\r\n",
    );
    check_gutter(
        cx,
        "vitest-template",
        source,
        [("describe", 1, "first\nsecond"), ("test(`", 3, "same")],
        &["it('quoted"],
    )
    .await;
}

#[gpui_kit::test]
async fn vitest_modifier_gutter(cx: &mut TestAppContext) {
    let source = concat!(
        "test('same', () => {});\r\n",
        "test.fails('expected', fn);\r\n",
        "describe.shuffle(`shuffled`, fn);\r\n",
        "test('a', fn); test.fails('b', fn);\r\n",
        "suite.shuffle('c', fn); suite('d', fn);\r\n",
    );
    check_gutter(
        cx,
        "vitest-modifiers",
        source,
        [("test.fails", 1, "expected"), ("describe", 2, "shuffled")],
        &["test('a'", "suite.shuffle"],
    )
    .await;
}

async fn check_gutter(
    cx: &mut TestAppContext,
    project_name: &str,
    source: &str,
    runs: [(&str, usize, &str); 2],
    ambiguous: &[&str],
) {
    cx.executor().allow_parking();
    let project = crate::tests::temp_project(project_name);
    let root = project.canonicalize().unwrap();
    let path = root.join("selected.test.ts");
    fs::write(&path, source).unwrap();
    fs::write(root.join("other.test.ts"), "test('same', fn);\r\n").unwrap();
    let runner = root.join("node_modules/vitest");
    fs::create_dir_all(&runner).unwrap();
    fs::write(runner.join("package.json"), r#"{"version":"4.2.0"}"#).unwrap();
    fs::write(runner.join("vitest.mjs"), "").unwrap();
    let tools = root.join("tools");
    fs::create_dir(&tools).unwrap();
    let node = tools.join("node");
    fs::write(&node, "#!/bin/sh\nprintf '%s\\n' \"$2\" \"$3\" >> calls\n").unwrap();
    fs::set_permissions(node, fs::Permissions::from_mode(0o700)).unwrap();

    cx.update(crate::init);
    let open = cx.update(|cx| crate::open(Some(root.clone()), cx));
    cx.run_until_parked();
    let window = open.await.unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    window
        .update(&mut cx, |view, _, cx| view.open_file(path.clone(), cx))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let (editor, panel) = loop {
        cx.run_until_parked();
        if let Some(ready) = window
            .update(&mut cx, |view, window, cx| {
                let editor = view.editor()?.clone();
                editor.update(cx, |editor, cx| editor.select_to(0, false, cx));
                editor.read(cx).test_at_caret()?;
                let panel = view.run_panel(window, cx)?;
                panel.update(cx, |panel, _| panel.tools = isolated(&tools));
                Some((editor, panel))
            })
            .unwrap()
        {
            break ready;
        }
        assert!(Instant::now() < deadline, "Quoted marker did not load");
        thread::sleep(Duration::from_millis(10));
    };
    let marker = |cx: &mut VisualTestContext, needle: &str| {
        editor.update(cx, |editor, cx| {
            editor.select_to(source.find(needle).unwrap(), false, cx);
            editor.test_at_caret()
        })
    };
    // The quoted decoy proves indexing completed even on the original extractor.
    assert_eq!(marker(&mut cx, "test('same"), Some((0, "same".into())));
    let calls = root.join("calls");
    let mut expected = String::new();
    for (needle, row, name) in runs {
        assert_eq!(marker(&mut cx, needle), Some((row, name.into())));
        cx.dispatch_action(RunCurrentTest);
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            cx.run_until_parked();
            if panel.read_with(&cx, |panel, _| {
                panel
                    .output
                    .as_ref()
                    .is_some_and(|output| matches!(output.status, RunStatus::Exited(Some(0))))
            }) {
                break;
            }
            assert!(Instant::now() < deadline, "Vitest did not exit");
            thread::sleep(Duration::from_millis(10));
        }
        expected.push_str(&format!("run\n{}:{}\n", path.display(), row + 1));
        assert_eq!(fs::read_to_string(&calls).unwrap(), expected);
        panel.read_with(&cx, |panel, _| {
            assert_eq!(panel.configuration.as_ref().unwrap().name, name);
        });
    }

    for needle in ambiguous {
        assert_eq!(marker(&mut cx, needle), None);
        cx.dispatch_action(RunCurrentTest);
        panel.read_with(&cx, |panel, _| assert_eq!(panel.launches, 2));
    }
    let (needle, row, name) = runs[1];
    assert_eq!(marker(&mut cx, needle), Some((row, name.into())));
    editor.update(&mut cx, |editor, cx| {
        let snapshot = editor.buffer().rope().clone();
        assert!(editor.apply_replacements(&snapshot, vec![(0..0, " ".into())], cx));
    });
    assert_eq!(marker(&mut cx, needle), None);
    cx.dispatch_action(RunCurrentTest);
    panel.read_with(&cx, |panel, _| assert_eq!(panel.launches, 2));
    assert_eq!(fs::read_to_string(calls).unwrap(), expected);
    fs::remove_dir_all(root).unwrap();
}
