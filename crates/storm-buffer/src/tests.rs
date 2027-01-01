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
        buffer.snapshot().save(&path).unwrap();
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
    let snapshot = buffer.snapshot();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.0.join("link.ts");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        snapshot.save(&link).unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    #[cfg(not(unix))]
    snapshot.save(&real).unwrap();
    buffer.mark_saved(snapshot.version());
    assert_eq!(fs::read(&real).unwrap(), b"new");
    assert_eq!(
        fs::read_dir(&dir.0).unwrap().count(),
        if cfg!(unix) { 2 } else { 1 }
    );
    assert!(!buffer.is_modified());
}

#[cfg(unix)]
fn assert_link(link: &Path, expected: &Path) {
    let entry = fs::symlink_metadata(link).unwrap();
    assert!(entry.file_type().is_symlink());
    let actual = fs::read_link(link).unwrap();
    assert_eq!(actual.as_os_str(), expected.as_os_str());
}

#[cfg(unix)]
#[test]
fn save_missing_link_target() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    for kind in ["relative", "absolute", "chain"] {
        let dir = TempDir::new();
        let target = dir.file("target", "\u{feff}old\r\n".as_bytes());
        let link = dir.0.join("link");
        let middle = dir.0.join("middle");
        let destination = match kind {
            "absolute" => target.as_path(),
            "chain" => {
                symlink("target", &middle).unwrap();
                Path::new("middle")
            }
            _ => Path::new("./target"),
        };
        symlink(destination, &link).unwrap();
        let check_links = || {
            assert_link(&link, destination);
            if kind == "chain" {
                assert_link(&middle, Path::new("target"));
            }
        };
        let mut buffer = Buffer::load(&link).unwrap();
        buffer.edit(0..3, "café");
        let snapshot = buffer.snapshot();
        fs::remove_file(&target).unwrap();

        let error = snapshot.save(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{kind}");
        check_links();
        let missing = fs::symlink_metadata(&target).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        assert!(buffer.is_modified());
        assert_eq!(text(&buffer), "café\r\n");
        let links = if kind == "chain" { 2 } else { 1 };
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), links);

        fs::write(&target, b"restored").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        snapshot.save(&link).unwrap();
        check_links();
        assert_eq!(fs::read(&target).unwrap(), "\u{feff}café\r\n".as_bytes());
        let mode = fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), links + 1);
    }
}

#[cfg(unix)]
#[test]
fn save_new_entry() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = TempDir::new();
    let bytes = "\u{feff}café\r\n".as_bytes();
    let snapshot = Buffer::from_bytes(bytes).unwrap().snapshot();
    let save_new = |path: PathBuf| {
        snapshot.save(&path).unwrap();
        assert!(fs::symlink_metadata(&path).unwrap().is_file());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    };
    save_new(dir.0.join("new"));
    #[cfg(target_os = "linux")]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        save_new(dir.0.join(OsStr::from_bytes(b"new-\xff")));
    }

    let parent = dir.0.join("missing");
    let error = snapshot.save(&parent.join("new")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(!parent.try_exists().unwrap());

    let cycle = dir.0.join("cycle");
    symlink("cycle", &cycle).unwrap();
    assert!(snapshot.save(&cycle).is_err());
    assert_link(&cycle, Path::new("cycle"));

    let target = dir.file("target", b"original");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).unwrap();
    let link = dir.0.join("link");
    symlink("target", &link).unwrap();
    let error = snapshot.save(&link).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_link(&link, Path::new("target"));
    assert_eq!(fs::read(&target).unwrap(), b"original");
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o444);
}

#[test]
fn snapshot_save_leaves_later_edits_modified_until_undone() {
    let dir = TempDir::new();
    let path = dir.file("file.ts", b"abc");
    let mut buffer = Buffer::load(&path).unwrap();
    buffer.start_group();
    buffer.insert(3, "d");
    let snapshot = buffer.snapshot();
    buffer.insert(4, "e");
    buffer.end_group();

    snapshot.save(&path).unwrap();
    buffer.mark_saved(snapshot.version());
    assert_eq!(fs::read(&path).unwrap(), b"abcd");
    assert_eq!(text(&buffer), "abcde");
    assert!(buffer.is_modified());
    assert_eq!(buffer.undo(), Some(4..4));
    assert_eq!(text(&buffer), "abcd");
    assert!(!buffer.is_modified());
}

#[test]
fn snapshot_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<Snapshot>();
}

#[cfg(unix)]
#[test]
fn save_does_not_follow_a_planted_old_temp_symlink() {
    let dir = TempDir::new();
    let path = dir.file("file.ts", b"old");
    let other = dir.file("other.ts", b"untouched");
    let planted = dir.0.join(".file.ts.openstorm-save");
    std::os::unix::fs::symlink(&other, &planted).unwrap();

    Buffer::new("new").snapshot().save(&path).unwrap();

    assert_eq!(fs::read(&other).unwrap(), b"untouched");
    assert_eq!(fs::read_link(&planted).unwrap(), other);
    assert!(fs::symlink_metadata(&path).unwrap().is_file());
    assert_eq!(fs::read(&path).unwrap(), b"new");
}

#[test]
fn concurrent_saves_leave_one_complete_snapshot() {
    use std::sync::Barrier;
    use std::thread;

    let dir = TempDir::new();
    let path = dir.file("file.ts", b"old");
    let first = "a\r\n".repeat(128 * 1024);
    let second = "b\u{1f600}".repeat(128 * 1024);
    let snapshots = [
        Buffer::new(&first).snapshot(),
        Buffer::new(&second).snapshot(),
    ];
    let ready = Barrier::new(2);
    thread::scope(|scope| {
        for snapshot in snapshots {
            let (ready, path) = (&ready, &path);
            scope.spawn(move || {
                ready.wait();
                snapshot.save(path).unwrap();
            });
        }
    });
    let saved = fs::read_to_string(&path).unwrap();
    assert!(saved == first || saved == second);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn save_refuses_read_only_target_before_creating_a_temp_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let path = dir.file("read-only.ts", b"untouched");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();

    let error = Buffer::new("new").snapshot().save(&path).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read(&path).unwrap(), b"untouched");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[test]
fn failed_rename_removes_only_the_created_temp_file() {
    let dir = TempDir::new();
    let path = dir.0.join("existing-directory");
    fs::create_dir(&path).unwrap();

    assert!(Buffer::new("new").snapshot().save(&path).is_err());
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn save_accepts_a_non_utf8_path() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new();
    let path = dir.0.join(OsStr::from_bytes(b"file-\xff.ts"));
    Buffer::new("bytes").snapshot().save(&path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"bytes");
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
    let saved = buffer.snapshot().version();
    buffer.mark_saved(saved);
    assert!(!buffer.is_modified());
    buffer.undo();
    assert!(buffer.is_modified());
    buffer.redo();
    assert!(!buffer.is_modified());

    buffer.start_group();
    buffer.insert(1, "b");
    let saved = buffer.snapshot().version();
    buffer.mark_saved(saved);
    buffer.insert(2, "c");
    buffer.end_group();
    assert!(buffer.is_modified());
}

#[test]
fn undo_keeps_only_the_latest_hundred_groups_and_stays_modified() {
    let mut buffer = Buffer::new("");
    for _ in 0..110 {
        buffer.insert(buffer.len_chars(), "a");
    }
    for expected_len in (10..110).rev() {
        assert!(buffer.undo().is_some());
        assert_eq!(buffer.len_chars(), expected_len);
    }
    assert_eq!(buffer.undo(), None);
    assert!(buffer.is_modified());
}

#[test]
fn undo_byte_cap_evicts_oldest_groups() {
    let mut buffer = Buffer::new("");
    let text = "x".repeat(UNDO_BYTE_LIMIT / 2 + 1);
    buffer.insert(0, &text);
    buffer.insert(0, &text);

    assert!(buffer.undo().is_some());
    assert_eq!(buffer.len_chars(), text.len());
    assert_eq!(buffer.undo(), None);
    assert!(buffer.is_modified());
}

#[test]
fn oversized_edit_discards_older_history_and_the_rest_of_its_group() {
    let mut buffer = Buffer::new(&"x".repeat(UNDO_BYTE_LIMIT + 1));
    buffer.insert(0, "a");
    buffer.start_group();
    buffer.delete(1..buffer.len_chars());
    buffer.insert(1, "b");
    buffer.end_group();

    assert_eq!(text(&buffer), "ab");
    assert_eq!(buffer.undo(), None);
    assert!(buffer.is_modified());
    buffer.insert(2, "c");
    assert!(buffer.undo().is_some());
    assert_eq!(text(&buffer), "ab");
    assert!(buffer.is_modified());
}

#[test]
fn saved_version_survives_eviction_and_is_distinct_from_a_new_branch() {
    let mut buffer = Buffer::new("");
    buffer.insert(0, "a");
    let saved = buffer.snapshot().version();
    buffer.mark_saved(saved);
    for _ in 0..100 {
        buffer.insert(1, "b");
    }
    while buffer.undo().is_some() {}
    assert_eq!(text(&buffer), "a");
    assert!(!buffer.is_modified());

    buffer.insert(1, "x");
    let saved_branch = buffer.snapshot().version();
    buffer.undo();
    buffer.insert(1, "y");
    buffer.mark_saved(saved_branch);
    assert!(buffer.is_modified());
}

#[test]
fn undo_restores_a_multi_chunk_deletion_at_crlf_boundaries() {
    let original = format!("start\r{}\nend", "\n\u{1f600}\r".repeat(4096));
    let mut buffer = Buffer::new(&original);
    buffer.edit(6..buffer.len_chars() - 4, "\n");
    assert_eq!(text(&buffer), "start\r\n\nend");
    buffer.undo();
    assert_eq!(text(&buffer), original);
    assert_eq!(buffer.line_count(), original.matches("\r\n").count() + 1);
    buffer.redo();
    assert_eq!(text(&buffer), "start\r\n\nend");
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

struct ScriptedReader<'a> {
    bytes: &'a [u8],
    consumed: usize,
    calls: usize,
    errors: VecDeque<(usize, io::Error)>,
}

impl<'a> ScriptedReader<'a> {
    fn new(bytes: &'a [u8], offsets: &[usize]) -> Self {
        let mut errors = VecDeque::new();
        for &offset in offsets {
            for _ in 0..2 {
                errors.push_back((offset, io::ErrorKind::Interrupted.into()));
            }
        }
        Self {
            bytes,
            consumed: 0,
            calls: 0,
            errors,
        }
    }
}

impl Read for ScriptedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        let mut end = self.bytes.len();
        if let Some(&(offset, _)) = self.errors.front() {
            if offset == self.consumed {
                return Err(self.errors.pop_front().unwrap().1);
            }
            end = offset;
        }
        let count = (&self.bytes[self.consumed..end]).read(buf)?;
        self.consumed += count;
        Ok(count)
    }
}

#[test]
fn stream_interrupted_body() {
    fn check(input: &str, offsets: &[usize]) {
        let bytes = input.as_bytes();
        let mut reader = ScriptedReader::new(bytes, offsets);
        let actual = Buffer::from_reader(&mut reader).unwrap();
        assert!(reader.errors.is_empty());
        assert_eq!(reader.consumed, bytes.len());

        let expected = Buffer::from_bytes(bytes).unwrap();
        assert_eq!(actual.rope(), expected.rope());
        assert_eq!(actual.has_bom(), expected.has_bom());
        assert_eq!(actual.line_count(), expected.line_count());
        assert_eq!(actual.line_ending(), expected.line_ending());
        assert_eq!(written(&actual), bytes);
    }

    check("", &[0]);
    check("a", &[0, 1]);
    check("é", &[1, 2]);
    check(BOM, &[1, 2, 3]);

    let row = "x".repeat(5 * 1024 * 1024);
    for prefix in ["abc", BOM, "\u{feff}\u{feff}", "a", "ab"] {
        let emoji = prefix.len();
        let lf = emoji + '😀'.len_utf8() + 1;
        let input = format!("{prefix}😀\r\n{row}\n{row}\rend");
        assert!(input.len() as u64 > STREAMING_THRESHOLD);
        let mut offsets = vec![1, 2, 3, emoji + 1, emoji + 2, emoji + 3, lf, input.len()];
        offsets.sort_unstable();
        offsets.dedup();
        check(&input, &offsets);
    }
}

#[test]
fn stream_interrupted_error() {
    let mut reader = ScriptedReader::new(b"abcdeunread", &[3, 5]);
    let failure = io::Error::new(io::ErrorKind::PermissionDenied, "body failed");
    reader.errors.push_back((5, failure));
    let error = Buffer::from_reader(&mut reader).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(error.to_string(), "body failed");
    assert!(reader.errors.is_empty());
    // Two successful reads, four interruptions, then the permanent error.
    assert_eq!(reader.calls, 7);
    assert_eq!(&reader.bytes[reader.consumed..], b"unread");

    let truncated = b"abc\xf0\x9f\x98";
    let mut reader = ScriptedReader::new(truncated, &[3, 4, truncated.len()]);
    let error = Buffer::from_reader(&mut reader).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(reader.errors.is_empty());
    assert_eq!(reader.consumed, truncated.len());
}
