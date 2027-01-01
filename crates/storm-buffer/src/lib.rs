//! Text buffer on a rope.
//!
//! Loads and saves UTF-8 files byte for byte: line endings and a leading BOM
//! are kept as they were on disk. Edits are grouped for undo and redo.
//! Offsets and columns count chars (Unicode scalar values).

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub use ropey::{Rope, RopeSlice};

/// Files larger than this are read in chunks instead of all at once.
pub const STREAMING_THRESHOLD: u64 = 10 * 1024 * 1024;

const BOM: &str = "\u{feff}";
const UNDO_GROUP_LIMIT: usize = 100;
const UNDO_BYTE_LIMIT: usize = 8 * 1024 * 1024;

/// The line break a buffer uses for new lines: the first one in the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    #[default]
    Lf,
    CrLf,
    Cr,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
            LineEnding::Cr => "\r",
        }
    }

    /// The first line break in `rope`, or `Lf` when it has none.
    pub fn detect(rope: &Rope) -> Self {
        let mut pending_cr = false;
        for chunk in rope.chunks() {
            if pending_cr {
                return if chunk.starts_with('\n') {
                    LineEnding::CrLf
                } else {
                    LineEnding::Cr
                };
            }
            if let Some(index) = chunk.find(['\r', '\n']) {
                let rest = &chunk[index..];
                if rest.starts_with('\n') {
                    return LineEnding::Lf;
                }
                if rest.len() > 1 {
                    return if rest[1..].starts_with('\n') {
                        LineEnding::CrLf
                    } else {
                        LineEnding::Cr
                    };
                }
                pending_cr = true;
            }
        }
        if pending_cr {
            LineEnding::Cr
        } else {
            LineEnding::Lf
        }
    }
}

/// A zero-based line and a column in chars.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: usize,
    pub column: usize,
}

impl Point {
    pub fn new(line: usize, column: usize) -> Self {
        Self { line, column }
    }
}

#[derive(Debug)]
struct Edit {
    offset: usize,
    deleted: Option<Rope>,
    inserted: String,
    inserted_chars: usize,
}

#[derive(Debug)]
struct Group {
    before: u64,
    after: u64,
    bytes: usize,
    edits: Vec<Edit>,
}

/// An immutable buffer version that can be saved on a background thread.
#[derive(Clone, Debug)]
pub struct Snapshot {
    rope: Rope,
    bom: bool,
    version: u64,
}

impl Snapshot {
    /// The captured version, for [`Buffer::mark_saved`] after a successful save.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Materialize the text for a background analysis consumer.
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// The number of bytes this snapshot writes, including its BOM.
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes() + if self.bom { BOM.len() } else { 0 }
    }

    /// Writes the exact file contents, BOM included.
    pub fn write_to(&self, writer: impl Write) -> io::Result<()> {
        write_rope(&self.rope, self.bom, writer)
    }

    /// Writes to a temporary file beside the target, syncs it, then renames it
    /// over the target. Existing symlinks to files are saved through.
    /// A dangling symlink returns an error and stays in place.
    /// This performs blocking I/O and belongs on a background executor.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let target = match fs::canonicalize(path) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Renaming over a dangling link would replace the link itself.
                match fs::symlink_metadata(path) {
                    Ok(_) => return Err(error),
                    Err(lookup) if lookup.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
                    Err(lookup) => return Err(lookup),
                }
            }
            Err(error) => return Err(error),
        };
        let permissions = match fs::metadata(&target) {
            Ok(metadata) => {
                let permissions = metadata.permissions();
                if permissions.readonly() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "save target is read-only",
                    ));
                }
                Some(permissions)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };

        let (temp, file) = create_temp(&target)?;
        let result = (|| {
            if let Some(permissions) = permissions {
                file.set_permissions(permissions)?;
            }
            let mut writer = BufWriter::new(file);
            self.write_to(&mut writer)?;
            let file = writer.into_inner().map_err(|error| error.into_error())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &target)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

// Ropey propagates read errors, including interruptions, without retrying.
struct RetryInterrupted<R>(R);

impl<R: Read> Read for RetryInterrupted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.read(buf) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }
}

/// An editable text with undo history.
#[derive(Debug, Default)]
pub struct Buffer {
    rope: Rope,
    bom: bool,
    line_ending: LineEnding,
    undo: VecDeque<Group>,
    redo: Vec<Group>,
    undo_bytes: usize,
    group_depth: usize,
    start_new_group: bool,
    version: u64,
    latest_version: u64,
    saved_version: u64,
}

impl Buffer {
    pub fn new(text: &str) -> Self {
        Self::from_rope(Rope::from_str(text), false)
    }

    fn from_rope(rope: Rope, bom: bool) -> Self {
        let line_ending = LineEnding::detect(&rope);
        Self {
            rope,
            bom,
            line_ending,
            ..Self::default()
        }
    }

    /// Loads a UTF-8 file. Files over [`STREAMING_THRESHOLD`] are streamed.
    pub fn load(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        if len > STREAMING_THRESHOLD {
            return Self::from_reader(BufReader::new(file));
        }
        let mut bytes = Vec::with_capacity(len as usize);
        file.read_to_end(&mut bytes)?;
        Self::from_bytes(&bytes)
    }

    /// Builds a buffer from UTF-8 bytes held in memory.
    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(match text.strip_prefix(BOM) {
            Some(rest) => Self::from_rope(Rope::from_str(rest), true),
            None => Self::from_rope(Rope::from_str(text), false),
        })
    }

    /// Builds a buffer from UTF-8 read in chunks, without holding the whole
    /// input in memory twice.
    pub fn from_reader(reader: impl Read) -> io::Result<Self> {
        let mut reader = RetryInterrupted(reader);
        let mut head = [0u8; BOM.len()];
        let mut filled = 0;
        while filled < head.len() {
            let n = reader.read(&mut head[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let bom = head[..filled] == *BOM.as_bytes();
        let prefix = if bom { &head[..0] } else { &head[..filled] };
        let rope = Rope::from_reader(prefix.chain(reader))?;
        Ok(Self::from_rope(rope, bom))
    }

    /// Writes the exact file contents, BOM included.
    pub fn write_to(&self, writer: impl Write) -> io::Result<()> {
        write_rope(&self.rope, self.bom, writer)
    }

    /// Captures the current text and ends its undo group. A later edit starts
    /// a new group even inside a still-nested `start_group`/`end_group` pair.
    pub fn snapshot(&mut self) -> Snapshot {
        self.start_new_group = true;
        self.text_snapshot()
    }

    /// Capture the current text without changing undo grouping.
    pub fn text_snapshot(&self) -> Snapshot {
        Snapshot {
            rope: self.rope.clone(),
            bom: self.bom,
            version: self.version,
        }
    }

    /// Marks the version written by a successful save from this buffer.
    /// Callers saving the same buffer must report completions in write order.
    pub fn mark_saved(&mut self, version: u64) {
        self.saved_version = version;
    }

    /// The revision of the current text. Undo and redo restore their original revision.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether the current version differs from the last load or save.
    pub fn is_modified(&self) -> bool {
        self.version != self.saved_version
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn has_bom(&self) -> bool {
        self.bom
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// Number of lines. Text ending in a line break has an empty last line.
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// Length of `line` in chars, without its line break.
    pub fn line_len(&self, line: usize) -> usize {
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
        }
        if len > 0 && slice.char(len - 1) == '\r' {
            len -= 1;
        }
        len
    }

    /// The point at `offset`. Panics if `offset` is past the end.
    pub fn offset_to_point(&self, offset: usize) -> Point {
        let line = self.rope.char_to_line(offset);
        Point::new(line, offset - self.rope.line_to_char(line))
    }

    /// The offset of `point`, clamped to the end of its line and of the text.
    pub fn point_to_offset(&self, point: Point) -> usize {
        if point.line >= self.line_count() {
            return self.len_chars();
        }
        self.rope.line_to_char(point.line) + point.column.min(self.line_len(point.line))
    }

    pub fn insert(&mut self, offset: usize, text: &str) -> Range<usize> {
        self.edit(offset..offset, text)
    }

    pub fn delete(&mut self, range: Range<usize>) -> Range<usize> {
        self.edit(range, "")
    }

    /// Replaces `range` with `text` and returns the range of the new text.
    pub fn edit(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        assert!(
            range.start <= range.end && range.end <= self.len_chars(),
            "edit range {range:?} out of bounds for length {}",
            self.len_chars()
        );
        if range.is_empty() && text.is_empty() {
            return range;
        }
        let inserted_chars = text.chars().count();
        self.record(range.clone(), text, inserted_chars);
        self.rope.remove(range.clone());
        self.rope.insert(range.start, text);
        range.start..range.start + inserted_chars
    }

    /// Starts an undo group: edits until the matching [`Self::end_group`]
    /// undo together. Groups nest; only the outermost one counts.
    pub fn start_group(&mut self) {
        if self.group_depth == 0 {
            self.start_new_group = true;
        }
        self.group_depth += 1;
    }

    pub fn end_group(&mut self) {
        self.group_depth = self.group_depth.saturating_sub(1);
    }

    fn record(&mut self, range: Range<usize>, text: &str, inserted_chars: usize) {
        self.redo.clear();
        self.latest_version += 1;
        let before = std::mem::replace(&mut self.version, self.latest_version);
        let starts_group = self.group_depth == 0 || self.start_new_group;
        self.start_new_group = false;

        // An oversized open group was dropped in full. Keep discarding edits
        // until the next group so an undo never restores only part of a group.
        if !starts_group && self.undo.is_empty() {
            return;
        }
        let group = self.undo.back_mut().filter(|_| !starts_group);
        let group_bytes = group.as_ref().map_or(0, |group| group.bytes);
        let deleted = self.rope.slice(range.clone());
        let bytes = deleted.len_bytes() + text.len() + size_of::<Edit>();
        if bytes > UNDO_BYTE_LIMIT - group_bytes {
            self.undo.clear();
            self.undo_bytes = 0;
            return;
        }

        let edit = Edit {
            offset: range.start,
            deleted: (!range.is_empty()).then(|| Rope::from(deleted)),
            inserted: text.to_owned(),
            inserted_chars,
        };
        if let Some(group) = group {
            group.after = self.version;
            group.bytes += bytes;
            group.edits.push(edit);
        } else {
            self.undo.push_back(Group {
                before,
                after: self.version,
                bytes,
                edits: vec![edit],
            });
        }
        self.undo_bytes += bytes;
        while self.undo.len() > UNDO_GROUP_LIMIT || self.undo_bytes > UNDO_BYTE_LIMIT {
            self.undo_bytes -= self.undo.pop_front().expect("history over limit").bytes;
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// True if the current version is the result of the next undo group.
    pub fn can_undo_version(&self, version: u64) -> bool {
        self.version == version && self.undo.back().is_some_and(|group| group.after == version)
    }

    /// Check that all replacements fit together in one undo group.
    pub fn replacements_fit_history(&self, edits: &[(Range<usize>, String)]) -> bool {
        let mut bytes = 0usize;
        let mut end = 0;
        for (range, text) in edits {
            if range.start < end || range.start > range.end || range.end > self.len_chars() {
                return false;
            }
            end = range.end;
            bytes = bytes
                .saturating_add(size_of::<Edit>())
                .saturating_add(self.rope.slice(range.clone()).len_bytes())
                .saturating_add(text.len());
            if bytes > UNDO_BYTE_LIMIT {
                return false;
            }
        }
        true
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Reverts the last group. Returns the range of the restored text of
    /// its first edit, where the caret belongs.
    pub fn undo(&mut self) -> Option<Range<usize>> {
        self.undo_with(|_, _, _| {})
    }

    /// Calls `before_edit` with the old rope, replaced char range and inserted text
    /// in the order each edit in the undo group is applied.
    pub fn undo_with(
        &mut self,
        mut before_edit: impl FnMut(&Rope, Range<usize>, RopeSlice<'_>),
    ) -> Option<Range<usize>> {
        let group = self.undo.pop_back()?;
        let mut changed = None;
        for edit in group.edits.iter().rev() {
            let range = edit.offset..edit.offset + edit.inserted_chars;
            let inserted = edit
                .deleted
                .as_ref()
                .map_or_else(|| RopeSlice::from(""), |deleted| deleted.slice(..));
            before_edit(&self.rope, range.clone(), inserted);
            self.rope.remove(range);
            let mut end = edit.offset;
            if let Some(deleted) = &edit.deleted {
                let tail = self.rope.split_off(edit.offset);
                self.rope.append(deleted.clone());
                self.rope.append(tail);
                end += deleted.len_chars();
            }
            changed = Some(edit.offset..end);
        }
        self.version = group.before;
        self.undo_bytes -= group.bytes;
        self.redo.push(group);
        self.start_new_group = true;
        changed
    }

    /// Reapplies the last undone group. Returns the range of the text its
    /// last edit inserted.
    pub fn redo(&mut self) -> Option<Range<usize>> {
        self.redo_with(|_, _, _| {})
    }

    /// Calls `before_edit` before each edit, as in [`Self::undo_with`].
    pub fn redo_with(
        &mut self,
        mut before_edit: impl FnMut(&Rope, Range<usize>, RopeSlice<'_>),
    ) -> Option<Range<usize>> {
        let group = self.redo.pop()?;
        let mut changed = None;
        for edit in &group.edits {
            let deleted_chars = edit.deleted.as_ref().map_or(0, Rope::len_chars);
            let range = edit.offset..edit.offset + deleted_chars;
            before_edit(
                &self.rope,
                range.clone(),
                RopeSlice::from(edit.inserted.as_str()),
            );
            self.rope.remove(range);
            self.rope.insert(edit.offset, &edit.inserted);
            changed = Some(edit.offset..edit.offset + edit.inserted_chars);
        }
        self.version = group.after;
        self.undo_bytes += group.bytes;
        self.undo.push_back(group);
        self.start_new_group = true;
        changed
    }
}

fn write_rope(rope: &Rope, bom: bool, mut writer: impl Write) -> io::Result<()> {
    if bom {
        writer.write_all(BOM.as_bytes())?;
    }
    for chunk in rope.chunks() {
        writer.write_all(chunk.as_bytes())?;
    }
    Ok(())
}

fn create_temp(target: &Path) -> io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    loop {
        let counter = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(".openstorm-save-{pid}-{counter}");
        if target.file_name().is_some_and(|target| {
            target
                .as_encoded_bytes()
                .eq_ignore_ascii_case(name.as_bytes())
        }) {
            continue;
        }
        let temp = target.with_file_name(name);
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests;
