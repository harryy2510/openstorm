//! Version 2 headless protocol from the workspace's pinned oxc_linter/tsgolint.rs.

use std::{collections::BTreeMap, path::Path};

use oxc_linter::{AllowWarnDeny, DisableDirectives, ResolvedLinterState};
use oxc_span::Span;
use serde::Deserialize;
use serde_json::json;

use super::{Finding, Fix, MAX_FINDINGS};

const INVALID: &str = "Invalid tsgolint frame";
const MAX_FIX: usize = 64 * 1024;

pub(super) struct Request<'a> {
    pub input: Vec<u8>,
    path: &'a Path,
    source: &'a str,
    rules: BTreeMap<&'static str, AllowWarnDeny>,
    directives: Option<DisableDirectives>,
}

impl<'a> Request<'a> {
    pub fn new(
        path: &'a Path,
        source: &'a str,
        config: &ResolvedLinterState,
        directives: Option<DisableDirectives>,
    ) -> Result<Self, String> {
        let file = path.to_str().ok_or("tsgolint needs a Unicode file path")?;
        if source.len() > 512 * 1024 {
            return Err("tsgolint snapshot exceeds 512 KiB".into());
        }
        let mut rules = BTreeMap::new();
        let mut entries = Vec::new();
        for (rule, config) in config.rules.iter() {
            if rule.is_tsgolint_rule() && config.severity.is_warn_deny() {
                let name = rule.name();
                rules.insert(name, config.severity);
                let mut entry = json!({ "name": name });
                if let Some(options) = rule.to_configuration() {
                    entry["options"] = options.map_err(|_| "Invalid tsgolint rule options")?;
                }
                entries.push(entry);
            }
        }
        let input = serde_json::to_vec(&json!({
            "version": 2,
            "configs": [{ "file_paths": [file], "rules": entries }],
            "source_overrides": { (file): source },
            "report_syntactic": false,
            "report_semantic": false
        }))
        .map_err(|_| "Cannot encode tsgolint request")?;
        if input.len() > 4 * 1024 * 1024 {
            return Err("tsgolint request exceeds 4 MiB".into());
        }
        Ok(Self {
            input,
            path,
            source,
            rules,
            directives,
        })
    }

    pub fn decode(&self, mut bytes: &[u8]) -> Result<Vec<Finding>, String> {
        let mut findings = Vec::new();
        let mut fix_bytes = 0;
        while !bytes.is_empty() {
            let (header, rest) = bytes.split_at_checked(5).ok_or(INVALID)?;
            let len = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
            let (payload, tail) = rest.split_at_checked(len).ok_or(INVALID)?;
            bytes = tail;
            match header[4] {
                0 => {
                    let failure: Failure = serde_json::from_slice(payload).map_err(|_| INVALID)?;
                    return Err(format!("tsgolint: {}", bounded(failure.error)));
                }
                1 => {
                    let item: Diagnostic = serde_json::from_slice(payload).map_err(|_| INVALID)?;
                    if findings.len() < MAX_FINDINGS
                        && let Some(finding) = self.finding(item)?
                    {
                        for fix in &finding.fixes {
                            fix_bytes += fix.replacement.len();
                        }
                        if fix_bytes > 4 * 1024 * 1024 {
                            return Err("tsgolint fixes exceed 4 MiB".into());
                        }
                        findings.push(finding);
                    }
                }
                // Timing frames are only emitted with -debug timings.
                _ => return Err(INVALID.into()),
            }
        }
        Ok(findings)
    }

    fn finding(&self, item: Diagnostic) -> Result<Option<Finding>, String> {
        let mut span = item.range.unwrap_or_default();
        let mut fixes = Vec::new();
        let (error, code) = match item.kind {
            0 => {
                let rule = item.rule.ok_or(INVALID)?;
                if item.file_path.as_deref().map(Path::new).ok_or(INVALID)? != self.path {
                    return Ok(None);
                }
                let Some(&severity) = self.rules.get(rule.as_str()) else {
                    return Ok(None);
                };
                span = item.range.ok_or(INVALID)?;
                if span.pos == 0
                    && span.end == 0
                    && let Some(label) = item.labeled_ranges.first()
                {
                    span = label.range;
                }
                let _ = span.checked(self.source)?;
                if self.directives.as_ref().is_some_and(|directives| {
                    let range = Span::new(span.pos, span.end);
                    directives.contains(&rule, range)
                        || directives.contains(&format!("typescript-eslint/{rule}"), range)
                        || directives.contains(&format!("@typescript-eslint/{rule}"), range)
                }) {
                    return Ok(None);
                }
                let primary = std::iter::once((item.fixes, None));
                let suggestions = item
                    .suggestions
                    .into_iter()
                    .map(|s| (s.fixes, Some(bounded(s.message.description))));
                for (edits, title) in primary.chain(suggestions) {
                    if let Some(fix) = merge(self.source, edits, title)? {
                        fixes.push(fix);
                        if fixes.len() == 8 {
                            break;
                        }
                    }
                }
                (severity == AllowWarnDeny::Deny, rule)
            }
            1 => {
                if item.file_path.as_deref().map(Path::new) != Some(self.path) {
                    span = Location::default();
                }
                (item.category.as_deref() != Some("warning"), item.message.id)
            }
            _ => return Err(INVALID.into()),
        };
        Ok(Some(Finding {
            range: span.checked(self.source)?,
            code: format!("typescript({code})"),
            error,
            message: bounded(item.message.description),
            fixes,
        }))
    }
}

fn bounded(text: String) -> String {
    text.chars().take(500).collect()
}

// Each suggestion is one alternative, even when it edits multiple ranges.
fn merge(source: &str, mut edits: Vec<Edit>, title: Option<String>) -> Result<Option<Fix>, String> {
    edits.sort_by_key(|edit| (edit.range.pos, edit.range.end));
    let Some(first) = edits.first() else {
        return Ok(None);
    };
    let start = first.range.pos as usize;
    let mut previous = start;
    let mut replacement = String::new();
    for edit in edits {
        let range = edit.range.checked(source)?;
        let gap = source.get(previous..range.start).ok_or(INVALID)?;
        if replacement.len() + gap.len() + edit.text.len() > MAX_FIX {
            return Ok(None);
        }
        replacement.push_str(gap);
        replacement.push_str(&edit.text);
        previous = range.end;
    }
    let range = start..previous;
    Ok((replacement != source[range.clone()]).then_some(Fix {
        range,
        replacement,
        title,
    }))
}

#[derive(Clone, Copy, Default, Deserialize)]
struct Location {
    pos: u32,
    end: u32,
}

impl Location {
    fn checked(self, source: &str) -> Result<std::ops::Range<usize>, String> {
        let range = self.pos as usize..self.end as usize;
        source.get(range.clone()).ok_or(INVALID)?;
        Ok(range)
    }
}

#[derive(Deserialize)]
struct Failure {
    error: String,
}

#[derive(Deserialize)]
struct Diagnostic {
    kind: u8,
    rule: Option<String>,
    category: Option<String>,
    file_path: Option<String>,
    range: Option<Location>,
    message: Message,
    #[serde(default)]
    labeled_ranges: Vec<Label>,
    #[serde(default)]
    fixes: Vec<Edit>,
    #[serde(default)]
    suggestions: Vec<Suggestion>,
}

#[derive(Deserialize)]
struct Label {
    range: Location,
}

#[derive(Deserialize)]
struct Message {
    id: String,
    description: String,
}

#[derive(Deserialize)]
struct Suggestion {
    message: Message,
    fixes: Vec<Edit>,
}

#[derive(Deserialize)]
struct Edit {
    range: Location,
    text: String,
}
