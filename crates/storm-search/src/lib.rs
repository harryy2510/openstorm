//! Project search: the file list and fuzzy ranking behind Go to File, and the
//! Find and Replace in Files engine. Everything here is plain blocking code
//! meant for the background executor. The caller owns a `Cancel` per job and
//! cancels it when a newer query replaces the job.

mod cancel;
mod find;
mod fuzzy;
mod index;
#[cfg(test)]
mod testutil;

pub use cancel::Cancel;
pub use find::{
    Edit, FileEdits, FileHits, FindError, FindOptions, FindStages, FindSummary, Hit,
    TextReplacement, apply_edits, find_in_files, find_in_files_with_stages, replace_in_files,
};
pub use fuzzy::{Batch, Match, rank, search};
pub use index::{FileEntry, FileEvent, FileIndex, Snapshot, scan};
