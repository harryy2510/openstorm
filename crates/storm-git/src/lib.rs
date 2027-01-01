//! Git worktree reads and explicit user actions. Call from a background worker.

mod actions;
mod diff;
mod history;

pub use actions::{ActionOutput, WorktreeAction, act};

pub use diff::{
    ContentDiff, DiffLayer, DiffSelection, Hunk, MAX_COMPARISON_BYTES, TextDiff,
    compare_text_versions, diff_commit_file, diff_file,
};
pub use history::{CommitSummary, HistoryCursor, HistoryPage, LineBlame, blame_line, history_page};

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gix::{
    bstr::{BStr, BString},
    diff::index::Change as IndexChange,
    status::{
        Item, UntrackedFiles, index_worktree, plumbing::index_as_worktree_with_renames::Summary,
    },
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Git(gix::Error),
    Io(std::io::Error),
    NotRepository,
    BareRepository,
    Cancelled,
}

impl From<gix::Error> for Error {
    fn from(error: gix::Error) -> Self {
        Self::Git(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Git(error) => write!(formatter, "{error}"),
            Self::Io(error) => write!(formatter, "{error}"),
            Self::NotRepository => formatter.write_str("No Git repository found"),
            Self::BareRepository => formatter.write_str("Git repository has no working tree"),
            Self::Cancelled => formatter.write_str("Git status cancelled"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Head {
    Branch(String),
    Unborn(String),
    Detached(gix::ObjectId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Added,
    Untracked,
    Deleted,
    Modified,
    TypeChanged,
    Conflict,
    RenamedFrom(PathBuf),
    CopiedFrom(PathBuf),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Changes {
    pub staged: Option<Status>,
    pub unstaged: Option<Status>,
}

#[derive(Debug)]
pub struct WorktreeStatus {
    pub root: PathBuf,
    pub head: Head,
    pub paths: BTreeMap<PathBuf, Changes>,
}

pub fn worktree_status(directory: &Path, cancel: Arc<AtomicBool>) -> Result<WorktreeStatus> {
    read_status(directory, false, cancel)
}

/// Reads the status needed by a project tree or change gutters. A directory
/// inside a repository limits the status walk to that subtree.
pub fn worktree_status_in_directory(
    directory: &Path,
    cancel: Arc<AtomicBool>,
) -> Result<WorktreeStatus> {
    check_cancelled(&cancel)?;
    read_status(&directory.canonicalize()?, true, cancel)
}

fn read_status(
    directory: &Path,
    scope_to_directory: bool,
    cancel: Arc<AtomicBool>,
) -> Result<WorktreeStatus> {
    check_cancelled(&cancel)?;
    let repo = open_for_reading(directory)?;
    let root = repo.workdir().ok_or(Error::BareRepository)?.to_path_buf();
    let pattern = if scope_to_directory {
        directory
            .strip_prefix(&root)
            .ok()
            .filter(|relative| !relative.as_os_str().is_empty())
            .map(|relative| -> Result<_> {
                let mut pattern = BString::from(":(top,literal)");
                pattern.extend_from_slice(gix::path::into_bstr(relative)?.as_ref());
                Ok(pattern)
            })
            .transpose()?
    } else {
        None
    };
    let raw_head = repo.head()?;
    let head = if let Some(name) = raw_head.referent_name() {
        let name = name.shorten().to_string();
        if raw_head.is_unborn() {
            Head::Unborn(name)
        } else {
            Head::Branch(name)
        }
    } else {
        Head::Detached(repo.head_id()?.detach())
    };
    let items = repo
        .status(gix::progress::Discard)?
        .untracked_files(UntrackedFiles::Files)
        .dirwalk_options(|options| options.empty_patterns_match_prefix(false))
        .should_interrupt_owned(Arc::clone(&cancel))
        .into_iter(pattern)?;
    let mut paths: BTreeMap<PathBuf, Changes> = BTreeMap::new();
    for item in items {
        check_cancelled(&cancel)?;
        match item? {
            Item::TreeIndex(change) => {
                let path = path_from_git(change.location())?;
                paths.entry(path).or_default().staged = Some(staged_change(change)?);
            }
            Item::IndexWorktree(change) => {
                if let Some(status) = unstaged_change(&change)? {
                    paths
                        .entry(path_from_git(change.rela_path())?)
                        .or_default()
                        .unstaged = Some(status);
                }
            }
        }
    }
    check_cancelled(&cancel)?;
    Ok(WorktreeStatus { root, head, paths })
}

fn open_for_reading(directory: &Path) -> Result<gix::Repository> {
    let mut repo = gix::open::Options::isolated()
        .discover(directory)
        .map_err(|error| {
            if error.is_not_found() {
                Error::NotRepository
            } else {
                Error::Git(error)
            }
        })?;
    // Status and diff run automatically when a project is opened. Do not start
    // external filter or diff drivers declared by that project's Git config.
    let mut config = repo.config_snapshot_mut();
    let drivers: Vec<_> = ["filter", "diff"]
        .into_iter()
        .filter_map(|name| config.sections_by_name(name))
        .flatten()
        .filter(|section| section.header().subsection_name().is_some())
        .map(|section| section.id())
        .collect();
    for driver in drivers {
        config.remove_section_by_id(driver);
    }
    drop(config);
    Ok(repo)
}

/// Reads and actions based on an earlier status must stay in that worktree.
/// Discovery can otherwise fall through to a parent if nested metadata moves.
fn open_at_root(directory: &Path) -> Result<gix::Repository> {
    let repo = open_for_reading(directory)?;
    let root = repo.workdir().ok_or(Error::BareRepository)?;
    if root.canonicalize()? != directory.canonicalize()? {
        return Err(Error::NotRepository);
    }
    Ok(repo)
}

fn staged_change(change: IndexChange) -> Result<Status> {
    Ok(match change {
        IndexChange::Addition { .. } => Status::Added,
        IndexChange::Deletion { .. } => Status::Deleted,
        IndexChange::Modification {
            previous_entry_mode,
            entry_mode,
            ..
        } if previous_entry_mode != entry_mode => Status::TypeChanged,
        IndexChange::Modification { .. } => Status::Modified,
        IndexChange::Rewrite {
            source_location,
            copy,
            ..
        } => {
            let source = path_from_git(source_location.as_ref())?;
            if copy {
                Status::CopiedFrom(source)
            } else {
                Status::RenamedFrom(source)
            }
        }
    })
}

fn unstaged_change(change: &index_worktree::Item) -> Result<Option<Status>> {
    let Some(summary) = change.summary() else {
        return Ok(None);
    };
    Ok(Some(match summary {
        Summary::Added => Status::Untracked,
        Summary::Removed => Status::Deleted,
        Summary::Modified => Status::Modified,
        Summary::TypeChange => Status::TypeChanged,
        Summary::Conflict => Status::Conflict,
        Summary::IntentToAdd => Status::Added,
        Summary::Renamed | Summary::Copied => {
            let index_worktree::Item::Rewrite { source, copy, .. } = change else {
                return Ok(None);
            };
            let source = match source {
                index_worktree::RewriteSource::RewriteFromIndex {
                    source_rela_path, ..
                } => source_rela_path,
                index_worktree::RewriteSource::CopyFromDirectoryEntry {
                    source_dirwalk_entry,
                    ..
                } => &source_dirwalk_entry.rela_path,
            };
            let path = path_from_git(source.as_ref())?;
            if *copy {
                Status::CopiedFrom(path)
            } else {
                Status::RenamedFrom(path)
            }
        }
    }))
}

fn path_from_git(path: &BStr) -> Result<PathBuf> {
    Ok(gix::path::from_bstr(path)?.into_owned())
}

fn check_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    Ok(())
}
