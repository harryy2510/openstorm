use std::{borrow::Cow, path::Path, sync::atomic::AtomicBool};

use gix::{ObjectId, bstr::ByteSlice as _};

use crate::{
    Result, check_cancelled,
    diff::{MAX_COMPARISON_BYTES, check_path, exceeds_line_limit, text_hunks},
    open_for_reading,
};

const COMMITS_PER_PAGE: usize = 50;
const MAX_VISITED_COMMITS: usize = 5_000;

#[derive(Clone, Debug)]
pub struct CommitSummary {
    pub id: ObjectId,
    pub parents: Vec<ObjectId>,
    pub author: String,
    pub subject: String,
    pub timestamp: i64,
}

/// Continue from the same head even after a new commit or branch switch.
#[derive(Clone, Copy, Debug)]
pub struct HistoryCursor {
    head: ObjectId,
    visited: usize,
}

#[derive(Debug, Default)]
pub struct HistoryPage {
    pub commits: Vec<CommitSummary>,
    pub next: Option<HistoryCursor>,
    pub truncated: bool,
}

#[derive(Debug)]
pub enum LineBlame {
    Committed {
        commit: CommitSummary,
        source_line: usize,
    },
    Uncommitted,
    Unsupported,
}

/// Attribute a zero-based Git line in the current editor text. Lines added
/// or changed after HEAD are uncommitted, including unsaved edits.
pub fn blame_line(
    directory: &Path,
    path: &Path,
    text: &str,
    line: usize,
    cancel: &AtomicBool,
) -> Result<LineBlame> {
    check_cancelled(cancel)?;
    check_path(path)?;
    if unsupported_text(text) {
        return Ok(LineBlame::Unsupported);
    }
    let repo = open_for_reading(directory)?;
    let Some(head) = repo.head()?.try_into_peeled_id()? else {
        return Ok(LineBlame::Uncommitted);
    };
    let tree = head.object()?.try_into_commit()?.tree()?;
    let Some(entry) = tree.lookup_entry_by_path(path)? else {
        return Ok(LineBlame::Uncommitted);
    };
    let id = entry.object_id();
    if !entry.mode().is_blob() || repo.find_header(id)?.size() > MAX_COMPARISON_BYTES as u64 {
        return Ok(LineBlame::Unsupported);
    }
    let blob = repo.find_blob(id)?;
    let Ok(committed) = std::str::from_utf8(&blob.data) else {
        return Ok(LineBlame::Unsupported);
    };
    if unsupported_text(committed) {
        return Ok(LineBlame::Unsupported);
    }
    let Some(head_line) = matching_line(committed, text, line) else {
        return Ok(LineBlame::Uncommitted);
    };
    check_cancelled(cancel)?;
    let mut options = gix::repository::blame_file::Options::default();
    let one_based = head_line as u32 + 1;
    options
        .ranges
        .add_one_based_inclusive_range(one_based..=one_based)?;
    let relative = gix::path::into_bstr(path)?;
    let outcome = repo.blame_file(&relative, head.detach(), options)?;
    check_cancelled(cancel)?;
    let Some(entry) = outcome
        .entries
        .into_iter()
        .find(|entry| entry.range_in_blamed_file().contains(&head_line))
    else {
        return Ok(LineBlame::Uncommitted);
    };
    let source_line =
        entry.range_in_source_file().start + head_line - entry.range_in_blamed_file().start;
    Ok(LineBlame::Committed {
        commit: summarize(&repo.find_commit(entry.commit_id)?)?,
        source_line,
    })
}

fn unsupported_text(text: &str) -> bool {
    text.len() > MAX_COMPARISON_BYTES || exceeds_line_limit(text) || text.contains('\0')
}

// Git may check out an LF blob as CRLF. Compare only line content and
// newline presence for blame, without invoking any repository filters.
fn blame_text(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

fn matching_line(committed: &str, edited: &str, line: usize) -> Option<usize> {
    if line >= edited.lines().count() {
        return None;
    }
    if committed == edited {
        return Some(line);
    }
    let committed = blame_text(committed);
    let edited = blame_text(edited);
    let mut unchanged_start = (0, 0);
    for hunk in text_hunks(&committed, &edited) {
        if line < hunk.after.start as usize {
            break;
        }
        if line < hunk.after.end as usize {
            return None;
        }
        unchanged_start = (hunk.before.end as usize, hunk.after.end as usize);
    }
    Some(unchanged_start.0 + line - unchanged_start.1)
}

/// Walk all parents from HEAD. A path filter compares a commit with its
/// first parent so the displayed change agrees with its default comparison.
pub fn history_page(
    directory: &Path,
    path: Option<&Path>,
    cursor: Option<HistoryCursor>,
    cancel: &AtomicBool,
) -> Result<HistoryPage> {
    use gix::revision::walk::{CommitTimeOrder, Sorting};

    check_cancelled(cancel)?;
    if let Some(path) = path {
        check_path(path)?;
    }
    let repo = open_for_reading(directory)?;
    let cursor = match cursor {
        Some(cursor) => cursor,
        None => {
            let Some(head) = repo.head()?.try_into_peeled_id()? else {
                return Ok(HistoryPage::default());
            };
            HistoryCursor {
                head: head.detach(),
                visited: 0,
            }
        }
    };
    let walk = repo
        .rev_walk([cursor.head])
        .sorting(Sorting::ByCommitTime(CommitTimeOrder::NewestFirst))
        .all()?;
    let mut page = HistoryPage::default();
    for (index, item) in walk.enumerate() {
        check_cancelled(cancel)?;
        let info = item?;
        if index < cursor.visited {
            continue;
        }
        if index == MAX_VISITED_COMMITS {
            page.truncated = true;
            break;
        }
        let commit = info.object()?;
        if let Some(path) = path {
            let after = path_entry(&commit, path)?;
            let before = match info.parent_ids().next() {
                Some(parent) => path_entry(&parent.object()?.try_into_commit()?, path)?,
                None => None,
            };
            if after == before {
                continue;
            }
        }
        if page.commits.len() == COMMITS_PER_PAGE {
            page.next = Some(HistoryCursor {
                visited: index,
                ..cursor
            });
            break;
        }
        page.commits.push(summarize(&commit)?);
    }
    check_cancelled(cancel)?;
    Ok(page)
}

fn summarize(commit: &gix::Commit<'_>) -> Result<CommitSummary> {
    let author = commit.author()?;
    let subject = commit.message_raw()?.lines().next().unwrap_or_default();
    Ok(CommitSummary {
        id: commit.id,
        parents: commit.parent_ids().map(|parent| parent.detach()).collect(),
        author: display_line(author.name),
        subject: display_line(subject),
        timestamp: author.time()?.seconds,
    })
}

fn display_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.len().min(512)])
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn path_entry(
    commit: &gix::Commit<'_>,
    path: &Path,
) -> Result<Option<(gix::objs::tree::EntryMode, ObjectId)>> {
    Ok(commit
        .tree()?
        .lookup_entry_by_path(path)?
        .map(|entry| (entry.mode(), entry.object_id())))
}
