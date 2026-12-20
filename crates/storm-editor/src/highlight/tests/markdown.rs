use super::*;

#[test]
fn syntax_window_limits() {
    const CAP: usize = 256 * 1024;
    const ROW: usize = 5 * 1024 * 1024;
    let new = || Highlighter::for_path(Path::new("README.MD")).unwrap();
    let wide = format!("# {}\r\n", "a".repeat(CAP / 2 - 4));
    let mut folded = Rope::from_str(&format!("{wide}hidden\r\n{wide}"));
    let visible = [0..1, 2..3];
    let mut highlighter = new();
    let job = highlighter.request_regions(&folded, &visible).unwrap();
    assert_eq!(job.window.ranges(), &[0..CAP / 2, CAP / 2 + 8..CAP + 8]);
    assert!(highlighter.finish(job.run()));
    for line in [0, 2] {
        let styled = line_at(&highlighter, &folded, line);
        assert_eq!(styled.kind_at(2), Some(TokenKind::Type));
    }
    folded.insert(0, "x");
    assert!(new().request_regions(&folded, &visible).is_none());

    let body = "x".repeat(ROW - 2);
    let mut rope = Rope::from_str(&format!("# hi\r\n{body}\r\n# end"));
    let mut highlighter = new();
    assert!(highlighter.request(&rope, 1..2).is_none());
    assert!(settle(&mut highlighter, &rope, 0..1));
    assert!(highlighter.spans().contains(&span(2..4, TokenKind::Type)));
    let edit = text_edit(&rope, 2..4, "`new`");
    highlighter.record_edit(edit);
    rope.remove(2..4);
    rope.insert(2, "`new`");
    assert!(highlighter.request(&rope, 1..2).is_none());
    assert!(!highlighter.is_running());
    let job = highlighter.request(&rope, 0..1).unwrap();
    assert!(!job.full);
    assert!(job.tree.as_ref().is_some_and(SyntaxTree::has_tree));
    assert_eq!(job.edits, [edit]);
    assert!(highlighter.finish(job.run()));
    assert!(highlighter.spans().contains(&span(3..6, TokenKind::String)));

    let tail = " ".repeat(8 * 1024 * 1024 + 1 - rope.len_bytes());
    let end = rope.len_chars();
    highlighter.record_edit(text_edit(&rope, end..end, &tail));
    rope.insert(end, &tail);
    assert!(highlighter.request(&rope, 0..1).is_none());
    assert!(highlighter.tree.is_none());
    assert!(highlighter.spans().is_empty());
    assert_eq!(line_at(&highlighter, &rope, 0).kind_at(3), None);
    highlighter.record_edit(text_edit(&rope, end..rope.len_chars(), ""));
    rope.remove(end..);
    let job = highlighter.request(&rope, 0..1).unwrap();
    assert!(job.full && job.tree.is_none() && job.edits.is_empty());
    assert!(highlighter.finish(job.run()));
    assert!(highlighter.spans().contains(&span(3..6, TokenKind::String)));
}
