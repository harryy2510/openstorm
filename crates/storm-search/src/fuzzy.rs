use std::cmp::Ordering;
use std::sync::Arc;

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::Cancel;
use crate::index::{FileEntry, Snapshot};

/// Files scored between two batches. About 2,000 paths score in well under a
/// millisecond, so the first batch is ready long before 30 ms.
const CHUNK: usize = 2048;

/// Added when the query also matches the file name alone, so a hit on the
/// name beats a hit spread over directory names.
const NAME_MATCH_BONUS: u32 = 100;
/// Added when the file name starts with the query.
const NAME_PREFIX_BONUS: u32 = 300;
/// Added when the file name, with or without its extension, is the query.
const NAME_EXACT_BONUS: u32 = 1000;

/// One ranked file.
#[derive(Clone, Debug)]
pub struct Match {
    pub entry: Arc<FileEntry>,
    pub score: u32,
}

/// The best matches so far. Each batch replaces the one before it: it holds
/// the top `limit` of everything scored up to now, best first.
#[derive(Clone, Debug)]
pub struct Batch {
    pub matches: Vec<Match>,
    pub scanned: usize,
    pub total: usize,
}

impl Batch {
    pub fn is_done(&self) -> bool {
        self.scanned == self.total
    }
}

/// Scores `query` against the list in chunks and calls `on_batch` after each
/// one, so the first results show before the whole list is scored. Returns
/// the final batch, or None if `cancel` fired first (no more batches are
/// sent after that). Words in the query (split on spaces) must all match.
/// Matching is smart-case: lowercase queries ignore case. Run it on the
/// background executor.
pub fn search(
    snapshot: &Snapshot,
    query: &str,
    limit: usize,
    cancel: &Cancel,
    mut on_batch: impl FnMut(&Batch),
) -> Option<Batch> {
    let mut ranker = Ranker::new(query);
    let total = snapshot.len();
    let mut best: Vec<Match> = Vec::new();
    let mut scanned = 0;
    if total == 0 {
        let batch = Batch {
            matches: best,
            scanned,
            total,
        };
        on_batch(&batch);
        return Some(batch);
    }
    for chunk in snapshot.chunks(CHUNK) {
        if cancel.is_cancelled() {
            return None;
        }
        let mut changed = false;
        for entry in chunk {
            if let Some(score) = ranker.score(entry) {
                best.push(Match {
                    entry: Arc::clone(entry),
                    score,
                });
                changed = true;
            }
        }
        if changed {
            best.sort_by(better);
            best.truncate(limit);
        }
        scanned += chunk.len();
        on_batch(&Batch {
            matches: best.clone(),
            scanned,
            total,
        });
    }
    Some(Batch {
        matches: best,
        scanned,
        total,
    })
}

/// The top `limit` matches of the whole list, best first.
pub fn rank(snapshot: &Snapshot, query: &str, limit: usize) -> Vec<Match> {
    search(snapshot, query, limit, &Cancel::new(), |_| {})
        .map(|batch| batch.matches)
        .unwrap_or_default()
}

/// Higher score first, then the shorter path, then path order, so equal
/// scores come out the same every time.
fn better(a: &Match, b: &Match) -> Ordering {
    b.score
        .cmp(&a.score)
        .then_with(|| a.entry.as_str().len().cmp(&b.entry.as_str().len()))
        .then_with(|| a.entry.relative_path().cmp(b.entry.relative_path()))
}

struct Ranker {
    matcher: Matcher,
    pattern: Pattern,
    /// The query in lowercase with outer spaces trimmed, for name checks.
    lowered: String,
    buf: Vec<char>,
}

impl Ranker {
    fn new(query: &str) -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            pattern: Pattern::new(
                query,
                CaseMatching::Smart,
                Normalization::Smart,
                AtomKind::Fuzzy,
            ),
            lowered: query.trim().to_lowercase(),
            buf: Vec::new(),
        }
    }

    fn score(&mut self, entry: &FileEntry) -> Option<u32> {
        let haystack = Utf32Str::new(entry.as_str(), &mut self.buf);
        let mut score = self.pattern.score(haystack, &mut self.matcher)?;
        if self.lowered.is_empty() {
            return Some(score);
        }
        let name = entry.file_name();
        let haystack = Utf32Str::new(name, &mut self.buf);
        if self.pattern.score(haystack, &mut self.matcher).is_some() {
            score += NAME_MATCH_BONUS;
            let name = name.to_lowercase();
            let stem = name
                .rsplit_once('.')
                .map_or(name.as_str(), |(stem, _)| stem);
            if name == self.lowered || stem == self.lowered {
                score += NAME_EXACT_BONUS;
            } else if name.starts_with(&self.lowered) {
                score += NAME_PREFIX_BONUS;
            }
        }
        Some(score)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::index::FileIndex;

    fn index(paths: &[&str]) -> Snapshot {
        FileIndex::from_relative_paths(paths.iter().map(PathBuf::from)).snapshot()
    }

    fn names(matches: &[Match]) -> Vec<&str> {
        matches.iter().map(|found| found.entry.as_str()).collect()
    }

    #[test]
    fn edcomp_finds_editor_component_first() {
        let files = index(&[
            "src/editor/component.ts",
            "src/editor/index.ts",
            "src/compiler/main.ts",
            "docs/edit-notes/readme.md",
            "src/ui/component.ts",
            "src/education/compose.ts",
            "README.md",
        ]);

        let found = rank(&files, "edcomp", 10);

        assert_eq!(found[0].entry.as_str(), "src/editor/component.ts");
        assert!(found.len() >= 2, "the looser match is listed after it");
    }

    #[test]
    fn an_exact_file_name_beats_a_path_match() {
        let files = index(&[
            "src/components/button/index.ts",
            "src/lib/button-group.ts",
            "src/ui/Button.tsx",
        ]);

        let found = rank(&files, "button", 10);

        assert_eq!(found[0].entry.as_str(), "src/ui/Button.tsx");
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn camel_humps_match_word_starts() {
        let files = index(&["src/mutual-defence.ts", "src/useFetch.ts"]);

        let found = rank(&files, "uf", 10);

        assert_eq!(found[0].entry.as_str(), "src/useFetch.ts");
    }

    #[test]
    fn path_segments_narrow_the_match() {
        let files = index(&["src/button/index.ts", "src/card/index.ts", "lib/button.ts"]);

        let found = rank(&files, "src/btn", 10);

        assert_eq!(names(&found)[0], "src/button/index.ts");
        assert!(!names(&found).contains(&"src/card/index.ts"));
    }

    #[test]
    fn files_that_do_not_match_are_dropped() {
        let files = index(&["a.ts", "b.ts"]);

        assert!(rank(&files, "zzz", 10).is_empty());
    }

    #[test]
    fn an_empty_query_lists_the_shortest_paths_first() {
        let files = index(&["src/deep/er/file.ts", "a.ts", "src/b.ts"]);

        let found = rank(&files, "", 2);

        assert_eq!(names(&found), ["a.ts", "src/b.ts"]);
    }

    #[test]
    fn the_limit_caps_the_result_and_keeps_the_best() {
        let paths: Vec<String> = (0..50).map(|n| format!("pkg{n}/mod.ts")).collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let files = index(&refs);

        let found = rank(&files, "mod", 5);

        assert_eq!(found.len(), 5);
    }

    #[test]
    fn equal_scores_come_out_in_a_stable_order() {
        let files = index(&["b/x.ts", "a/x.ts", "c/x.ts"]);

        let first = names(&rank(&files, "x.ts", 10))
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>();
        let second = names(&rank(&files, "x.ts", 10))
            .into_iter()
            .map(String::from)
            .collect::<Vec<_>>();

        assert_eq!(first, ["a/x.ts", "b/x.ts", "c/x.ts"]);
        assert_eq!(first, second);
    }

    #[test]
    fn results_stream_in_batches_before_the_whole_list_is_scored() {
        let paths: Vec<String> = (0..5000).map(|n| format!("dir/file{n}.ts")).collect();
        let files = FileIndex::from_relative_paths(paths.iter().map(PathBuf::from)).snapshot();
        let mut batches = Vec::new();

        let last = search(&files, "file", 10, &Cancel::new(), |batch| {
            batches.push((batch.scanned, batch.matches.len(), batch.is_done()));
        })
        .unwrap();

        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0], (CHUNK, 10, false));
        assert!(!batches[1].2);
        assert!(batches[2].2);
        assert_eq!(last.scanned, 5000);
        assert_eq!(last.matches.len(), 10);
    }

    #[test]
    fn a_cancelled_search_sends_no_more_batches() {
        let paths: Vec<String> = (0..5000).map(|n| format!("dir/file{n}.ts")).collect();
        let files = FileIndex::from_relative_paths(paths.iter().map(PathBuf::from)).snapshot();
        let cancel = Cancel::new();
        let mut seen = 0;

        let result = search(&files, "file", 10, &cancel, |_| {
            seen += 1;
            cancel.cancel();
        });

        assert!(result.is_none());
        assert_eq!(seen, 1);
    }

    #[test]
    fn an_empty_list_reports_one_finished_batch() {
        let files = index(&[]);
        let mut seen = Vec::new();

        let last = search(&files, "a", 10, &Cancel::new(), |batch| {
            seen.push(batch.is_done());
        })
        .unwrap();

        assert_eq!(seen, [true]);
        assert!(last.matches.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_path_ranks_by_its_lossy_text() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let files = FileIndex::from_relative_paths([
            PathBuf::from(OsStr::from_bytes(b"src/caf\xe9.ts")),
            PathBuf::from("src/other.ts"),
        ])
        .snapshot();

        let found = rank(&files, "caf", 10);

        assert_eq!(found.len(), 1);
        assert!(found[0].entry.relative_path().to_str().is_none());
    }
}
