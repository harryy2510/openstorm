use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "storm-buffer-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(buffer: &Buffer) -> String {
    buffer.rope().to_string()
}

fn written(buffer: &Buffer) -> Vec<u8> {
    let mut bytes = Vec::new();
    buffer.write_to(&mut bytes).unwrap();
    bytes
}

const SAMPLES: &[&[u8]] = &[
    b"",
    b"a",
    b"one\ntwo\n",
    b"one\r\ntwo\r\n",
    b"one\rtwo",
    b"mixed\r\nends\nhere\r",
    b"no trailing newline",
    "\u{feff}bom\r\nfile\r\n".as_bytes(),
    "caf\u{e9} \u{1f600}\nline".as_bytes(),
];

#[test]
fn load_and_save_keep_bytes() {
    let dir = TempDir::new();
    for (index, sample) in SAMPLES.iter().enumerate() {
        let path = dir.file(&format!("{index}.ts"), sample);
        let mut buffer = Buffer::load(&path).unwrap();
        assert!(!buffer.is_modified());
        buffer.save(&path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), *sample, "sample {index}");
    }
}

#[test]
fn bom_is_kept_out_of_the_text() {
    let buffer = Buffer::from_bytes("\u{feff}hi".as_bytes()).unwrap();
    assert!(buffer.has_bom());
    assert_eq!(text(&buffer), "hi");
    assert_eq!(written(&buffer), "\u{feff}hi".as_bytes());
}

#[test]
fn reader_matches_bytes() {
    struct OneByte<'a>(&'a [u8]);
    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }
    for sample in SAMPLES {
        let from_bytes = Buffer::from_bytes(sample).unwrap();
        let from_reader = Buffer::from_reader(OneByte(sample)).unwrap();
        assert_eq!(text(&from_reader), text(&from_bytes));
        assert_eq!(from_reader.has_bom(), from_bytes.has_bom());
        assert_eq!(written(&from_reader), *sample);
    }
}

#[test]
fn invalid_utf8_is_rejected() {
    let bytes = b"ok\xff\xfe";
    let error = Buffer::from_bytes(bytes).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let error = Buffer::from_reader(&bytes[..]).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn large_files_stream() {
    let dir = TempDir::new();
    let line = "const value = \"\u{e9}\";\r\n";
    let count = (STREAMING_THRESHOLD as usize / line.len()) + 10;
    let content = line.repeat(count);
    let path = dir.file("large.ts", content.as_bytes());
    let buffer = Buffer::load(&path).unwrap();
    assert_eq!(buffer.line_count(), count + 1);
    assert_eq!(buffer.line_ending(), LineEnding::CrLf);
    assert_eq!(buffer.line_len(count - 1), line.chars().count() - 2);
    assert_eq!(written(&buffer), content.as_bytes());
}

#[test]
fn save_through_temp_file_and_symlink() {
    let dir = TempDir::new();
    let real = dir.file("real.ts", b"old");
    let mut buffer = Buffer::load(&real).unwrap();
    buffer.edit(0..3, "new");
    #[cfg(unix)]
    {
        let link = dir.0.join("link.ts");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        buffer.save(&link).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    #[cfg(not(unix))]
    buffer.save(&real).unwrap();
    assert_eq!(fs::read(&real).unwrap(), b"new");
    assert!(!temp_path(&real).exists());
    assert!(!buffer.is_modified());
}

#[test]
fn detects_line_endings() {
    let cases = [
        ("", LineEnding::Lf),
        ("a\nb\r\n", LineEnding::Lf),
        ("a\r\nb\n", LineEnding::CrLf),
        ("a\rb", LineEnding::Cr),
        ("a\r", LineEnding::Cr),
    ];
    for (input, expected) in cases {
        assert_eq!(Buffer::new(input).line_ending(), expected, "{input:?}");
    }
    assert_eq!(LineEnding::CrLf.as_str(), "\r\n");
}

#[test]
fn insert_delete_and_replace() {
    let mut buffer = Buffer::new("hello world");
    assert_eq!(buffer.insert(5, ","), 5..6);
    assert_eq!(text(&buffer), "hello, world");
    assert_eq!(buffer.delete(0..7), 0..0);
    assert_eq!(text(&buffer), "world");
    assert_eq!(buffer.edit(0..5, "\u{1f600}\u{e9}"), 0..2);
    assert_eq!(text(&buffer), "\u{1f600}\u{e9}");
    assert_eq!(buffer.len_chars(), 2);
}

#[test]
#[should_panic(expected = "out of bounds")]
fn edit_past_the_end_panics() {
    Buffer::new("abc").delete(2..4);
}

#[test]
fn empty_edit_records_nothing() {
    let mut buffer = Buffer::new("abc");
    buffer.insert(1, "");
    assert!(!buffer.can_undo());
    assert!(!buffer.is_modified());
}

#[test]
fn undo_and_redo_single_edits() {
    let mut buffer = Buffer::new("ab");
    buffer.insert(2, "c");
    buffer.delete(0..1);
    assert_eq!(text(&buffer), "bc");

    assert_eq!(buffer.undo(), Some(0..1));
    assert_eq!(text(&buffer), "abc");
    assert_eq!(buffer.undo(), Some(2..2));
    assert_eq!(text(&buffer), "ab");
    assert_eq!(buffer.undo(), None);

    assert_eq!(buffer.redo(), Some(2..3));
    assert_eq!(buffer.redo(), Some(0..0));
    assert_eq!(text(&buffer), "bc");
    assert_eq!(buffer.redo(), None);
}

#[test]
fn groups_undo_together_and_nest() {
    let mut buffer = Buffer::new("x");
    buffer.start_group();
    buffer.insert(0, "a");
    buffer.start_group();
    buffer.insert(2, "b");
    buffer.end_group();
    buffer.insert(3, "c");
    buffer.end_group();
    buffer.insert(0, "z");
    assert_eq!(text(&buffer), "zaxbc");

    buffer.undo();
    assert_eq!(text(&buffer), "axbc");
    assert_eq!(buffer.undo(), Some(0..0));
    assert_eq!(text(&buffer), "x");
    buffer.redo();
    assert_eq!(text(&buffer), "axbc");
}

#[test]
fn consecutive_groups_stay_apart() {
    let mut buffer = Buffer::new("");
    for word in ["one", "two"] {
        buffer.start_group();
        let end = buffer.len_chars();
        buffer.insert(end, word);
        buffer.end_group();
    }
    buffer.undo();
    assert_eq!(text(&buffer), "one");
}

#[test]
fn new_edit_clears_redo() {
    let mut buffer = Buffer::new("");
    buffer.insert(0, "a");
    buffer.undo();
    assert!(buffer.can_redo());
    buffer.insert(0, "b");
    assert!(!buffer.can_redo());
    assert_eq!(buffer.redo(), None);
}

#[test]
fn modified_follows_history() {
    let mut buffer = Buffer::new("");
    buffer.insert(0, "a");
    assert!(buffer.is_modified());
    buffer.mark_saved();
    assert!(!buffer.is_modified());
    buffer.undo();
    assert!(buffer.is_modified());
    buffer.redo();
    assert!(!buffer.is_modified());

    buffer.start_group();
    buffer.insert(1, "b");
    buffer.mark_saved();
    buffer.insert(2, "c");
    buffer.end_group();
    assert!(buffer.is_modified());
}

#[test]
fn points_and_offsets() {
    let buffer = Buffer::new("ab\r\nc\u{e9}\rlast\n");
    assert_eq!(buffer.line_count(), 4);
    assert_eq!(
        (0..4).map(|line| buffer.line_len(line)).collect::<Vec<_>>(),
        [2, 2, 4, 0]
    );
    assert_eq!(buffer.offset_to_point(0), Point::new(0, 0));
    assert_eq!(buffer.offset_to_point(2), Point::new(0, 2));
    assert_eq!(buffer.offset_to_point(4), Point::new(1, 0));
    assert_eq!(buffer.offset_to_point(6), Point::new(1, 2));
    assert_eq!(buffer.offset_to_point(7), Point::new(2, 0));
    assert_eq!(buffer.offset_to_point(12), Point::new(3, 0));

    assert_eq!(buffer.point_to_offset(Point::new(1, 1)), 5);
    assert_eq!(buffer.point_to_offset(Point::new(0, 99)), 2);
    assert_eq!(buffer.point_to_offset(Point::new(9, 0)), 12);
}
