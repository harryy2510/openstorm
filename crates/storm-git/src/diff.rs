use std::{
    fs::{self, File},
    io::{self, Read},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gix_imara_diff::{Algorithm, Diff, InternedInput};

use crate::{Error, Result, check_cancelled, open_at_root, open_for_reading};

pub const MAX_COMPARISON_BYTES: usize = 1024 * 1024;
const MAX_LINES: usize = 25_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffLayer {
    Staged,
    Unstaged,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hunk {
    /// Zero-based half-open range of changed lines on each side.
    pub before: Range<u32>,
    pub after: Range<u32>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct TextDiff {
    pub before: Option<String>,
    pub after: Option<String>,
    pub hunks: Vec<Hunk>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ContentDiff {
    Text(TextDiff),
    Binary,
    TooLarge,
    Unsupported,
    Conflict,
}

/// One selected diff and its in-flight request. Invalidating either source
/// cancels the worker and prevents an obsolete result from being published.
#[derive(Default)]
pub struct DiffSelection {
    selection: Option<Selection>,
}

struct Selection {
    path: PathBuf,
    source: Option<PathBuf>,
    request: Arc<AtomicBool>,
    result: Option<ContentDiff>,
}

impl Drop for Selection {
    fn drop(&mut self) {
        self.request.store(true, Ordering::Release);
    }
}

impl DiffSelection {
    pub fn select(&mut self, path: PathBuf, source: Option<PathBuf>) -> Arc<AtomicBool> {
        let request = Arc::new(AtomicBool::new(false));
        self.selection = Some(Selection {
            path,
            source,
            request: Arc::clone(&request),
            result: None,
        });
        request
    }

    pub fn invalidate(&mut self, path: &Path) -> bool {
        if self.selection.as_ref().is_some_and(|selection| {
            selection.path == path || selection.source.as_deref() == Some(path)
        }) {
            self.selection = None;
            return true;
        }
        false
    }

    pub fn publish(&mut self, request: &Arc<AtomicBool>, result: ContentDiff) -> bool {
        let Some(selection) = &mut self.selection else {
            return false;
        };
        if !Arc::ptr_eq(&selection.request, request) || request.load(Ordering::Acquire) {
            return false;
        }
        selection.result = Some(result);
        true
    }

    pub fn result(&self) -> Option<&ContentDiff> {
        self.selection.as_ref()?.result.as_ref()
    }
}

enum Content {
    Missing,
    Bytes(Vec<u8>),
    Unavailable(ContentDiff),
}

impl Content {
    fn text(self) -> std::result::Result<Option<String>, ContentDiff> {
        match self {
            Self::Missing => Ok(None),
            Self::Unavailable(reason) => Err(reason),
            Self::Bytes(bytes) if bytes.contains(&0) => Err(ContentDiff::Binary),
            Self::Bytes(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| ContentDiff::Binary)?;
                if exceeds_line_limit(&text) {
                    return Err(ContentDiff::TooLarge);
                }
                Ok(Some(text))
            }
        }
    }
}

/// Read a status entry's current layers. For a rename, pass its old path as
/// `source`. Both paths are relative to the discovered Git worktree.
pub fn diff_file(
    directory: &Path,
    layer: DiffLayer,
    path: &Path,
    source: Option<&Path>,
    cancel: &AtomicBool,
) -> Result<ContentDiff> {
    check_cancelled(cancel)?;
    let source = source.unwrap_or(path);
    check_path(path)?;
    check_path(source)?;
    let repo = open_for_reading(directory)?;
    let root = repo.workdir().ok_or(Error::BareRepository)?;
    let index = repo.index_or_empty()?;
    let index_source = match layer {
        DiffLayer::Staged => path,
        DiffLayer::Unstaged => source,
    };
    let index_path = gix::path::into_bstr(index_source)?;
    let mode_for_stage = |stage| index.entry_by_path_and_stage(&index_path, stage);
    use gix::index::entry::{Mode, Stage};
    let index_content = match mode_for_stage(Stage::Unconflicted) {
        Some(entry) if matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE) => {
            if entry
                .flags
                .contains(gix::index::entry::Flags::INTENT_TO_ADD)
            {
                Content::Missing
            } else {
                blob(&repo, entry.id)?
            }
        }
        Some(_) => Content::Unavailable(ContentDiff::Unsupported),
        None if [Stage::Base, Stage::Ours, Stage::Theirs]
            .into_iter()
            .any(|stage| mode_for_stage(stage).is_some()) =>
        {
            Content::Unavailable(ContentDiff::Conflict)
        }
        None => Content::Missing,
    };
    let index_text = match index_content.text() {
        Ok(text) => text,
        Err(reason) => return Ok(reason),
    };
    check_cancelled(cancel)?;
    let (before, after) = match layer {
        DiffLayer::Staged => {
            let tree = repo.head_tree_id_or_empty()?.object()?.try_into_tree()?;
            let head_content = tree_file(&repo, &tree, source)?;
            (head_content.text(), Ok(index_text))
        }
        DiffLayer::Unstaged => (Ok(index_text), worktree_file(root, path)?.text()),
    };
    compare_content(before, after, cancel)
}

/// Compare one committed file with a selected parent. With no parent,
/// compare against an empty tree, as for the initial commit.
pub fn diff_commit_file(
    directory: &Path,
    commit: gix::ObjectId,
    parent: Option<gix::ObjectId>,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<ContentDiff> {
    check_cancelled(cancel)?;
    check_path(path)?;
    let repo = open_at_root(directory)?;
    let commit = repo.find_commit(commit)?;
    let before = match parent {
        Some(parent) if commit.parent_ids().any(|id| id.detach() == parent) => {
            let tree = repo.find_commit(parent)?.tree()?;
            tree_file(&repo, &tree, path)?
        }
        None if commit.parent_ids().next().is_none() => Content::Missing,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The comparison base must be a parent of the selected commit",
            )
            .into());
        }
    };
    check_cancelled(cancel)?;
    let after = tree_file(&repo, &commit.tree()?, path)?;
    compare_content(before.text(), after.text(), cancel)
}

/// Compare editor snapshots off the UI thread, using the same limits as Git diffs.
pub fn compare_text_versions(
    before: String,
    after: String,
    cancel: &AtomicBool,
) -> Result<ContentDiff> {
    check_cancelled(cancel)?;
    for text in [&before, &after] {
        if text.len() > MAX_COMPARISON_BYTES
            || TextDiff::snapshot_lines(text).nth(MAX_LINES).is_some()
        {
            return Ok(ContentDiff::TooLarge);
        }
        if text.contains('\0') {
            return Ok(ContentDiff::Binary);
        }
    }
    check_cancelled(cancel)?;
    let mut input = InternedInput::default();
    input.update_before(TextDiff::snapshot_lines(&before));
    input.update_after(TextDiff::snapshot_lines(&after));
    check_cancelled(cancel)?;
    let hunks = interned_hunks(&input);
    check_cancelled(cancel)?;
    Ok(ContentDiff::Text(TextDiff {
        before: Some(before),
        after: Some(after),
        hunks,
    }))
}

impl TextDiff {
    /// Match Find's editor_lines. Keep each terminator in the token, but
    /// don't emit a phantom empty row after a final line break.
    pub fn snapshot_lines(mut text: &str) -> impl Iterator<Item = &str> {
        std::iter::from_fn(move || {
            if text.is_empty() {
                return None;
            }
            let end = match text.find(['\r', '\n']) {
                Some(at) => at + 1 + usize::from(text[at..].starts_with("\r\n")),
                None => text.len(),
            };
            let (line, rest) = text.split_at(end);
            text = rest;
            Some(line)
        })
    }
}

fn compare_content(
    before: std::result::Result<Option<String>, ContentDiff>,
    after: std::result::Result<Option<String>, ContentDiff>,
    cancel: &AtomicBool,
) -> Result<ContentDiff> {
    let (before, after) = match (before, after) {
        (Ok(before), Ok(after)) => (before, after),
        (Err(reason), _) | (_, Err(reason)) => return Ok(reason),
    };
    check_cancelled(cancel)?;
    let hunks = text_hunks(
        before.as_deref().unwrap_or(""),
        after.as_deref().unwrap_or(""),
    );
    check_cancelled(cancel)?;
    Ok(ContentDiff::Text(TextDiff {
        before,
        after,
        hunks,
    }))
}

pub(super) fn exceeds_line_limit(text: &str) -> bool {
    text.lines().take(MAX_LINES + 1).count() > MAX_LINES
}

pub(super) fn text_hunks(before: &str, after: &str) -> Vec<Hunk> {
    interned_hunks(&InternedInput::new(before, after))
}

fn interned_hunks(input: &InternedInput<&str>) -> Vec<Hunk> {
    let mut diff = Diff::compute(Algorithm::Histogram, input);
    diff.postprocess_lines(input);
    diff.hunks()
        .map(|hunk| Hunk {
            before: hunk.before,
            after: hunk.after,
        })
        .collect()
}

pub(super) fn check_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Git file path must be worktree-relative",
        ));
    }
    Ok(())
}

fn blob(repo: &gix::Repository, id: gix::ObjectId) -> Result<Content> {
    if repo.find_header(id)?.size() > MAX_COMPARISON_BYTES as u64 {
        return Ok(Content::Unavailable(ContentDiff::TooLarge));
    }
    Ok(Content::Bytes(repo.find_blob(id)?.take_data()))
}

fn tree_file(repo: &gix::Repository, tree: &gix::Tree<'_>, path: &Path) -> Result<Content> {
    match tree.lookup_entry_by_path(path)? {
        Some(entry) if entry.mode().is_blob() => blob(repo, entry.object_id()),
        Some(_) => Ok(Content::Unavailable(ContentDiff::Unsupported)),
        None => Ok(Content::Missing),
    }
}

fn worktree_file(root: &Path, path: &Path) -> io::Result<Content> {
    let root = root.canonicalize()?;
    let path = root.join(path);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Content::Missing),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || !path.canonicalize()?.starts_with(&root) {
        return Ok(Content::Unavailable(ContentDiff::Unsupported));
    }
    if metadata.len() > MAX_COMPARISON_BYTES as u64 {
        return Ok(Content::Unavailable(ContentDiff::TooLarge));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_COMPARISON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_COMPARISON_BYTES {
        return Ok(Content::Unavailable(ContentDiff::TooLarge));
    }
    Ok(Content::Bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_comparison_detects_line_endings_and_obeys_limits_and_cancellation() {
        let cancel = AtomicBool::new(false);
        let compare = |text: &str| compare_text_versions("a\n".into(), text.into(), &cancel);
        for text in ["a\r\n", "a"] {
            let ContentDiff::Text(diff) = compare(text).unwrap() else {
                panic!("expected a text comparison");
            };
            assert_eq!(diff.hunks.len(), 1);
        }
        assert_eq!(compare("a\0b").unwrap(), ContentDiff::Binary);
        assert_eq!(
            compare(&"a".repeat(MAX_COMPARISON_BYTES + 1)).unwrap(),
            ContentDiff::TooLarge
        );
        assert_eq!(
            compare(&"\n".repeat(MAX_LINES + 1)).unwrap(),
            ContentDiff::TooLarge
        );
        cancel.store(true, Ordering::Release);
        assert!(matches!(compare("b"), Err(Error::Cancelled)));
    }

    #[test]
    fn history_cr_ending_only_changes_keep_the_original_bytes() {
        let cancel = AtomicBool::new(false);
        let before = "kept\rline\r";
        for after in ["kept\rline\n", "kept\rline\r\n", "kept\rline"] {
            let result = compare_text_versions(before.into(), after.into(), &cancel).unwrap();
            let ContentDiff::Text(diff) = result else {
                panic!("expected a text comparison");
            };
            assert_eq!(diff.before.as_deref(), Some(before));
            assert_eq!(diff.after.as_deref(), Some(after));
            assert_eq!(diff.hunks.len(), 1);
            assert_eq!(diff.hunks[0].before, 1..2);
            assert_eq!(diff.hunks[0].after, 1..2);
            assert_eq!(text_hunks(before, after)[0].before, 0..1);
        }
    }

    #[test]
    fn history_cr_limits() {
        let cancel = AtomicBool::new(false);
        let full = "x\r".repeat(25_000);
        let over = format!("{full}x\r");
        let equal = compare_text_versions(full.clone(), full.clone(), &cancel).unwrap();
        assert!(matches!(equal, ContentDiff::Text(diff) if diff.hunks.is_empty()));
        for (left, right) in [(&full, &over), (&over, &full)] {
            let result = compare_text_versions(left.clone(), right.clone(), &cancel).unwrap();
            assert!(matches!(result, ContentDiff::TooLarge));
        }
    }
}
