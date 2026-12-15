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

use crate::{Error, Result, check_cancelled, open_for_reading};

const MAX_BYTES: usize = 1024 * 1024;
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
                if text.lines().take(MAX_LINES + 1).count() > MAX_LINES {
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
            let head_content = match tree.lookup_entry_by_path(source)? {
                Some(entry) if entry.mode().is_blob() => blob(&repo, entry.object_id())?,
                Some(_) => Content::Unavailable(ContentDiff::Unsupported),
                None => Content::Missing,
            };
            (head_content.text(), Ok(index_text))
        }
        DiffLayer::Unstaged => (Ok(index_text), worktree_file(root, path)?.text()),
    };
    let (before, after) = match (before, after) {
        (Ok(before), Ok(after)) => (before, after),
        (Err(reason), _) | (_, Err(reason)) => return Ok(reason),
    };
    check_cancelled(cancel)?;
    let input = InternedInput::new(
        before.as_deref().unwrap_or(""),
        after.as_deref().unwrap_or(""),
    );
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let hunks = diff
        .hunks()
        .map(|hunk| Hunk {
            before: hunk.before,
            after: hunk.after,
        })
        .collect();
    check_cancelled(cancel)?;
    Ok(ContentDiff::Text(TextDiff {
        before,
        after,
        hunks,
    }))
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
    if repo.find_header(id)?.size() > MAX_BYTES as u64 {
        return Ok(Content::Unavailable(ContentDiff::TooLarge));
    }
    Ok(Content::Bytes(repo.find_blob(id)?.take_data()))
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
    if metadata.len() > MAX_BYTES as u64 {
        return Ok(Content::Unavailable(ContentDiff::TooLarge));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Ok(Content::Unavailable(ContentDiff::TooLarge));
    }
    Ok(Content::Bytes(bytes))
}
