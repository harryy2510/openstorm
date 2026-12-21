use std::fmt;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use grep_matcher::{Captures, LineTerminator, Matcher};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkFinish, SinkMatch};
use ignore::overrides::{Override, OverrideBuilder};

use crate::Cancel;
use crate::index::Snapshot;

#[cfg(test)]
mod cancellation;
#[cfg(test)]
use cancellation::{Event, observe};

/// Files larger than this are skipped (SPEC: large-file mode).
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const SMALL_FILE_BYTES: usize = 8 * 1024;
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const DEFAULT_PREVIEW_WIDTH: usize = 120;
const DEFAULT_MAX_RESULTS: usize = 10_000;
const MAX_REPLACEMENT_BYTES: usize = 32 * 1024 * 1024;

/// What to look for and where.
#[derive(Clone, Debug)]
pub struct FindOptions {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    /// False searches for the query as plain text.
    pub regex: bool,
    /// Comma or space separated globs such as `*.ts, !*.test.ts`. A glob
    /// starting with `!` excludes. Empty means every file in the list.
    pub file_mask: String,
    /// The most characters a preview line may have.
    pub preview_width: usize,
    /// Files above this size are skipped.
    pub max_file_bytes: u64,
    /// The search stops after this many hits (or edits).
    pub max_results: usize,
}

impl FindOptions {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            case_sensitive: false,
            whole_word: false,
            regex: false,
            file_mask: String::new(),
            preview_width: DEFAULT_PREVIEW_WIDTH,
            max_file_bytes: MAX_FILE_BYTES,
            max_results: DEFAULT_MAX_RESULTS,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FindError {
    EmptyQuery,
    /// The regex did not compile, or the plain text could not be searched.
    Pattern(String),
    /// A glob in the file mask did not parse.
    Mask(String),
    /// A preview would retain too much replacement text.
    ReplacementTooLarge,
}

impl fmt::Display for FindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FindError::EmptyQuery => write!(f, "the search text is empty"),
            FindError::Pattern(message) => write!(f, "invalid search pattern: {message}"),
            FindError::Mask(message) => write!(f, "invalid file mask: {message}"),
            FindError::ReplacementTooLarge => write!(
                f,
                "Replacement text exceeds 32 MB. Narrow the search and preview again."
            ),
        }
    }
}

impl std::error::Error for FindError {}

/// One match. The preview is clipped to the visible width around the match,
/// so a 5 MB line costs a few hundred bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// 1-based line number.
    pub line: u64,
    /// 1-based column in characters.
    pub column: usize,
    pub preview: String,
    /// The matched text inside `preview`, as byte offsets.
    pub highlight: Range<usize>,
}

/// All hits of one file, in line order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub hits: Vec<Hit>,
}

/// One replacement inside one line. Offsets are bytes inside the line, not
/// counting its line break.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// 1-based line number.
    pub line: u64,
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

/// The edits of one file. The app applies them as one undo step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdits {
    pub path: PathBuf,
    pub edits: Vec<Edit>,
    source: u64,
}

/// A replacement range in character offsets, suitable for an editor buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextReplacement {
    pub range: Range<usize>,
    pub replacement: String,
}

impl FileEdits {
    /// Resolve every edit against the same source the search saw. A changed
    /// file or an invalid range rejects the whole file before it is edited.
    pub fn into_text_replacements(self, source: &str) -> Option<Vec<TextReplacement>> {
        if self.source != source_fingerprint(source) {
            return None;
        }
        let mut edits = self.edits.into_iter().peekable();
        let mut replacements = Vec::new();
        let mut line_start = 0;
        for (index, line) in editor_lines(source).enumerate() {
            let number = index as u64 + 1;
            let body = line_body(line);
            let mut last_byte = 0;
            let mut last_char = line_start;
            while let Some(edit) = edits.next_if(|edit| edit.line <= number) {
                if edit.line != number || edit.start < last_byte || edit.start > edit.end {
                    return None;
                }
                let before = body.get(last_byte..edit.start)?;
                let matched = body.get(edit.start..edit.end)?;
                let start = last_char + before.chars().count();
                let end = start + matched.chars().count();
                last_byte = edit.end;
                last_char = end;
                if matched != edit.replacement {
                    replacements.push(TextReplacement {
                        range: start..end,
                        replacement: edit.replacement,
                    });
                }
            }
            if edits.peek().is_none() {
                break;
            }
            line_start = last_char + line[last_byte..].chars().count();
        }
        edits.peek().is_none().then_some(replacements)
    }
}

fn source_fingerprint(source: &str) -> u64 {
    #[cfg(test)]
    observe(Event::Fingerprint);
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(io::Error::other("find cancelled"));
    }
    Ok(())
}

struct SnapshotReader<'a, R> {
    file: R,
    cancel: &'a Cancel,
}

impl<R: Read> Read for SnapshotReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check_cancel(self.cancel)?;
        self.file.read(buf)
    }
}

/// Read one bounded UTF-8 snapshot so the search and fingerprint use identical bytes.
fn read_replace_source(path: &Path, limit: u64, cancel: &Cancel) -> io::Result<String> {
    #[cfg(test)]
    observe(Event::Open);
    let file = fs::File::open(path)?.take(limit.saturating_add(1));
    #[cfg(test)]
    let file = cancellation::opened(file);
    check_cancel(cancel)?;
    let mut source = String::new();
    #[cfg(test)]
    observe(Event::ReadSource);
    SnapshotReader { file, cancel }.read_to_string(&mut source)?;
    check_cancel(cancel)?;
    if u64::try_from(source.len()).unwrap_or(u64::MAX) > limit {
        return Err(io::Error::other("replace source exceeds the size limit"));
    }
    if source.starts_with('\u{feff}') {
        source.drain(..'\u{feff}'.len_utf8());
    }
    Ok(source)
}

// Keep each original ending in the slice for character offsets and round trips.
fn editor_lines(mut text: &str) -> impl Iterator<Item = &str> {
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

fn line_body(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindSummary {
    pub files_searched: usize,
    /// Binary files, files over the size limit and files that could not be
    /// read.
    pub files_skipped: usize,
    pub total_results: usize,
    /// The search stopped at `max_results`.
    pub truncated: bool,
    pub cancelled: bool,
}

/// Attempts include failures. A zero ordinal means no attempts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct IoCost {
    pub count: usize,
    pub total: Duration,
    pub max: Duration,
    pub first_max_visit: usize,
}

impl IoCost {
    fn record(&mut self, visit: usize, cost: Duration) {
        if self.count == 0 || cost > self.max {
            self.max = cost;
            self.first_max_visit = visit;
        }
        self.count += 1;
        self.total += cost;
    }
}

/// Aggregate diagnostic costs for one traversal. Streaming interleaves reads
/// with matching, so its time is separate from both open/read and slice time.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FindStages {
    /// Entries admitted by the file mask, including failed metadata lookups.
    pub visited: usize,
    pub bytes_read: u64,
    pub streams: usize,
    pub metadata: Duration,
    pub open_read: Duration,
    pub open: IoCost,
    pub initial_read: IoCost,
    pub eof_check: IoCost,
    pub slice_match: Duration,
    pub mixed_stream: Duration,
}

#[derive(Default)]
struct Probe<'a> {
    stages: Option<&'a mut FindStages>,
}

#[cfg(test)]
thread_local! {
    static CLOCK_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn diagnostic_now() -> Instant {
    #[cfg(test)]
    {
        // Each successive interval lasts 501 ns longer.
        thread_local! {
            static EPOCH: Instant = Instant::now();
        }
        let n = CLOCK_READS.get();
        CLOCK_READS.set(n + 1);
        EPOCH.with(|epoch| *epoch + Duration::from_nanos(501 * n * (n + 1) / 2))
    }
    #[cfg(not(test))]
    Instant::now()
}

impl Probe<'_> {
    fn time<T>(
        &mut self,
        work: impl FnOnce() -> T,
        record: impl FnOnce(&mut FindStages, Duration),
    ) -> T {
        let Some(stages) = &mut self.stages else {
            return work();
        };
        let start = diagnostic_now();
        let result = work();
        record(stages, diagnostic_now() - start);
        result
    }

    fn search<R: Read>(
        &mut self,
        open: impl FnOnce() -> io::Result<R>,
        len: u64,
        limit: u64,
        small: &mut [u8],
        searcher: &mut Searcher,
        sink: &mut Collector<'_>,
    ) -> io::Result<()> {
        #[cfg(test)]
        observe(Event::Open);
        let mut file = self.time(open, |s, cost| {
            s.open.record(s.visited, cost);
            s.open_read += cost;
        })?;
        #[cfg(test)]
        let mut file = cancellation::opened(&mut file);
        check_cancel(sink.cancel)?;
        let mut n = 0;
        if len <= SMALL_FILE_BYTES as u64 {
            #[cfg(test)]
            observe(Event::ReadSource);
            // Request only the expected bytes plus one for growth.
            n = loop {
                let result = self.time(
                    || file.read(&mut small[..=len as usize]),
                    |s, cost| {
                        s.initial_read.record(s.visited, cost);
                        s.open_read += cost;
                    },
                );
                match result {
                    Ok(size) => break size,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
                check_cancel(sink.cancel)?;
            };
            if let Some(s) = &mut self.stages {
                s.bytes_read += n as u64;
            }
            check_cancel(sink.cancel)?;
            // A short read can equal stale metadata. Check EOF in the
            // spare byte and keep any lookahead for stream replay.
            if n != 0 && n as u64 == len {
                #[cfg(test)]
                observe(Event::Lookahead);
                let extra = loop {
                    let result = self.time(
                        || file.read(&mut small[n..=n]),
                        |s, cost| {
                            s.eof_check.record(s.visited, cost);
                            s.open_read += cost;
                        },
                    );
                    match result {
                        Ok(size) => break size,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e),
                    }
                    check_cancel(sink.cancel)?;
                };
                if let Some(s) = &mut self.stages {
                    s.bytes_read += extra as u64;
                }
                check_cancel(sink.cancel)?;
                n += extra;
            }
        }
        let matcher = sink.matcher;
        if n as u64 == len {
            return self.time(
                || {
                    #[cfg(test)]
                    observe(Event::Slice);
                    normalize_cr(&mut small[..n], None);
                    searcher.search_slice(matcher, without_bom(&small[..n]), sink)
                },
                |s, cost| s.slice_match += cost,
            );
        }
        #[cfg(test)]
        observe(Event::Stream);
        // Count and limit raw bytes below replay. The searcher only sees
        // editor text, even when a short read splits the mark.
        let search = |tail: &mut dyn Read| {
            let remaining = limit
                .checked_sub(n as u64)
                .ok_or_else(|| io::Error::other("find source exceeds the size limit"))?;
            let mut tail = tail.take(remaining);
            let bytes = stream_prefix(small, n, &mut tail, sink.cancel)?;
            let reader = EditorReader {
                inner: bytes.chain(tail),
                pending: None,
                cancel: sink.cancel,
            };
            searcher.search_reader(matcher, reader, sink)
        };
        if self.stages.is_none() {
            return search(&mut file);
        }
        let mut tail = Counted { file, bytes: 0 };
        let run = || search(&mut tail);
        let result = self.time(run, |s, cost| {
            s.streams += 1;
            s.mixed_stream += cost;
        });
        if let Some(s) = &mut self.stages {
            s.bytes_read += tail.bytes;
        }
        result
    }
}

// grep's CRLF mode recognizes LF and CRLF. Substitute only lone CR in
// the matching view so every original byte still occupies one position.
fn normalize_cr(bytes: &mut [u8], next: Option<u8>) {
    if !bytes.contains(&b'\r') {
        return;
    }
    let mut following = next;
    for byte in bytes.iter_mut().rev() {
        let original = *byte;
        if original == b'\r' && following != Some(b'\n') {
            *byte = b'\n';
        }
        following = Some(original);
    }
}

struct EditorReader<'a, R> {
    inner: R,
    pending: Option<u8>,
    cancel: &'a Cancel,
}

impl<R: Read> Read for EditorReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("find cancelled"));
        }
        let prefix = if let Some(byte) = self.pending {
            buf[0] = byte;
            1
        } else {
            0
        };
        let n = prefix + self.inner.read(&mut buf[prefix..])?;
        self.pending = None;
        // A CR at the end of a read might belong to the next LF. Look
        // ahead below grep, but above the raw byte limit and counters.
        if buf[..n].last() == Some(&b'\r') {
            let mut next = [0];
            loop {
                if self.cancel.is_cancelled() {
                    return Err(io::Error::other("find cancelled"));
                }
                match self.inner.read(&mut next) {
                    Ok(0) => break,
                    Ok(_) => {
                        self.pending = Some(next[0]);
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        normalize_cr(&mut buf[..n], self.pending);
        Ok(n)
    }
}

fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes)
}

// Reuse the initial buffer for large files too. Only a possible BOM needs
// more input before we can hand the prefix to grep-searcher.
fn stream_prefix<'a>(
    small: &'a mut [u8],
    mut n: usize,
    tail: &mut impl Read,
    cancel: &Cancel,
) -> io::Result<&'a [u8]> {
    while n < UTF8_BOM.len() && UTF8_BOM.starts_with(&small[..n]) {
        if cancel.is_cancelled() {
            return Err(io::Error::other("find cancelled"));
        }
        match tail.read(&mut small[n..]) {
            Ok(0) => break,
            Ok(read) => n += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(without_bom(&small[..n]))
}

struct Counted<R> {
    file: R,
    bytes: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buffer)?;
        self.bytes += n as u64;
        Ok(n)
    }
}

/// Searches the files of `files` (paths relative to `root`) and calls
/// `on_file` for each file that has hits, as soon as it is searched. Files
/// are visited in list order. Cancellation discards the file in progress and
/// keeps all files already delivered. Run it on the background executor.
pub fn find_in_files(
    root: &Path,
    files: &Snapshot,
    options: &FindOptions,
    cancel: &Cancel,
    on_file: impl FnMut(FileHits),
) -> Result<FindSummary, FindError> {
    find(root, files, options, cancel, on_file, Probe::default())
}

/// Same traversal and callback as [find_in_files], with aggregate stage costs.
pub fn find_in_files_with_stages(
    root: &Path,
    files: &Snapshot,
    options: &FindOptions,
    cancel: &Cancel,
    on_file: impl FnMut(FileHits),
) -> Result<(FindSummary, FindStages), FindError> {
    let mut stages = FindStages::default();
    let probe = Probe {
        stages: Some(&mut stages),
    };
    let summary = find(root, files, options, cancel, on_file, probe)?;
    Ok((summary, stages))
}

fn find(
    root: &Path,
    files: &Snapshot,
    options: &FindOptions,
    cancel: &Cancel,
    mut on_file: impl FnMut(FileHits),
    probe: Probe<'_>,
) -> Result<FindSummary, FindError> {
    run(
        root,
        files,
        options,
        None,
        cancel,
        probe,
        &mut |found: FileResult| {
            on_file(FileHits {
                path: found.path,
                hits: found.hits,
            });
        },
    )
}

/// Like `find_in_files`, but returns the edits that replace each match with
/// `replacement`. In regex mode `$1` and `${name}` refer to capture groups;
/// in plain mode the replacement is used as typed. Nothing is written to
/// disk: the app applies each `FileEdits` to its buffer, so every file is
/// one undo step.
pub fn replace_in_files(
    root: &Path,
    files: &Snapshot,
    options: &FindOptions,
    replacement: &str,
    cancel: &Cancel,
    mut on_file: impl FnMut(FileEdits),
) -> Result<FindSummary, FindError> {
    run(
        root,
        files,
        options,
        Some(replacement),
        cancel,
        Probe::default(),
        &mut |found: FileResult| {
            on_file(FileEdits {
                path: found.path,
                edits: found.edits,
                source: found.source,
            });
        },
    )
}

/// Applies edits in ascending line and byte order, preserving each line ending.
pub fn apply_edits(text: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut edits = edits.iter().peekable();
    for (index, line) in editor_lines(text).enumerate() {
        let number = index as u64 + 1;
        let (body, eol) = line.split_at(line_body(line).len());
        let mut cursor = 0;
        while let Some(edit) = edits.next_if(|edit| edit.line <= number) {
            if edit.line != number
                || edit.start < cursor
                || edit.start > edit.end
                || !body.is_char_boundary(edit.start)
                || !body.is_char_boundary(edit.end)
            {
                continue;
            }
            out.push_str(&body[cursor..edit.start]);
            out.push_str(&edit.replacement);
            cursor = edit.end;
        }
        out.push_str(&body[cursor..]);
        out.push_str(eol);
    }
    out
}

struct FileResult {
    path: PathBuf,
    hits: Vec<Hit>,
    edits: Vec<Edit>,
    source: u64,
}

fn run(
    root: &Path,
    files: &Snapshot,
    options: &FindOptions,
    replacement: Option<&str>,
    cancel: &Cancel,
    mut probe: Probe<'_>,
    on_file: &mut dyn FnMut(FileResult),
) -> Result<FindSummary, FindError> {
    if options.query.is_empty() {
        return Err(FindError::EmptyQuery);
    }
    let matcher = build_matcher(options)?;
    let mask = build_mask(root, &options.file_mask)?;
    let mut searcher = build_searcher(options);

    let limit = options.max_results.max(1);
    let mut remaining_replacement_bytes = MAX_REPLACEMENT_BYTES;
    let capture_budget = replacement.filter(|_| options.regex).map_or(0, |text| {
        text.as_bytes().iter().filter(|&&byte| byte == b'$').count()
    });
    let mut summary = FindSummary::default();
    let mut path = PathBuf::new();
    // One extra byte catches a file growing at the small-file boundary.
    let mut small = [0; SMALL_FILE_BYTES + 1];
    for entry in files.iter() {
        if cancel.is_cancelled() {
            break;
        }
        if !mask_allows(mask.as_ref(), entry.relative_path()) {
            continue;
        }
        path.clear();
        path.push(root);
        path.push(entry.relative_path());
        let metadata = probe.time(
            || fs::metadata(&path),
            |s, cost| {
                s.visited += 1;
                s.metadata += cost;
            },
        );
        #[cfg(test)]
        if let Ok(meta) = &metadata {
            observe(Event::Metadata(meta.len()));
        }
        if cancel.is_cancelled() {
            break;
        }
        let len = match metadata {
            Ok(meta) if meta.is_file() && meta.len() <= options.max_file_bytes => meta.len(),
            _ => {
                summary.files_skipped += 1;
                continue;
            }
        };
        let remaining = limit - summary.total_results;
        let mut sink = Collector {
            matcher: &matcher,
            cancel,
            replacement,
            regex: options.regex,
            capture_budget,
            remaining_replacement_bytes,
            replacement_too_large: false,
            preview_width: options.preview_width,
            cap: remaining,
            hits: Vec::new(),
            edits: Vec::new(),
            binary: false,
            cancelled: false,
        };
        let mut source = 0;
        let search = if replacement.is_some() {
            read_replace_source(&path, options.max_file_bytes, cancel).and_then(|text| {
                #[cfg(test)]
                observe(Event::Slice);
                if text.as_bytes().contains(&b'\r') {
                    // Fingerprint the original before reusing its allocation.
                    source = source_fingerprint(&text);
                    let mut bytes = text.into_bytes();
                    normalize_cr(&mut bytes, None);
                    searcher.search_slice(&matcher, &bytes, &mut sink)?;
                } else {
                    searcher.search_slice(&matcher, text.as_bytes(), &mut sink)?;
                    if !sink.edits.is_empty() && !cancel.is_cancelled() {
                        source = source_fingerprint(&text);
                    }
                }
                Ok(())
            })
        } else {
            probe.search(
                || fs::File::open(&path),
                len,
                options.max_file_bytes,
                &mut small,
                &mut searcher,
                &mut sink,
            )
        };
        #[cfg(test)]
        if search.is_ok() && !sink.cancelled {
            observe(Event::Collected(sink.hits.len() + sink.edits.len()));
        }
        if cancel.is_cancelled() {
            break;
        }
        if sink.replacement_too_large {
            return Err(FindError::ReplacementTooLarge);
        }
        if search.is_err() {
            summary.files_skipped += 1;
            continue;
        }
        if sink.binary {
            summary.files_skipped += 1;
            continue;
        }
        summary.files_searched += 1;
        let found = sink.hits.len() + sink.edits.len();
        if found == 0 {
            continue;
        }
        remaining_replacement_bytes = sink.remaining_replacement_bytes;
        summary.total_results += found;
        on_file(FileResult {
            path: std::mem::take(&mut path),
            hits: sink.hits,
            edits: sink.edits,
            source,
        });
        if summary.total_results >= limit {
            summary.truncated = true;
            break;
        }
    }
    // The last callback can cancel even when the result cap ends the walk.
    summary.cancelled = cancel.is_cancelled();
    Ok(summary)
}

fn build_searcher(options: &FindOptions) -> Searcher {
    let mut builder = SearcherBuilder::new();
    builder
        .line_number(true)
        .line_terminator(LineTerminator::crlf())
        // Binary files are skipped whole: the sink drops a file's hits when
        // the searcher reports binary data.
        .binary_detection(BinaryDetection::quit(0))
        // The input has already lost one UTF-8 BOM. Never decode a second.
        .bom_sniffing(false)
        .max_bytes(Some(options.max_file_bytes));
    builder.build()
}

fn build_matcher(options: &FindOptions) -> Result<RegexMatcher, FindError> {
    let mut builder = RegexMatcherBuilder::new();
    builder
        .case_insensitive(!options.case_sensitive)
        .word(options.whole_word)
        .fixed_strings(!options.regex)
        // Match line anchors before both LF and CRLF. With input anchors,
        // grep's CRLF line check leaves a bare LF attached to the body.
        .multi_line(true)
        .crlf(true);
    builder
        .build(&options.query)
        .map_err(|error| FindError::Pattern(error.to_string()))
}

fn build_mask(root: &Path, mask: &str) -> Result<Option<Override>, FindError> {
    let globs: Vec<&str> = mask
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|glob| !glob.is_empty())
        .collect();
    if globs.is_empty() {
        return Ok(None);
    }
    let mut builder = OverrideBuilder::new(root);
    for glob in globs {
        builder
            .add(glob)
            .map_err(|error| FindError::Mask(error.to_string()))?;
    }
    builder
        .build()
        .map(Some)
        .map_err(|error| FindError::Mask(error.to_string()))
}

/// With whitelist globs only the matching files pass, and a `!` glob drops
/// the files it matches (`Override::matched` returns Ignore for both).
fn mask_allows(mask: Option<&Override>, relative: &Path) -> bool {
    mask.is_none_or(|mask| !mask.matched(relative, false).is_ignore())
}

/// Collects the hits or edits of one file.
struct Collector<'a> {
    matcher: &'a RegexMatcher,
    cancel: &'a Cancel,
    replacement: Option<&'a str>,
    regex: bool,
    capture_budget: usize,
    remaining_replacement_bytes: usize,
    replacement_too_large: bool,
    preview_width: usize,
    cap: usize,
    hits: Vec<Hit>,
    edits: Vec<Edit>,
    binary: bool,
    cancelled: bool,
}

impl Collector<'_> {
    fn collect_hits(&mut self, line: u64, bytes: &[u8]) -> io::Result<bool> {
        let matcher = self.matcher;
        let cap = self.cap;
        let width = self.preview_width;
        let hits = &mut self.hits;
        let mut last_byte = 0;
        let mut last_column = 1;
        matcher
            .find_iter(bytes, |found| {
                if self.cancel.is_cancelled() {
                    self.cancelled = true;
                    return false;
                }
                let column = last_column + count_chars(&bytes[last_byte..found.start()]);
                last_byte = found.start();
                last_column = column;
                let (preview, highlight) = clip_preview(bytes, found.start(), found.end(), width);
                #[cfg(test)]
                observe(Event::Preview(hits.len() + 1));
                hits.push(Hit {
                    line,
                    column,
                    preview,
                    highlight,
                });
                hits.len() < cap
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(!self.cancelled && self.hits.len() < cap)
    }

    fn collect_edits(&mut self, line: u64, bytes: &[u8], replacement: &str) -> io::Result<bool> {
        let matcher = self.matcher;
        let cap = self.cap;
        let regex = self.regex;
        let edits = &mut self.edits;
        let remaining = &mut self.remaining_replacement_bytes;
        let too_large = &mut self.replacement_too_large;
        let mut captures = matcher
            .new_captures()
            .map_err(|error| io::Error::other(error.to_string()))?;
        matcher
            .captures_iter(bytes, &mut captures, |captures| {
                if self.cancel.is_cancelled() {
                    self.cancelled = true;
                    return false;
                }
                let Some(found) = captures.get(0) else {
                    return true;
                };
                // Each capture lies within the complete match. Bound expansion
                // before interpolation allocates its output.
                let largest_expansion = replacement.len().saturating_add(
                    self.capture_budget
                        .saturating_mul(found.end() - found.start()),
                );
                if largest_expansion > *remaining {
                    *too_large = true;
                    return false;
                }
                let mut expanded = Vec::new();
                if regex {
                    captures.interpolate(
                        |name| matcher.capture_index(name),
                        bytes,
                        replacement.as_bytes(),
                        &mut expanded,
                    );
                    #[cfg(test)]
                    observe(Event::Interpolate(edits.len() + 1));
                } else {
                    expanded.extend_from_slice(replacement.as_bytes());
                }
                let replacement = String::from_utf8_lossy(&expanded).into_owned();
                let Some(bytes) = remaining.checked_sub(replacement.len()) else {
                    *too_large = true;
                    return false;
                };
                *remaining = bytes;
                edits.push(Edit {
                    line,
                    start: found.start(),
                    end: found.end(),
                    replacement,
                });
                edits.len() < cap
            })
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(!self.cancelled && !self.replacement_too_large && self.edits.len() < cap)
    }
}

impl Sink for Collector<'_> {
    type Error = io::Error;

    fn matched(&mut self, _searcher: &Searcher, found: &SinkMatch<'_>) -> Result<bool, io::Error> {
        if self.cancel.is_cancelled() {
            self.cancelled = true;
            return Ok(false);
        }
        let line = found.line_number().unwrap_or(0);
        let bytes = trim_line_break(found.bytes());
        match self.replacement {
            Some(replacement) => self.collect_edits(line, bytes, replacement),
            None => self.collect_hits(line, bytes),
        }
    }

    fn binary_data(&mut self, _searcher: &Searcher, _offset: u64) -> Result<bool, io::Error> {
        self.binary = true;
        Ok(false)
    }

    fn finish(&mut self, _searcher: &Searcher, finish: &SinkFinish) -> Result<(), io::Error> {
        if finish.binary_byte_offset().is_some() {
            self.binary = true;
        }
        Ok(())
    }
}

fn trim_line_break(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n")
        .map_or(line, |body| body.strip_suffix(b"\r").unwrap_or(body))
}

/// Characters in a byte run: everything except UTF-8 continuation bytes.
fn count_chars(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| (**byte & 0xC0) != 0x80).count()
}

/// Cuts a window of at most `width` characters around the match
/// `start..end` of `line` and returns it with the match's byte range inside
/// the window. Only bytes near the match are read, so the cost does not grow
/// with the line. Invalid UTF-8 becomes U+FFFD.
fn clip_preview(line: &[u8], start: usize, end: usize, width: usize) -> (String, Range<usize>) {
    let width = width.max(1);
    // A character is at most 4 bytes, so this many bytes cover `width` chars.
    let reach = width.saturating_mul(4);

    let matched_end = end.min(start.saturating_add(reach));
    let matched: String = String::from_utf8_lossy(&line[start..matched_end])
        .chars()
        .take(width)
        .collect();
    let room = width - matched.chars().count();

    let before_from = start.saturating_sub(reach);
    let before_text = String::from_utf8_lossy(&line[before_from..start]);
    let before_room = room / 3;
    let before_chars = before_text.chars().count();
    let before: String = before_text
        .chars()
        .skip(before_chars.saturating_sub(before_room))
        .collect();

    let after_room = room - before.chars().count();
    let after_to = end.saturating_add(reach).min(line.len());
    let after: String = String::from_utf8_lossy(&line[end..after_to])
        .chars()
        .take(after_room)
        .collect();

    let highlight = before.len()..before.len() + matched.len();
    (format!("{before}{matched}{after}"), highlight)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::scan;
    use crate::testutil::TempDir;

    fn files_of(dir: &TempDir) -> Snapshot {
        scan(dir.path(), &Cancel::new()).unwrap().snapshot()
    }

    fn find(dir: &TempDir, options: &FindOptions) -> Vec<FileHits> {
        let mut found = Vec::new();
        find_in_files(
            dir.path(),
            &files_of(dir),
            options,
            &Cancel::new(),
            |file| found.push(file),
        )
        .unwrap();
        found
    }

    fn names(dir: &TempDir, found: &[FileHits]) -> Vec<String> {
        found
            .iter()
            .map(|file| {
                file.path
                    .strip_prefix(dir.path())
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    fn ticks(n: u64) -> Duration {
        Duration::from_nanos(501 * n)
    }

    fn cost(count: usize, total: u64, max: u64, first_max_visit: usize) -> IoCost {
        IoCost {
            count,
            total: ticks(total),
            max: ticks(max),
            first_max_visit,
        }
    }

    #[test]
    fn find_stage_costs() {
        let dir = TempDir::new("find-costs");
        dir.file("a.ts", "miss");
        dir.bytes("b.ts", b"\0xyz");
        dir.file("c.ts", &"x".repeat(SMALL_FILE_BYTES + 2));
        dir.file("d.ts", &"x".repeat(SMALL_FILE_BYTES + 1));
        let files = files_of(&dir);
        let mut options = FindOptions::new("absent");
        options.max_file_bytes = SMALL_FILE_BYTES as u64 + 1;

        CLOCK_READS.set(0);
        let cancel = Cancel::new();
        let result = find_in_files_with_stages(dir.path(), &files, &options, &cancel, |_| {});
        let (summary, stages) = result.unwrap();
        assert_eq!(summary.total_results, 0);
        assert_eq!((summary.files_searched, summary.files_skipped), (2, 2));
        // Metadata, open, initial, EOF and slice cost 1..9 and 11..19 (odd ticks).
        // Oversized metadata costs 21. The stream costs 23, 25 and 27.
        assert_eq!(
            stages,
            FindStages {
                visited: 4,
                bytes_read: SMALL_FILE_BYTES as u64 + 9,
                streams: 1,
                metadata: ticks(56),
                open_read: ticks(85),
                open: cost(3, 41, 25, 4),
                initial_read: cost(2, 20, 15, 2),
                eof_check: cost(2, 24, 17, 2),
                slice_match: ticks(28),
                mixed_stream: ticks(27),
            }
        );
        assert_eq!(CLOCK_READS.get(), 28);
    }

    fn search_reader(
        reader: impl Read,
        len: u64,
        stages: Option<&mut FindStages>,
    ) -> (io::Result<()>, Vec<Hit>) {
        search_open(|| Ok(reader), len, stages)
    }

    fn search_open<R: Read>(
        open: impl FnOnce() -> io::Result<R>,
        len: u64,
        mut stages: Option<&mut FindStages>,
    ) -> (io::Result<()>, Vec<Hit>) {
        if let Some(s) = &mut stages {
            s.visited += 1;
        }
        let options = FindOptions::new("needle");
        let matcher = build_matcher(&options).unwrap();
        let cancel = Cancel::new();
        let mut sink = Collector {
            matcher: &matcher,
            cancel: &cancel,
            replacement: None,
            regex: false,
            capture_budget: 0,
            remaining_replacement_bytes: 0,
            replacement_too_large: false,
            preview_width: 40,
            cap: 10,
            hits: Vec::new(),
            edits: Vec::new(),
            binary: false,
            cancelled: false,
        };
        CLOCK_READS.set(0);
        let result = Probe { stages }.search(
            open,
            len,
            options.max_file_bytes,
            &mut [0; SMALL_FILE_BYTES + 1],
            &mut build_searcher(&options),
            &mut sink,
        );
        (result, sink.hits)
    }

    #[test]
    fn find_stage_costs_short_read() {
        let mut stages = FindStages::default();
        let reader = b"nee".as_slice().chain(b"dle\n".as_slice());
        let (result, hits) = search_reader(reader, 7, Some(&mut stages));
        result.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].preview, "needle");
        assert_eq!((stages.bytes_read, stages.streams), (7, 1));
        assert_eq!(stages.open_read, ticks(4));
        assert_eq!(stages.slice_match, Duration::ZERO);
        assert_eq!(stages.mixed_stream, ticks(5));
    }

    fn needle(line: u64) -> Hit {
        Hit {
            line,
            column: 1,
            preview: "needle".into(),
            highlight: 0..6,
        }
    }

    fn both_modes(dir: &TempDir, options: &FindOptions) -> (Vec<Hit>, FindSummary, FindStages) {
        let root = dir.path();
        let files = files_of(dir);
        let cancel = Cancel::new();
        let mut plain = Vec::new();
        CLOCK_READS.set(0);
        let summary = find_in_files(root, &files, options, &cancel, |file| plain.push(file));
        assert_eq!(CLOCK_READS.get(), 0);
        let mut staged = Vec::new();
        let measured = find_in_files_with_stages(root, &files, options, &cancel, |file| {
            staged.push(file);
        });
        let (actual, stages) = measured.unwrap();
        assert_eq!(actual, summary.unwrap());
        assert_eq!(staged, plain);
        assert!(plain.len() <= 1);
        let hits = plain.pop().map(|file| file.hits).unwrap_or_default();
        (hits, actual, stages)
    }

    #[test]
    fn find_cr_lines() {
        let dir = TempDir::new("find-cr-lines");
        let text = "a\rλ need\r\nnext\n";
        dir.file("a.ts", text);
        for (query, column, highlight, range, expected) in [
            ("need", 3, 3..7, 4..8, "a\rλ x\r\nnext\n"),
            ("^λ", 1, 0..2, 2..3, "a\rx need\r\nnext\n"),
        ] {
            let mut options = FindOptions::new(query);
            options.regex = query == "^λ";
            let (hits, summary, stages) = both_modes(&dir, &options);
            assert_eq!(summary.total_results, 1);
            assert_eq!(stages.bytes_read, text.len() as u64);
            assert_eq!(
                hits,
                [Hit {
                    line: 2,
                    column,
                    preview: "λ need".into(),
                    highlight,
                }]
            );

            let plan = replace(&dir, &options, "x").remove(0);
            assert_eq!(apply_edits(text, &plan.edits), expected);
            let changed = "a\nλ need\r\nnext\n";
            assert!(plan.clone().into_text_replacements(changed).is_none());
            let edits = plan.into_text_replacements(text).unwrap();
            assert_eq!(edits.len(), 1);
            assert_eq!(edits[0].range, range);
            let mut chars: Vec<_> = text.chars().collect();
            chars.splice(range, edits[0].replacement.chars());
            assert_eq!(chars.into_iter().collect::<String>(), expected);
        }
    }

    #[test]
    fn find_cr_stream() {
        let raw = b"\xef\xbb\xbfmiss\r\rneedle\r\nneedle\rneedle\r";
        let cancel = Cancel::new();
        let mut reader = EditorReader {
            inner: &raw[3..],
            pending: None,
            cancel: &cancel,
        };
        let mut translated = Vec::new();
        let mut byte = [0];
        while reader.read(&mut byte).unwrap() != 0 {
            translated.push(byte[0]);
        }
        assert_eq!(translated, b"miss\n\nneedle\r\nneedle\nneedle\n");

        for end in 1..raw.len() {
            for measured in [false, true] {
                let (prefix, tail) = raw.split_at(end);
                let reader = prefix.chain(tail);
                let mut stages = FindStages::default();
                let probe = measured.then_some(&mut stages);
                let (result, hits) = search_reader(reader, raw.len() as u64, probe);
                result.unwrap();
                assert_eq!(hits, [needle(3), needle(4), needle(5)], "split at {end}");
                if measured {
                    assert_eq!(stages.bytes_read, raw.len() as u64);
                    assert_eq!((stages.open.count, stages.streams), (1, 1));
                } else {
                    assert_eq!(CLOCK_READS.get(), 0);
                }
            }
        }

        let dir = TempDir::new("find-cr-stream");
        let mut options = FindOptions::new("^needle$");
        options.regex = true;
        let small = SMALL_FILE_BYTES;
        let suffix = b"\r\rneedle\r\nneedle\r";
        let large = 5 * 1024 * 1024 + 3 + suffix.len();
        for len in [small - 1, small, small + 1, large] {
            let mut bytes = UTF8_BOM.to_vec();
            bytes.resize(len - suffix.len(), b'x');
            bytes.extend_from_slice(suffix);
            dir.bytes("a.ts", &bytes);
            let (hits, summary, stages) = both_modes(&dir, &options);
            assert_eq!(hits, [needle(3), needle(4)], "raw length {len}");
            assert_eq!(summary.total_results, 2);
            assert!(!summary.truncated);
            assert_eq!((summary.files_searched, summary.files_skipped), (1, 0));
            assert_eq!(stages.open.count, 1);
            assert_eq!(stages.bytes_read, len as u64);
            assert_eq!(stages.streams, usize::from(len > small));
        }

        dir.bytes("a.ts", b"miss\rneedle\r\0");
        let (hits, summary, _) = both_modes(&dir, &options);
        assert!(hits.is_empty());
        assert_eq!(summary.files_skipped, 1);
        dir.bytes("a.ts", raw);
        options.max_file_bytes = raw.len() as u64 - 1;
        let (hits, summary, stages) = both_modes(&dir, &options);
        assert!(hits.is_empty());
        assert_eq!(summary.files_skipped, 1);
        assert_eq!((stages.open.count, stages.bytes_read), (0, 0));
    }

    #[test]
    fn find_cr_anchors() {
        let dir = TempDir::new("find-cr-anchors");
        // End the raw stream prefix on the CR of a CRLF pair.
        let padding = "x".repeat(SMALL_FILE_BYTES + 1 - "\rneedle\r".len());
        let text = format!("{padding}\rneedle\r\nneedle\nxneedle\rneedleX\rneedle\r");
        dir.file("a.ts", &text);
        let mut options = FindOptions::new("^needle$");
        options.regex = true;
        options.max_file_bytes = text.len() as u64;
        let (hits, summary, stages) = both_modes(&dir, &options);
        assert_eq!(hits, [needle(2), needle(3), needle(6)]);
        assert_eq!(summary.total_results, 3);
        assert_eq!(stages.bytes_read, options.max_file_bytes);
        assert_eq!((stages.open.count, stages.streams), (1, 1));

        let plan = replace(&dir, &options, "x").remove(0);
        let expected = format!("{padding}\rx\r\nx\nxneedle\rneedleX\rx\r");
        assert_eq!(apply_edits(&text, &plan.edits), expected);
        let edits = plan.into_text_replacements(&text).unwrap();
        assert_eq!(edits.len(), 3);
        let mut actual = text;
        for edit in edits.into_iter().rev() {
            actual.replace_range(edit.range, &edit.replacement);
        }
        assert_eq!(actual, expected);

        options.max_results = 2;
        let (hits, summary, _) = both_modes(&dir, &options);
        assert_eq!(hits, [needle(2), needle(3)]);
        assert!(summary.truncated);
    }

    #[test]
    fn find_bom_parity() {
        let dir = TempDir::new("find-bom-parity");
        let text = "λ need\r\nλ need\r\n";
        let raw = format!("\u{feff}{text}");
        dir.file("a.ts", &raw);
        for (query, column, preview, highlight, ranges) in [
            ("^λ", 1, "λ nee", 0..2, [0..1, 8..9]),
            ("need", 3, "need", 0..4, [2..6, 10..14]),
        ] {
            let mut options = FindOptions::new(query);
            options.regex = query == "^λ";
            options.preview_width = 5;
            let (hits, summary, stages) = both_modes(&dir, &options);
            assert_eq!(summary.total_results, 2);
            assert_eq!(stages.bytes_read, raw.len() as u64);
            assert_eq!(stages.streams, 0);
            let expected = [1, 2].map(|line| Hit {
                line,
                column,
                preview: preview.into(),
                highlight: highlight.clone(),
            });
            assert_eq!(hits, expected);
            let mut plans = replace(&dir, &options, "x");
            assert_eq!(plans.len(), 1);
            let edits = plans.remove(0).into_text_replacements(text).unwrap();
            assert_eq!(
                edits,
                ranges.map(|range| TextReplacement {
                    range,
                    replacement: "x".into(),
                })
            );
        }

        let text = "\u{feff}λ\u{feff}\r\n\u{feff}end";
        dir.file("a.ts", &format!("\u{feff}{text}"));
        let options = FindOptions::new("\u{feff}");
        let (hits, _, _) = both_modes(&dir, &options);
        let positions: Vec<_> = hits.iter().map(|hit| (hit.line, hit.column)).collect();
        assert_eq!(positions, [(1, 1), (1, 3), (2, 1)]);
        assert_eq!(hits[0].preview, "\u{feff}λ\u{feff}");
        let plan = replace(&dir, &options, "x").remove(0);
        assert_eq!(apply_edits(text, &plan.edits), "xλx\r\nxend");
    }

    #[test]
    fn find_bom_stream() {
        for measured in [false, true] {
            for len in [1, 10] {
                let split = b"\xef".as_slice().chain(b"\xbb".as_slice());
                let reader = split.chain(b"\xbfneedle\n".as_slice());
                let mut stages = FindStages::default();
                let (result, hits) = search_reader(reader, len, measured.then_some(&mut stages));
                result.unwrap();
                assert_eq!(hits, [needle(1)]);
                if measured {
                    assert_eq!((stages.bytes_read, stages.streams), (10, 1));
                    assert_eq!(stages.open.count, 1);
                    assert_eq!(stages.initial_read.count, 1);
                    assert_eq!(stages.eof_check.count, usize::from(len == 1));
                } else {
                    assert_eq!(CLOCK_READS.get(), 0);
                }
            }
        }

        for raw in [b"\xef".as_slice(), b"\xef\xbb", b"\xef\xbbX", b"\xefX"] {
            let mut small = [0; 8];
            small[0] = raw[0];
            let mut tail = &raw[1..];
            let prefix = stream_prefix(&mut small, 1, &mut tail, &Cancel::new()).unwrap();
            assert_eq!(prefix, raw);
            assert_eq!(without_bom(raw), raw);
        }

        let dir = TempDir::new("find-bom-stream");
        let mut options = FindOptions::new("^needle");
        options.regex = true;
        options.preview_width = 6;
        let small = SMALL_FILE_BYTES;
        let max = MAX_FILE_BYTES as usize;
        for len in [small, small + 1, 5 * 1024 * 1024, max, max + 1] {
            let mut raw = b"\xef\xbb\xbfneedle".to_vec();
            raw.resize(len, b'x');
            dir.bytes("a.ts", &raw);
            let (hits, summary, stages) = both_modes(&dir, &options);
            if len > max {
                assert!(hits.is_empty());
                assert_eq!(summary.files_skipped, 1);
                assert_eq!((stages.open.count, stages.bytes_read), (0, 0));
                continue;
            }
            assert_eq!(hits, [needle(1)]);
            assert_eq!((summary.files_searched, summary.files_skipped), (1, 0));
            assert_eq!(stages.open.count, 1);
            assert_eq!(stages.bytes_read, len as u64);
            assert_eq!(stages.initial_read.count, usize::from(len == small));
            assert_eq!(stages.eof_check.count, usize::from(len == small));
            assert_eq!(stages.streams, usize::from(len > small));
        }

        // Stale metadata must not buy three extra bytes after removing the mark.
        let mut raw = b"\xef\xbb\xbf".to_vec();
        raw.resize(max - 3, b'x');
        raw.extend_from_slice(b"needle");
        let mut stages = FindStages::default();
        let (result, hits) = search_reader(&raw[..], MAX_FILE_BYTES, Some(&mut stages));
        result.unwrap();
        assert!(hits.is_empty());
        assert_eq!(stages.bytes_read, MAX_FILE_BYTES);

        let mut binary = b"\xef\xbb\xbfneedle\n".to_vec();
        binary.resize(200_000, b'x');
        binary.push(0);
        dir.bytes("a.ts", &binary);
        let (hits, summary, _) = both_modes(&dir, &options);
        assert!(hits.is_empty());
        assert_eq!(summary.files_skipped, 1);
    }

    #[test]
    fn find_stale_length() {
        for measured in [false, true] {
            let mut stages = FindStages::default();
            let reader = b"nee".as_slice().chain(b"dle\n".as_slice());
            let (result, hits) = search_reader(reader, 3, measured.then_some(&mut stages));
            result.unwrap();
            assert_eq!(hits, [needle(1)]);
        }
    }

    #[test]
    fn find_eof_read_sizes() {
        struct Requests<'a>(&'a [u8], Vec<usize>);

        impl Read for Requests<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.1.push(buffer.len());
                self.0.read(buffer)
            }
        }

        for measured in [false, true] {
            for len in [0, 3, 7] {
                let mut reader = Requests(b"needle\n", vec![]);
                let mut stages = FindStages::default();
                let probe = measured.then_some(&mut stages);
                let (result, hits) = search_reader(&mut reader, len, probe);
                result.unwrap();
                assert_eq!(hits, [needle(1)]);
                assert_eq!(reader.1[0], len as usize + 1);
                if len == 7 {
                    assert_eq!(reader.1, [8, 1]);
                }
                if measured {
                    assert_eq!(stages.bytes_read, 7);
                    assert_eq!(stages.streams, usize::from(len != 7));
                }
            }
        }
    }

    #[test]
    fn find_eof_boundary() {
        let len = SMALL_FILE_BYTES as u64;
        let mut prefix = vec![b'x'; SMALL_FILE_BYTES - 7];
        prefix.extend_from_slice(b"\nneedle");
        for measured in [false, true] {
            let mut stages = FindStages::default();
            let (result, hits) = search_reader(io::empty(), 0, measured.then_some(&mut stages));
            result.unwrap();
            assert!(hits.is_empty());
            assert_eq!(stages.streams, 0);

            let (result, hits) = search_reader(&prefix[..], len, measured.then_some(&mut stages));
            result.unwrap();
            assert_eq!(hits, [needle(2)]);
            assert_eq!(stages.streams, 0);

            let mut growing = vec![b'x'; SMALL_FILE_BYTES - 4];
            growing.extend_from_slice(b"\nnee");
            let tail = b"dle\nneedle\nmiss\nneedle";
            let reader = growing.as_slice().chain(tail.as_slice());
            let mut stages = FindStages::default();
            let (result, hits) = search_reader(reader, len, measured.then_some(&mut stages));
            result.unwrap();
            assert_eq!(hits, [needle(2), needle(3), needle(5)]);
            if measured {
                assert_eq!(stages.streams, 1);
                assert_eq!(stages.bytes_read, len + tail.len() as u64);
            }
        }
    }

    struct ReadFailure;

    impl Read for ReadFailure {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("lookahead failed"))
        }
    }

    #[test]
    fn find_eof_error() {
        for measured in [false, true] {
            let mut stages = FindStages::default();
            let reader = b"needle\n".as_slice().chain(ReadFailure);
            let (result, hits) = search_reader(reader, 7, measured.then_some(&mut stages));
            assert_eq!(result.unwrap_err().to_string(), "lookahead failed");
            assert!(hits.is_empty());
        }
    }

    #[test]
    fn find_eof_costs() {
        struct Timed<R>(R, Vec<u64>);

        impl<R: Read> Read for Timed<R> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.1.push(CLOCK_READS.get());
                self.0.read(buffer)
            }
        }

        for measured in [false, true] {
            let mut reader = Timed(b"nee".as_slice().chain(b"dle\n".as_slice()), vec![]);
            let mut stages = FindStages::default();
            let (result, _) = search_reader(&mut reader, 3, measured.then_some(&mut stages));
            result.unwrap();
            if measured {
                assert_eq!(&reader.1[..2], &[3, 5]);
                assert!(reader.1[2..].iter().all(|&clock| clock == 7));
                assert_eq!(CLOCK_READS.get(), 8);
                assert_eq!(
                    stages,
                    FindStages {
                        bytes_read: 7,
                        streams: 1,
                        visited: 1,
                        open_read: ticks(9),
                        open: cost(1, 1, 1, 1),
                        initial_read: cost(1, 3, 3, 1),
                        eof_check: cost(1, 5, 5, 1),
                        mixed_stream: ticks(7),
                        ..FindStages::default()
                    }
                );
            } else {
                assert_eq!(CLOCK_READS.get(), 0);
            }

            let mut stages = FindStages::default();
            let mut reader = Timed(b"needle\n".as_slice(), vec![]);
            let (result, _) = search_reader(&mut reader, 7, measured.then_some(&mut stages));
            result.unwrap();
            if measured {
                assert_eq!(reader.1, [3, 5]);
                assert_eq!(CLOCK_READS.get(), 8);
                assert_eq!(
                    stages,
                    FindStages {
                        bytes_read: 7,
                        visited: 1,
                        open_read: ticks(9),
                        open: cost(1, 1, 1, 1),
                        initial_read: cost(1, 3, 3, 1),
                        eof_check: cost(1, 5, 5, 1),
                        slice_match: ticks(7),
                        ..FindStages::default()
                    }
                );
            } else {
                assert_eq!(CLOCK_READS.get(), 0);
            }

            let mut stages = FindStages::default();
            let reader = b"needle\n".as_slice().chain(ReadFailure);
            let (result, _) = search_reader(reader, 7, measured.then_some(&mut stages));
            assert!(result.is_err());
            if measured {
                assert_eq!(CLOCK_READS.get(), 6);
                assert_eq!(
                    stages,
                    FindStages {
                        bytes_read: 7,
                        visited: 1,
                        open_read: ticks(9),
                        open: cost(1, 1, 1, 1),
                        initial_read: cost(1, 3, 3, 1),
                        eof_check: cost(1, 5, 5, 1),
                        ..FindStages::default()
                    }
                );
            } else {
                assert_eq!(CLOCK_READS.get(), 0);
            }
        }
    }

    #[test]
    fn find_io_costs() {
        let mut s = FindStages::default();
        let fail = || Err::<io::Empty, _>(io::Error::other("open failed"));
        let (result, _) = search_open(fail, 7, Some(&mut s));
        assert_eq!(result.unwrap_err().to_string(), "open failed");
        assert_eq!(s.open, cost(1, 1, 1, 1));
        assert_eq!(s.open_read, ticks(1));
        assert!(search_reader(ReadFailure, 7, Some(&mut s)).0.is_err());
        assert_eq!(s.initial_read, cost(1, 3, 3, 2));
        assert_eq!(s.open_read, ticks(5));
        assert_eq!(s.bytes_read, 0);

        let reader = b"needle".as_slice().chain(ReadFailure);
        assert!(search_reader(reader, 6, Some(&mut s)).0.is_err());
        assert_eq!(s.bytes_read, 6);
        assert_eq!(s.eof_check, cost(1, 5, 5, 3));
        search_reader(io::empty(), 0, Some(&mut s)).0.unwrap();
        assert_eq!(s.slice_match, ticks(5));
        assert_eq!(s.eof_check.count, 1);

        let short = b"nee".as_slice().chain(b"dle".as_slice());
        let (result, hits) = search_reader(short, 6, Some(&mut s));
        result.unwrap();
        assert_eq!(hits, [needle(1)]);
        assert_eq!(s.mixed_stream, ticks(5));

        let mut prefix = vec![b'x'; SMALL_FILE_BYTES - 4];
        prefix.extend_from_slice(b"\nnee");
        let growing = prefix.as_slice().chain(b"dle".as_slice());
        let len = SMALL_FILE_BYTES as u64;
        let (result, hits) = search_reader(growing, len, Some(&mut s));
        result.unwrap();
        assert_eq!(hits, [needle(2)]);
        assert_eq!(s.mixed_stream, ticks(12));
        let large = vec![b'x'; SMALL_FILE_BYTES + 1];
        search_reader(&large[..], len + 1, Some(&mut s)).0.unwrap();
        assert_eq!(s.mixed_stream, ticks(15));
        assert_eq!(s.streams, 3);
        assert_eq!(s.bytes_read, 2 * len + 16);
        // Each simulated file resets the clock. Equal costs keep the first visit.
        assert_eq!(s.open, cost(7, 7, 1, 1));
        assert_eq!(s.initial_read, cost(5, 15, 3, 2));
        assert_eq!(s.eof_check, cost(2, 10, 5, 3));
        assert_eq!(s.open_read, ticks(32));
        let total = s.open.total + s.initial_read.total + s.eof_check.total;
        assert_eq!(s.open_read, total);
        let mut zero = IoCost::default();
        zero.record(4, Duration::ZERO);
        zero.record(5, Duration::ZERO);
        assert_eq!(zero, cost(2, 0, 0, 4));
    }

    #[test]
    fn find_probe_parity() {
        let dir = TempDir::new("find-parity");
        dir.bytes("a.ts", b"needle\0");
        dir.file("b.ts", &"x".repeat(20_000));
        dir.file("c.ts", "deleted");
        dir.file("d.ts", "no match");
        dir.file("e.ts", "needle needle\r\n");
        dir.file("f.ts", &format!("{}needle", "x".repeat(9_000)));
        let files = files_of(&dir);
        fs::remove_file(dir.path().join("c.ts")).unwrap();

        let root = dir.path();
        for (query, stop) in [
            ("needle", false),
            ("needle", true),
            ("absent", false),
            ("", false),
            ("(", false),
        ] {
            let mut options = FindOptions::new(query);
            options.max_file_bytes = 10_000;
            options.regex = query == "(";
            let mut ordinary = Vec::new();
            let cancel = Cancel::new();
            CLOCK_READS.set(0);
            let expected = find_in_files(root, &files, &options, &cancel, |file| {
                ordinary.push(file);
                if stop {
                    cancel.cancel();
                }
            });
            assert_eq!(CLOCK_READS.get(), 0);

            let mut probed = Vec::new();
            let cancel = Cancel::new();
            let actual = find_in_files_with_stages(root, &files, &options, &cancel, |file| {
                probed.push(file);
                if stop {
                    cancel.cancel();
                }
            });
            assert_eq!(actual.map(|(summary, _)| summary), expected);
            assert_eq!(probed, ordinary);
            if let Ok(summary) = expected {
                assert!(CLOCK_READS.get() > 0);
                assert_eq!(summary.cancelled, stop);
                assert_eq!(summary.files_skipped, 3);
                match (query, stop) {
                    ("needle", false) => assert_eq!(names(&dir, &probed), ["e.ts", "f.ts"]),
                    ("needle", true) => assert_eq!(names(&dir, &probed), ["e.ts"]),
                    _ => assert!(probed.is_empty()),
                }
            } else {
                assert!(query.is_empty() || options.regex);
            }
        }
    }

    #[test]
    fn a_zero_width_regex_can_insert_at_a_line_boundary() {
        let folder = crate::testutil::TempDir::new("zero-width");
        let path = "example.ts";
        let text = "a\r\nb\n";
        folder.file(path, text);
        let files = crate::FileIndex::from_relative_paths([PathBuf::from(path)]).snapshot();
        let mut options = FindOptions::new("^");
        options.regex = true;
        let mut output = None;
        let summary = replace_in_files(
            folder.path(),
            &files,
            &options,
            "// ",
            &Cancel::new(),
            |file| {
                output = Some(apply_edits(text, &file.edits));
            },
        )
        .unwrap();
        assert_eq!(summary.total_results, 2);
        assert_eq!(output.as_deref(), Some("// a\r\n// b\n"));
    }

    #[test]
    fn plain_mode_matches_the_text_literally_and_ignores_case() {
        let dir = TempDir::new("find-plain");
        dir.file("a.ts", "let a = x.y;\nlet b = xzy;\nlet c = X.Y;\n");

        let found = find(&dir, &FindOptions::new("x.y"));

        let hits = &found[0].hits;
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].line, hits[0].column), (1, 9));
        assert_eq!((hits[1].line, hits[1].column), (3, 9));
        assert_eq!(&hits[0].preview[hits[0].highlight.clone()], "x.y");
    }

    #[test]
    fn case_sensitive_mode_skips_other_cases() {
        let dir = TempDir::new("find-case");
        dir.file("a.ts", "Todo\ntodo\nTODO\n");
        let mut options = FindOptions::new("todo");
        options.case_sensitive = true;

        let found = find(&dir, &options);

        let lines: Vec<u64> = found[0].hits.iter().map(|hit| hit.line).collect();
        assert_eq!(lines, [2]);
    }

    #[test]
    fn whole_word_mode_skips_longer_words() {
        let dir = TempDir::new("find-word");
        dir.file("a.ts", "use user users\nuser_name\nthe user.\n");
        let mut options = FindOptions::new("user");
        options.whole_word = true;

        let found = find(&dir, &options);

        let spots: Vec<(u64, usize)> = found[0]
            .hits
            .iter()
            .map(|hit| (hit.line, hit.column))
            .collect();
        assert_eq!(spots, [(1, 5), (3, 5)]);
    }

    #[test]
    fn regex_mode_uses_the_pattern() {
        let dir = TempDir::new("find-regex");
        dir.file("a.ts", "foo1 foo22 fooX\n");
        let mut options = FindOptions::new(r"foo\d+");
        options.regex = true;

        let found = find(&dir, &options);

        let texts: Vec<&str> = found[0]
            .hits
            .iter()
            .map(|hit| &hit.preview[hit.highlight.clone()])
            .collect();
        assert_eq!(texts, ["foo1", "foo22"]);
    }

    #[test]
    fn plain_mode_does_not_treat_regex_symbols_as_a_pattern() {
        let dir = TempDir::new("find-plain-symbols");
        dir.file("a.ts", "a(b\nab\n");

        let found = find(&dir, &FindOptions::new("a(b"));

        assert_eq!(found[0].hits.len(), 1);
        assert_eq!(found[0].hits[0].line, 1);
    }

    #[test]
    fn an_invalid_regex_and_an_empty_query_are_errors() {
        let dir = TempDir::new("find-errors");
        dir.file("a.ts", "x\n");
        let files = files_of(&dir);
        let mut bad = FindOptions::new("(");
        bad.regex = true;

        let pattern = find_in_files(dir.path(), &files, &bad, &Cancel::new(), |_| {});
        let empty = find_in_files(
            dir.path(),
            &files,
            &FindOptions::new(""),
            &Cancel::new(),
            |_| {},
        );

        assert!(matches!(pattern, Err(FindError::Pattern(_))));
        assert_eq!(empty, Err(FindError::EmptyQuery));
    }

    #[test]
    fn the_file_mask_includes_and_excludes_files() {
        let dir = TempDir::new("find-mask");
        dir.file("src/a.ts", "needle\n");
        dir.file("src/a.test.ts", "needle\n");
        dir.file("src/b.js", "needle\n");
        dir.file("lib/c.ts", "needle\n");

        let mut ts = FindOptions::new("needle");
        ts.file_mask = "*.ts".to_string();
        let mut not_tests = FindOptions::new("needle");
        not_tests.file_mask = "*.ts, !*.test.ts".to_string();
        let mut only_src = FindOptions::new("needle");
        only_src.file_mask = "src/**".to_string();
        let mut skip_js = FindOptions::new("needle");
        skip_js.file_mask = "!*.js".to_string();

        assert_eq!(
            names(&dir, &find(&dir, &ts)),
            ["lib/c.ts", "src/a.test.ts", "src/a.ts"]
        );
        assert_eq!(
            names(&dir, &find(&dir, &not_tests)),
            ["lib/c.ts", "src/a.ts"]
        );
        assert_eq!(
            names(&dir, &find(&dir, &only_src)),
            ["src/a.test.ts", "src/a.ts", "src/b.js"]
        );
        assert_eq!(
            names(&dir, &find(&dir, &skip_js)),
            ["lib/c.ts", "src/a.test.ts", "src/a.ts"]
        );
    }

    #[test]
    fn an_invalid_file_mask_is_an_error() {
        let dir = TempDir::new("find-bad-mask");
        dir.file("a.ts", "x\n");
        let mut options = FindOptions::new("x");
        options.file_mask = "[a".to_string();

        let result = find_in_files(
            dir.path(),
            &files_of(&dir),
            &options,
            &Cancel::new(),
            |_| {},
        );

        assert!(matches!(result, Err(FindError::Mask(_))));
    }

    #[test]
    fn a_binary_file_is_skipped_even_when_its_text_matches() {
        let dir = TempDir::new("find-binary");
        dir.bytes("image.png", b"needle\n\x00\x01\x02 needle\n");
        // The NUL comes after the first read buffer, with a match before it.
        let mut late = b"needle\n".to_vec();
        late.extend(std::iter::repeat_n(b'x', 200_000));
        late.extend_from_slice(b"\n\x00\n");
        dir.bytes("late.bin", &late);
        dir.file("text.ts", "needle\n");
        let mut found = Vec::new();

        let summary = find_in_files(
            dir.path(),
            &files_of(&dir),
            &FindOptions::new("needle"),
            &Cancel::new(),
            |file| found.push(file),
        )
        .unwrap();

        assert_eq!(names(&dir, &found), ["text.ts"]);
        assert_eq!(summary.files_skipped, 2);
        assert_eq!(summary.files_searched, 1);
    }

    #[test]
    fn small_and_streamed_files_keep_exact_results_across_buffer_reuse() {
        let dir = TempDir::new("find-buffer-reuse");
        let mut content = vec![b'x'; SMALL_FILE_BYTES - 8];
        content.extend_from_slice(b"\r\nneedle");
        dir.bytes("a.ts", &content);
        dir.file("b.ts", "");
        dir.file("c.ts", "no");
        content.push(b'\n');
        dir.bytes("d.ts", &content);
        dir.file("e.ts", "needle");

        let found = find(&dir, &FindOptions::new("needle"));

        assert_eq!(names(&dir, &found), ["a.ts", "d.ts", "e.ts"]);
        assert_eq!(found[0].hits, found[1].hits);
        assert_eq!(found[0].hits[0].line, 2);
        assert_eq!(found[2].hits[0].line, 1);
    }

    #[test]
    fn a_file_over_ten_megabytes_is_skipped() {
        let dir = TempDir::new("find-large");
        let mut big = b"needle\n".to_vec();
        big.resize(10 * 1024 * 1024 + 1, b'x');
        dir.bytes("big.txt", &big);
        dir.file("small.txt", "needle\n");
        let files = files_of(&dir);
        let mut found = Vec::new();

        let summary = find_in_files(
            dir.path(),
            &files,
            &FindOptions::new("needle"),
            &Cancel::new(),
            |file| found.push(file),
        )
        .unwrap();

        assert_eq!(names(&dir, &found), ["small.txt"]);
        assert_eq!(summary.files_skipped, 1);
    }

    #[test]
    fn cancelling_stops_the_walk_before_the_next_file() {
        let dir = TempDir::new("find-cancel");
        for name in ["a", "b", "c", "d", "e"] {
            dir.file(&format!("{name}.ts"), "needle\n");
        }
        let files = files_of(&dir);
        let cancel = Cancel::new();
        let mut seen = Vec::new();

        let summary = find_in_files(
            dir.path(),
            &files,
            &FindOptions::new("needle"),
            &cancel,
            |file| {
                seen.push(file.path);
                cancel.cancel();
            },
        )
        .unwrap();

        assert_eq!(seen.len(), 1);
        assert!(summary.cancelled);
        assert_eq!(summary.files_searched, 1);
    }

    #[test]
    fn a_five_megabyte_line_gets_a_clipped_preview() {
        let dir = TempDir::new("find-long-line");
        let mut line = "x".repeat(2_500_000);
        line.push_str("needle");
        line.push_str(&"y".repeat(2_500_000));
        dir.file("bundle.min.js", &line);
        let mut options = FindOptions::new("needle");
        options.preview_width = 40;

        let found = find(&dir, &options);

        let hit = &found[0].hits[0];
        assert_eq!(hit.line, 1);
        assert_eq!(hit.column, 2_500_001);
        assert!(hit.preview.chars().count() <= 40);
        assert_eq!(&hit.preview[hit.highlight.clone()], "needle");
    }

    #[test]
    fn columns_count_characters_not_bytes() {
        let dir = TempDir::new("find-columns");
        dir.file("a.ts", "caf\u{e9} \u{1f600} needle needle\n");

        let found = find(&dir, &FindOptions::new("needle"));

        let columns: Vec<usize> = found[0].hits.iter().map(|hit| hit.column).collect();
        assert_eq!(columns, [8, 15]);
    }

    #[test]
    fn crlf_files_report_clean_previews_and_end_anchors_match() {
        let dir = TempDir::new("find-crlf");
        dir.bytes("a.ts", b"first needle\r\nsecond\r\nthird needle\r\n");
        let mut options = FindOptions::new(r"needle$");
        options.regex = true;

        let found = find(&dir, &options);

        let hits = &found[0].hits;
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].preview, "first needle");
        assert_eq!(
            (hits[1].line, hits[1].preview.as_str()),
            (3, "third needle")
        );
    }

    #[test]
    fn a_non_utf8_line_still_matches_and_previews_with_replacement_chars() {
        let dir = TempDir::new("find-non-utf8");
        dir.bytes("a.txt", b"caf\xe9 needle\n");

        let found = find(&dir, &FindOptions::new("needle"));

        let hit = &found[0].hits[0];
        assert_eq!(hit.preview, "caf\u{fffd} needle");
        assert_eq!(&hit.preview[hit.highlight.clone()], "needle");
    }

    #[test]
    fn the_result_cap_stops_the_search_and_says_so() {
        let dir = TempDir::new("find-cap");
        dir.file("a.ts", "needle\nneedle\nneedle\n");
        dir.file("b.ts", "needle\n");
        let mut options = FindOptions::new("needle");
        options.max_results = 2;
        let mut found = Vec::new();

        let summary = find_in_files(
            dir.path(),
            &files_of(&dir),
            &options,
            &Cancel::new(),
            |file| found.push(file),
        )
        .unwrap();

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hits.len(), 2);
        assert!(summary.truncated);
    }

    #[test]
    fn a_file_that_is_listed_but_gone_is_skipped() {
        let dir = TempDir::new("find-vanished");
        dir.file("a.ts", "needle\n");
        dir.file("b.ts", "needle\n");
        let files = files_of(&dir);
        std::fs::remove_file(dir.path().join("a.ts")).unwrap();
        let mut found = Vec::new();

        let summary = find_in_files(
            dir.path(),
            &files,
            &FindOptions::new("needle"),
            &Cancel::new(),
            |file| found.push(file),
        )
        .unwrap();

        assert_eq!(names(&dir, &found), ["b.ts"]);
        assert_eq!(summary.files_skipped, 1);
    }

    fn replace(dir: &TempDir, options: &FindOptions, replacement: &str) -> Vec<FileEdits> {
        let mut edits = Vec::new();
        replace_in_files(
            dir.path(),
            &files_of(dir),
            options,
            replacement,
            &Cancel::new(),
            |file| edits.push(file),
        )
        .unwrap();
        edits
    }

    fn applied(dir: &TempDir, edits: &[FileEdits], relative: &str) -> String {
        let path = dir.path().join(relative);
        let file = edits.iter().find(|file| file.path == path).unwrap();
        apply_edits(&std::fs::read_to_string(&path).unwrap(), &file.edits)
    }

    #[test]
    fn plain_replace_edits_match_a_str_replace_reference() {
        let dir = TempDir::new("replace-plain");
        let text = "let foo = 1; foo += foo;\nno match here\nFOO and foo\n";
        dir.file("a.ts", text);
        dir.file("b.ts", "untouched\n");

        let edits = replace(&dir, &FindOptions::new("foo"), "bar");

        assert_eq!(edits.len(), 1, "files without a match have no edits");
        let expected = text.replace("foo", "bar").replace("FOO", "bar");
        assert_eq!(applied(&dir, &edits, "a.ts"), expected);
    }

    #[test]
    fn plain_replace_uses_the_replacement_as_typed() {
        let dir = TempDir::new("replace-dollar");
        dir.file("a.ts", "price\n");

        let edits = replace(&dir, &FindOptions::new("price"), "$1 ${x}");

        assert_eq!(applied(&dir, &edits, "a.ts"), "$1 ${x}\n");
    }

    #[test]
    fn regex_replace_expands_capture_groups() {
        let dir = TempDir::new("replace-regex");
        dir.file("a.ts", "import {a} from 'x';\nimport {bb} from 'y';\n");
        let mut options = FindOptions::new(r"import \{(\w+)\} from '(\w)'");
        options.regex = true;

        let edits = replace(&dir, &options, "const $1 = require('$2')");

        assert_eq!(
            applied(&dir, &edits, "a.ts"),
            "const a = require('x');\nconst bb = require('y');\n"
        );
    }

    #[test]
    fn replace_keeps_crlf_line_breaks_and_a_missing_final_newline() {
        let dir = TempDir::new("replace-crlf");
        dir.bytes("a.ts", b"one a\r\ntwo\r\nthree a");

        let edits = replace(&dir, &FindOptions::new("a"), "b");

        assert_eq!(applied(&dir, &edits, "a.ts"), "one b\r\ntwo\r\nthree b");
    }

    #[test]
    fn replace_edits_count_bytes_in_lines_with_multibyte_text() {
        let dir = TempDir::new("replace-multibyte");
        dir.file("a.ts", "caf\u{e9} x \u{1f600} x\n");

        let edits = replace(&dir, &FindOptions::new("x"), "yy");

        assert_eq!(applied(&dir, &edits, "a.ts"), "caf\u{e9} yy \u{1f600} yy\n");
    }

    #[test]
    fn replace_respects_the_mask_and_skips_binary_files() {
        let dir = TempDir::new("replace-skips");
        dir.file("a.ts", "needle\n");
        dir.file("a.js", "needle\n");
        dir.bytes("c.ts", b"needle\x00\n");
        let mut options = FindOptions::new("needle");
        options.file_mask = "*.ts".to_string();

        let edits = replace(&dir, &options, "pin");

        let paths: Vec<_> = edits.iter().map(|file| file.path.clone()).collect();
        assert_eq!(paths, [dir.path().join("a.ts")]);
    }

    #[test]
    fn preview_rejects_a_changed_file_before_resolving_any_edits() {
        let dir = TempDir::new("replace-stale");
        dir.file("a.ts", "first foo\nsecond foo\n");
        let mut edits = replace(&dir, &FindOptions::new("foo"), "bar");
        let preview = edits.remove(0);

        assert!(
            preview
                .into_text_replacements("first foo\nsecond FOO\n")
                .is_none()
        );
    }

    #[test]
    fn preview_resolves_bom_crlf_and_unicode_to_buffer_character_ranges() {
        let dir = TempDir::new("replace-character-ranges");
        let source = "éléphant x 😀 x\r\nnext x";
        dir.file("a.ts", &format!("\u{feff}{source}"));
        let mut edits = replace(&dir, &FindOptions::new("x"), "done");
        let resolved = edits.remove(0).into_text_replacements(source).unwrap();

        let mut output: Vec<_> = source.chars().collect();
        for edit in resolved.into_iter().rev() {
            output.splice(edit.range, edit.replacement.chars());
        }
        assert_eq!(
            output.into_iter().collect::<String>(),
            "éléphant done 😀 done\r\nnedonet done"
        );
    }

    #[test]
    fn apply_edits_leaves_text_without_edits_unchanged() {
        assert_eq!(apply_edits("a\r\nb\n\nc", &[]), "a\r\nb\n\nc");
        assert_eq!(apply_edits("", &[]), "");
    }

    #[test]
    fn clip_preview_keeps_the_match_inside_the_width() {
        let line = format!("{}needle{}", "a".repeat(100), "b".repeat(100));

        let (preview, highlight) = clip_preview(line.as_bytes(), 100, 106, 30);

        assert_eq!(preview.chars().count(), 30);
        assert_eq!(&preview[highlight], "needle");
    }

    #[test]
    fn clip_preview_cuts_a_match_longer_than_the_width() {
        let line = "z".repeat(500);

        let (preview, highlight) = clip_preview(line.as_bytes(), 10, 400, 20);

        assert_eq!(preview, "z".repeat(20));
        assert_eq!(highlight, 0..20);
    }

    #[test]
    fn regex_replacement_fails_before_expanding_a_large_capture() {
        let dir = TempDir::new("replace-expanded-limit");
        let content = "a".repeat(5 * 1024 * 1024);
        std::fs::write(dir.path().join("found.txt"), content).unwrap();
        let files = files_of(&dir);
        let mut options = FindOptions::new("(a+)");
        options.regex = true;
        let error = replace_in_files(
            dir.path(),
            &files,
            &options,
            &"$1".repeat(7),
            &Cancel::new(),
            |_| panic!("the oversized replacement must be rejected before yielding an edit"),
        )
        .unwrap_err();
        assert_eq!(error, FindError::ReplacementTooLarge);
    }
}
