//! Text buffer on a rope.
//!
//! Loads and saves UTF-8 files byte for byte: line endings and a leading BOM
//! are kept as they were on disk. Edits are grouped for undo and redo.
//! Offsets and columns count chars (Unicode scalar values).

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

pub use ropey::{Rope, RopeSlice};

/// Files larger than this are read in chunks instead of all at once.
pub const STREAMING_THRESHOLD: u64 = 10 * 1024 * 1024;

const BOM: &str = "\u{feff}";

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
    deleted: String,
    inserted: String,
}

#[derive(Debug)]
struct Group {
    id: u64,
    edits: Vec<Edit>,
}

/// An editable text with undo history.
#[derive(Debug, Default)]
pub struct Buffer {
    rope: Rope,
    bom: bool,
    line_ending: LineEnding,
    undo: Vec<Group>,
    redo: Vec<Group>,
    group_depth: usize,
    start_new_group: bool,
    next_group_id: u64,
    saved_group: Option<u64>,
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
    pub fn from_reader(mut reader: impl Read) -> io::Result<Self> {
        let mut head = [0u8; BOM.len()];
        let mut filled = 0;
        while filled < head.len() {
            match reader.read(&mut head[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let bom = head[..filled] == *BOM.as_bytes();
        let prefix = if bom { &head[..0] } else { &head[..filled] };
        let rope = Rope::from_reader(prefix.chain(reader))?;
        Ok(Self::from_rope(rope, bom))
    }

    /// Saves to `path` through a temporary file and a rename, so a failed
    /// write never leaves a truncated file. Symlinks are saved through.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let temp = temp_path(&target);
        let result = self.write_file(&target, &temp);
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;
        self.mark_saved();
        Ok(())
    }

    fn write_file(&self, target: &Path, temp: &Path) -> io::Result<()> {
        let file = File::create(temp)?;
        if let Ok(metadata) = fs::metadata(target) {
            file.set_permissions(metadata.permissions())?;
        }
        let mut writer = BufWriter::new(file);
        self.write_to(&mut writer)?;
        let file = writer.into_inner().map_err(|error| error.into_error())?;
        file.sync_all()?;
        fs::rename(temp, target)
    }

    /// Writes the exact file contents, BOM included.
    pub fn write_to(&self, mut writer: impl Write) -> io::Result<()> {
        if self.bom {
            writer.write_all(BOM.as_bytes())?;
        }
        for chunk in self.rope.chunks() {
            writer.write_all(chunk.as_bytes())?;
        }
        Ok(())
    }

    /// Marks the current state as the one on disk.
    pub fn mark_saved(&mut self) {
        self.saved_group = self.undo.last().map(|group| group.id);
        self.start_new_group = true;
    }

    /// Whether the text differs from the last load or save, by undo history.
    pub fn is_modified(&self) -> bool {
        self.undo.last().map(|group| group.id) != self.saved_group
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
        let deleted = self.rope.slice(range.clone()).to_string();
        self.rope.remove(range.clone());
        self.rope.insert(range.start, text);
        let inserted = range.start..range.start + text.chars().count();
        self.record(Edit {
            offset: range.start,
            deleted,
            inserted: text.to_string(),
        });
        inserted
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

    fn record(&mut self, edit: Edit) {
        self.redo.clear();
        if self.group_depth > 0
            && !self.start_new_group
            && let Some(group) = self.undo.last_mut()
        {
            group.edits.push(edit);
            return;
        }
        self.start_new_group = false;
        self.next_group_id += 1;
        self.undo.push(Group {
            id: self.next_group_id,
            edits: vec![edit],
        });
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Reverts the last group. Returns the range of the restored text of
    /// its first edit, where the caret belongs.
    pub fn undo(&mut self) -> Option<Range<usize>> {
        let group = self.undo.pop()?;
        let mut changed = None;
        for edit in group.edits.iter().rev() {
            changed = Some(self.replace(edit.offset, &edit.inserted, &edit.deleted));
        }
        self.redo.push(group);
        self.start_new_group = true;
        changed
    }

    /// Reapplies the last undone group. Returns the range of the text its
    /// last edit inserted.
    pub fn redo(&mut self) -> Option<Range<usize>> {
        let group = self.redo.pop()?;
        let mut changed = None;
        for edit in &group.edits {
            changed = Some(self.replace(edit.offset, &edit.deleted, &edit.inserted));
        }
        self.undo.push(group);
        self.start_new_group = true;
        changed
    }

    fn replace(&mut self, offset: usize, old: &str, new: &str) -> Range<usize> {
        self.rope.remove(offset..offset + old.chars().count());
        self.rope.insert(offset, new);
        offset..offset + new.chars().count()
    }
}

fn temp_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(format!(".{name}.openstorm-save"))
}

#[cfg(test)]
mod tests;
