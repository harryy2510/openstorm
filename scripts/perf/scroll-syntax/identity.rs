// Included in the same native module in the Mac build and controlled-clock tests.
pub fn attributed(text: &str, start: isize, end: isize, face: &str, size: u64) {
    mark(15, (text, start, end, face, size));
}
pub fn tabs(interval: u64) { mark(16, ("tabs", interval, 0usize)); }
pub fn resolved(face: &str, size: u64, glyphs: isize) { mark(13, (face, size, glyphs)); }
pub fn emitted(id: u16, x: u32, y: u32, utf16: usize, utf8: usize, emoji: bool) {
    mark(14, (id, x, y, utf16, utf8, emoji));
}

#[test]
fn syntax_scroll_identity() {
    // Change exactly one field, preserving text and the number of records.
    let fingerprint = |i: usize| {
        begin(|| 0);
        {
            let _row = row(true, 0, 0);
            let n = |j: usize| u64::from(i == j);
            attributed("e\u{301}\t😀", n(1) as isize, 5 + n(2) as isize,
                       if i == 3 { "B" } else { "A" }, 14 + n(4));
            tabs(32 + n(5));
            resolved(if i == 6 { "fallback" } else { "A" }, 14 + n(7), 3);
            emitted(7 + n(8) as u16, n(9) as u32, n(10) as u32,
                    3 + n(11) as usize, 4 + n(12) as usize, i != 13);
        }
        finish();
        details()[0]
    };
    let base = fingerprint(0);
    for (i, index) in [15,15,15,15,16,13,13,14,14,14,14,14,14].into_iter().enumerate() {
        assert_ne!(base[index], fingerprint(i + 1)[index], "field {i}");
    }
}
