//! Version-independent search over a text snapshot. Regex matching, replacement expansion and
//! indexing belong on the background executor. The view requests only the matches it needs
//! to render or select.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::{Captures, Match, Regex, RegexBuilder};

/// Record one match out of every group. A file with a match at every byte still uses little
/// memory. A visible range can start at the checkpoint before it and skip at most one group.
const MATCHES_PER_CHECKPOINT: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

impl Query {
    pub fn compile(&self) -> Result<Option<Pattern>, regex::Error> {
        if self.text.is_empty() {
            return Ok(None);
        }
        let source = if self.regex {
            Cow::Borrowed(self.text.as_str())
        } else {
            Cow::Owned(regex::escape(&self.text))
        };
        let source = if self.whole_word {
            Cow::Owned(format!(r"\b(?:{source})\b"))
        } else {
            source
        };
        RegexBuilder::new(&source)
            .case_insensitive(!self.case_sensitive)
            .build()
            .map(|regex| {
                Some(Pattern {
                    regex,
                    expand_captures: self.regex,
                })
            })
    }
}

#[derive(Debug)]
pub struct Pattern {
    regex: Regex,
    expand_captures: bool,
}

#[derive(Debug)]
pub struct MatchIndex {
    /// A sampled match rather than just an offset lets an empty match be replayed as a match.
    checkpoints: Vec<Range<usize>>,
    len: usize,
}

impl Pattern {
    /// Samples match ranges in order. Call `in_range` and `adjacent` with the same snapshot.
    pub fn index(&self, text: &str, cancel: &AtomicBool) -> Option<MatchIndex> {
        let mut index = MatchIndex {
            checkpoints: Vec::new(),
            len: 0,
        };
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        for hit in self.regex.find_iter(text) {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            if index.len.is_multiple_of(MATCHES_PER_CHECKPOINT) {
                index.checkpoints.push(hit.range());
            }
            index.len += 1;
        }
        (!cancel.load(Ordering::Relaxed)).then_some(index)
    }

    /// The matching byte ranges that intersect `visible`. Zero-width hits are included if
    /// their positions are inside the range.
    pub fn in_range(
        &self,
        text: &str,
        index: &MatchIndex,
        visible: Range<usize>,
    ) -> Vec<Range<usize>> {
        self.resume(text, index, visible.start)
            .map(|hit| hit.range())
            .skip_while(|hit| {
                hit.end < visible.start || (hit.end == visible.start && !hit.is_empty())
            })
            .take_while(|hit| hit.start < visible.end)
            .collect()
    }

    /// A neighboring hit, wrapping at either end. Adjacent forward includes a hit at the end
    /// of a nonempty selection. A zero-width selected hit is left behind in either direction.
    pub fn adjacent(
        &self,
        text: &str,
        index: &MatchIndex,
        selection: Range<usize>,
        forward: bool,
    ) -> Option<Range<usize>> {
        if index.is_empty() {
            return None;
        }
        if forward {
            self.resume(text, index, selection.end)
                .map(|hit| hit.range())
                .find(|hit| hit.start >= selection.end && hit != &selection)
                .or_else(|| index.checkpoints.first().cloned())
        } else {
            self.resume(text, index, selection.start)
                .map(|hit| hit.range())
                .take_while(|hit| hit.start < selection.start)
                .last()
                .or_else(|| {
                    self.resume(text, index, text.len())
                        .last()
                        .map(|hit| hit.range())
                })
        }
    }

    /// Rewrites all hits in one pass so capture expansion, empty matches and normal matches
    /// have the same ordering as Find. No allocation proportional to the number of matches.
    pub fn replace_all(
        &self,
        text: &str,
        replacement: &str,
        cancel: &AtomicBool,
    ) -> Option<String> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mut out = String::new();
        let mut end = 0;
        if self.expand_captures {
            for captures in self.regex.captures_iter(text) {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let hit = captures.get(0).expect("captures contain the full match");
                out.push_str(&text[end..hit.start()]);
                captures.expand(replacement, &mut out);
                end = hit.end();
            }
        } else {
            for hit in self.regex.find_iter(text) {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                out.push_str(&text[end..hit.start()]);
                out.push_str(replacement);
                end = hit.end();
            }
        }
        out.push_str(&text[end..]);
        (!cancel.load(Ordering::Relaxed)).then_some(out)
    }

    /// Finds the precise selected hit in context, so anchors and word boundaries also work
    /// for a match at the edge of a selection.
    pub fn replacement(&self, text: &str, at: Range<usize>, replacement: &str) -> Option<String> {
        let captures = self.regex.captures_at(text, at.start)?;
        let hit = captures.get(0)?;
        if hit.range() != at {
            return None;
        }
        Some(if self.expand_captures {
            expand(&captures, replacement)
        } else {
            replacement.to_owned()
        })
    }

    fn resume<'a>(
        &'a self,
        text: &'a str,
        index: &MatchIndex,
        offset: usize,
    ) -> impl Iterator<Item = Match<'a>> + 'a {
        let before = index.checkpoints.partition_point(|hit| hit.start < offset);
        let start = index
            .checkpoints
            .get(before.saturating_sub(1))
            .map_or(0, |hit| hit.start);
        let mut next = start;
        let mut previous_end = None;
        std::iter::from_fn(move || {
            while next <= text.len() {
                let hit = self.regex.find_at(text, next)?;
                next = hit.end();
                if hit.is_empty() {
                    // Regex::find_iter skips empty matches at the previous end and advances
                    // from an empty match by one Unicode scalar.
                    next += text[next..].chars().next().map_or(1, char::len_utf8);
                    if previous_end == Some(hit.end()) {
                        continue;
                    }
                }
                previous_end = Some(hit.end());
                return Some(hit);
            }
            None
        })
    }
}

impl MatchIndex {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

fn expand(captures: &Captures<'_>, replacement: &str) -> String {
    let mut expanded = String::new();
    captures.expand(replacement, &mut expanded);
    expanded
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(text: &str, case_sensitive: bool, whole_word: bool, regex: bool) -> Pattern {
        Query {
            text: text.into(),
            case_sensitive,
            whole_word,
            regex,
        }
        .compile()
        .unwrap()
        .unwrap()
    }

    #[test]
    fn matching_respects_literal_case_word_and_regex_modes() {
        let text = "a+b A+B a+bc 123 99";
        for (pattern, expected) in [
            (compile("a+b", false, false, false), vec![0..3, 4..7, 8..11]),
            (compile("a+b", true, false, false), vec![0..3, 8..11]),
            (
                compile("a+b", true, true, false),
                std::iter::once(0..3).collect(),
            ),
            (compile(r"\d+", true, false, true), vec![13..16, 17..19]),
        ] {
            let index = pattern.index(text, &AtomicBool::new(false)).unwrap();
            assert_eq!(pattern.in_range(text, &index, 0..text.len()), expected);
        }
    }

    #[test]
    fn invalid_patterns_return_a_regex_error() {
        let query = Query {
            text: "(".into(),
            regex: true,
            ..Default::default()
        };
        assert!(query.compile().is_err());
        assert!(Query::default().compile().unwrap().is_none());
    }

    #[test]
    fn navigation_across_checkpoint_edges_wraps_at_the_ends() {
        let text = "x ".repeat(900);
        let pattern = compile("x", true, false, false);
        let index = pattern.index(&text, &AtomicBool::new(false)).unwrap();
        assert_eq!(index.len(), 900);
        assert_eq!(
            pattern.in_range(&text, &index, 511..516),
            vec![512..513, 514..515]
        );
        assert_eq!(
            pattern.adjacent(&text, &index, 512..513, false),
            Some(510..511)
        );
        assert_eq!(
            pattern.adjacent(&text, &index, 0..1, false),
            Some(1798..1799)
        );
        assert_eq!(
            pattern.adjacent(&text, &index, 1798..1799, true),
            Some(0..1)
        );
    }

    #[test]
    fn resumed_matches_keep_unicode_boundaries_and_empty_match_order() {
        let text = "éa".repeat(1_000);
        let pattern = compile("a*", true, false, true);
        let index = pattern.index(&text, &AtomicBool::new(false)).unwrap();
        let exact: Vec<_> = pattern
            .regex
            .find_iter(&text)
            .map(|hit| hit.range())
            .collect();
        assert_eq!(index.len(), exact.len());
        assert_eq!(pattern.in_range(&text, &index, 0..text.len()), exact);
        let subset: Vec<_> = exact
            .iter()
            .filter(|hit| (1_501..1_540).contains(&hit.start))
            .cloned()
            .collect();
        assert_eq!(pattern.in_range(&text, &index, 1_501..1_540), subset);
    }

    #[test]
    fn capture_expansion_and_literal_replacements_respect_the_mode() {
        let cancel = AtomicBool::new(false);
        let regex = compile(r"item_(\d+)", true, false, true);
        let text = "item_1 item_12";
        assert_eq!(
            regex.replace_all(text, "value_$1", &cancel).as_deref(),
            Some("value_1 value_12")
        );
        assert_eq!(
            regex.replacement(text, 7..14, "value_$1").as_deref(),
            Some("value_12")
        );
        let literal = compile("item", true, false, false);
        assert_eq!(
            literal.replace_all(text, "$1", &cancel).as_deref(),
            Some("$1_1 $1_12")
        );
    }

    #[test]
    fn a_cancelled_search_or_replacement_gives_no_result() {
        let pattern = compile("a", true, false, false);
        let cancel = AtomicBool::new(true);
        assert!(pattern.index("aba", &cancel).is_none());
        assert!(pattern.replace_all("aba", "z", &cancel).is_none());
    }
}
