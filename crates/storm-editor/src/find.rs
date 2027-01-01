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

pub(crate) enum PreparedEdit {
    Unchanged,
    TooLarge,
    Change {
        bytes: Range<usize>,
        trailing_chars: usize,
        output: String,
    },
}

fn common_bytes(a: &[u8], b: &[u8], backwards: bool) -> usize {
    if backwards {
        a.iter()
            .rev()
            .zip(b.iter().rev())
            .take_while(|(a, b)| a == b)
            .count()
    } else {
        a.iter().zip(b).take_while(|(a, b)| a == b).count()
    }
}

// Captures::expand appends to a String without a size limit. Emit borrowed
// pieces instead so repeated $0 references cannot allocate an unbounded hit.
fn emit_expansion(
    captures: &Captures<'_>,
    mut template: &str,
    emit: &mut impl FnMut(&str) -> Option<()>,
) -> Option<()> {
    while let Some((literal, rest)) = template.split_once('$') {
        emit(literal)?;
        template = rest;
        if let Some(rest) = template.strip_prefix('$') {
            emit("$")?;
            template = rest;
            continue;
        }
        let name = if let Some(braced) = template.strip_prefix('{') {
            let Some((name, rest)) = braced.split_once('}') else {
                emit("$")?;
                continue;
            };
            template = rest;
            name
        } else {
            let end = template
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(template.len());
            if end == 0 {
                emit("$")?;
                continue;
            }
            let (name, rest) = template.split_at(end);
            template = rest;
            name
        };
        let hit = match name.parse::<usize>() {
            Ok(index) => captures.get(index),
            Err(_) => captures.name(name),
        };
        if let Some(hit) = hit {
            emit(hit.as_str())?;
        }
    }
    emit(template)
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

    /// Stream the expansion twice. Once its length is known the suffix can
    /// be compared in place, even when an insertion shifts every later hit.
    /// Keep only the first D12 window after the common prefix.
    pub(crate) fn prepare_edit(
        &self,
        text: &str,
        selected: Option<Range<usize>>,
        replacement: &str,
        cancel: &AtomicBool,
    ) -> Option<PreparedEdit> {
        const LIMIT: usize = 8 * 1024 * 1024;
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let range = selected.clone().unwrap_or(0..text.len());
        let old = &text[range.clone()];
        let stream = |emit: &mut dyn FnMut(&str) -> Option<()>| {
            let mut write = |part: &str| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                emit(part)
            };
            if let Some(at) = &selected {
                let captures = self.regex.captures_at(text, at.start)?;
                if captures.get(0)?.range() != *at {
                    return None;
                }
                if self.expand_captures {
                    return emit_expansion(&captures, replacement, &mut write);
                }
                return write(replacement);
            }
            let mut end = 0;
            if self.expand_captures {
                for captures in self.regex.captures_iter(text) {
                    let hit = captures.get(0)?;
                    write(&text[end..hit.start()])?;
                    emit_expansion(&captures, replacement, &mut write)?;
                    end = hit.end();
                }
            } else {
                for hit in self.regex.find_iter(text) {
                    write(&text[end..hit.start()])?;
                    write(replacement)?;
                    end = hit.end();
                }
            }
            write(&text[end..])
        };
        let mut len = 0usize;
        let mut prefix = 0;
        let mut oversized = false;
        let result = stream(&mut |part| {
            if prefix == len {
                prefix += common_bytes(&old.as_bytes()[prefix..], part.as_bytes(), false);
            }
            len = len.saturating_add(part.len());
            oversized = len > old.len().saturating_add(LIMIT);
            (!oversized).then_some(())
        });
        if oversized {
            return Some(PreparedEdit::TooLarge);
        }
        result?;
        if prefix == len && len == old.len() {
            return Some(PreparedEdit::Unchanged);
        }
        let prefix = old.floor_char_boundary(prefix);
        let mut output = Vec::new();
        let mut suffix = 0;
        let mut offset = 0;
        stream(&mut |part| {
            let bytes = part.as_bytes();
            let start = prefix.saturating_sub(offset).min(part.len());
            let take = (LIMIT - output.len()).min(part.len() - start);
            output.extend_from_slice(&bytes[start..start + take]);
            offset += part.len();
            let end = old.len().saturating_sub(len - offset);
            let same = common_bytes(&old.as_bytes()[..end], bytes, true);
            suffix = if same == part.len() {
                suffix + same
            } else {
                same
            };
            Some(())
        })?;
        let suffix = suffix.min(old.len() - prefix).min(len - prefix);
        let end = old.ceil_char_boundary(old.len() - suffix);
        let inserted = len - prefix - (old.len() - end);
        if inserted + (end - prefix) > LIMIT {
            return Some(PreparedEdit::TooLarge);
        }
        output.truncate(inserted);
        let output = String::from_utf8(output).expect("trimmed at scalar boundaries");
        Some(PreparedEdit::Change {
            bytes: range.start + prefix..range.start + end,
            trailing_chars: selected.map_or(0, |_| old[end..].chars().count()),
            output,
        })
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
    fn prepared_edit_matches_regex_order_and_scalar_boundaries() {
        let cancel = AtomicBool::new(false);
        for (query, text, template) in [
            ("a*", "éa界a", "x"),
            ("(?P<item>a)?b", "ab b", "$$:${item}:$0:$1:$unknown"),
            ("(é)", "éé", "ĩ"),
            ("(é)", "éé", "ê"),
            ("x", "abcxabc", ""),
            ("^|$", "界", "é"),
            ("a", "aa", "$$1${broken$1"),
        ] {
            let pattern = compile(query, true, false, true);
            let expected = pattern.replace_all(text, template, &cancel).unwrap();
            let edit = pattern.prepare_edit(text, None, template, &cancel).unwrap();
            let mut actual = text.to_owned();
            match edit {
                PreparedEdit::Change { bytes, output, .. } => actual.replace_range(bytes, &output),
                PreparedEdit::Unchanged => assert_eq!(expected, text),
                PreparedEdit::TooLarge => panic!("small edit rejected"),
            }
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn a_cancelled_search_or_replacement_gives_no_result() {
        let pattern = compile("a", true, false, false);
        let cancel = AtomicBool::new(true);
        assert!(pattern.index("aba", &cancel).is_none());
        assert!(pattern.prepare_edit("aba", None, "z", &cancel).is_none());
        assert!(pattern.replace_all("aba", "z", &cancel).is_none());
    }
}
