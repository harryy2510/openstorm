//! Turns "old text, new text" into a short list of replacements, so a formatted buffer keeps
//! its caret and undo history outside the lines that changed.
//!
//! The diff is a patience diff on lines: equal lines at both ends are dropped, lines that are
//! unique on both sides and keep their order anchor the rest, and each gap between anchors is
//! solved the same way. A gap with no unique line becomes one replacement. Cost is linear in
//! the number of lines, with no table that grows with the product of the two sides. Each
//! replacement is then cut down to the bytes that differ.

use std::collections::HashMap;
use std::ops::Range;

/// Replace `start..end` (byte offsets in the old text) with `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Applies edits as `minimal_edits` returns them: sorted by `start`, not overlapping, every
/// offset on a char boundary of `text`.
pub fn apply_edits(text: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for edit in edits {
        out.push_str(&text[at..edit.start]);
        out.push_str(&edit.text);
        at = edit.end;
    }
    out.push_str(&text[at..]);
    out
}

/// The edits that turn `old` into `new`. Empty when the texts are equal.
pub fn minimal_edits(old: &str, new: &str) -> Vec<Edit> {
    if old == new {
        return Vec::new();
    }
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let old_starts = line_starts(&old_lines);
    let new_starts = line_starts(&new_lines);

    let mut edits = Vec::new();
    for hunk in diff_lines(&old_lines, &new_lines) {
        let old_range = old_starts[hunk.old.start]..old_starts[hunk.old.end];
        let new_range = new_starts[hunk.new.start]..new_starts[hunk.new.end];
        if let Some(edit) = tighten(old, new, old_range, new_range) {
            edits.push(edit);
        }
    }
    edits
}

/// Byte offset of every line start, and the total length as the last entry.
fn line_starts(lines: &[&str]) -> Vec<usize> {
    let mut starts = Vec::with_capacity(lines.len() + 1);
    let mut at = 0;
    starts.push(0);
    for line in lines {
        at += line.len();
        starts.push(at);
    }
    starts
}

/// A run of old lines replaced by a run of new lines, as line indexes.
struct Hunk {
    old: Range<usize>,
    new: Range<usize>,
}

fn diff_lines(old: &[&str], new: &[&str]) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    // Pending (old range, new range) pairs. Segments are pushed in reverse so they pop in
    // order, which keeps the hunks sorted without a final sort.
    let mut work = vec![(0..old.len(), 0..new.len())];
    while let Some((mut o, mut n)) = work.pop() {
        while o.start < o.end && n.start < n.end && old[o.start] == new[n.start] {
            o.start += 1;
            n.start += 1;
        }
        while o.start < o.end && n.start < n.end && old[o.end - 1] == new[n.end - 1] {
            o.end -= 1;
            n.end -= 1;
        }
        if o.is_empty() && n.is_empty() {
            continue;
        }
        if o.is_empty() || n.is_empty() {
            hunks.push(Hunk { old: o, new: n });
            continue;
        }
        let anchors = unique_anchors(&old[o.clone()], &new[n.clone()]);
        if anchors.is_empty() {
            hunks.push(Hunk { old: o, new: n });
            continue;
        }
        let mut segments = Vec::with_capacity(anchors.len() + 1);
        let (mut old_at, mut new_at) = (o.start, n.start);
        for (i, j) in anchors {
            let (old_anchor, new_anchor) = (o.start + i, n.start + j);
            segments.push((old_at..old_anchor, new_at..new_anchor));
            old_at = old_anchor + 1;
            new_at = new_anchor + 1;
        }
        segments.push((old_at..o.end, new_at..n.end));
        work.extend(segments.into_iter().rev());
    }
    hunks
}

/// Pairs `(old index, new index)` of lines that occur once on each side, in the longest run
/// that keeps the same order on both sides.
fn unique_anchors(old: &[&str], new: &[&str]) -> Vec<(usize, usize)> {
    let mut old_counts: HashMap<&str, (u32, usize)> = HashMap::new();
    for (i, &line) in old.iter().enumerate() {
        old_counts.entry(line).or_insert((0, i)).0 += 1;
    }
    let mut new_counts: HashMap<&str, u32> = HashMap::new();
    for &line in new {
        *new_counts.entry(line).or_insert(0) += 1;
    }

    // (old index, new index), sorted by new index.
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (j, &line) in new.iter().enumerate() {
        if new_counts.get(line) != Some(&1) {
            continue;
        }
        if let Some(&(1, i)) = old_counts.get(line) {
            pairs.push((i, j));
        }
    }

    // Longest increasing run of old indexes.
    let mut tails: Vec<usize> = Vec::new();
    let mut previous: Vec<Option<usize>> = vec![None; pairs.len()];
    for (k, &(old_index, _)) in pairs.iter().enumerate() {
        let at = tails.partition_point(|&t| pairs[t].0 < old_index);
        if at > 0 {
            previous[k] = Some(tails[at - 1]);
        }
        if at == tails.len() {
            tails.push(k);
        } else {
            tails[at] = k;
        }
    }
    let mut run = Vec::with_capacity(tails.len());
    let mut current = tails.last().copied();
    while let Some(k) = current {
        run.push(pairs[k]);
        current = previous[k];
    }
    run.reverse();
    run
}

/// Cuts the shared start and end off one replacement, on char boundaries.
pub(crate) fn tighten(
    old: &str,
    new: &str,
    old_range: Range<usize>,
    new_range: Range<usize>,
) -> Option<Edit> {
    let a = &old[old_range.clone()];
    let b = &new[new_range];
    let prefix = common_prefix(a, b);
    let suffix = common_suffix(&a[prefix..], &b[prefix..]);
    let start = old_range.start + prefix;
    let end = old_range.end - suffix;
    let text = &b[prefix..b.len() - suffix];
    if start == end && text.is_empty() {
        return None;
    }
    Some(Edit {
        start,
        end,
        text: text.to_string(),
    })
}

fn common_prefix(a: &str, b: &str) -> usize {
    let mut len = 0;
    for (x, y) in a.chars().zip(b.chars()) {
        if x != y {
            break;
        }
        len += x.len_utf8();
    }
    len
}

fn common_suffix(a: &str, b: &str) -> usize {
    let mut len = 0;
    for (x, y) in a.chars().rev().zip(b.chars().rev()) {
        if x != y {
            break;
        }
        len += x.len_utf8();
    }
    len
}
