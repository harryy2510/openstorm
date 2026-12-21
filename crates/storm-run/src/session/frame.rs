#[derive(Debug, PartialEq, Eq)]
pub(super) struct Location<'a> {
    pub(super) source: &'a str,
    pub(super) frame: bool,
    pub(super) line: usize,
    pub(super) column: usize,
}

pub(super) fn parse(text: &str) -> Option<Location<'_>> {
    let text = text.trim_end();
    let (location, frame) = match text.trim_start().strip_prefix("at ") {
        Some(body) => (frame_location(body)?, true),
        None => (text, false),
    };
    let mut parts = location.rsplitn(3, ':');
    let column = position(parts.next()?)?;
    let line = position(parts.next()?)?;
    let source = parts.next()?;
    if source.trim().is_empty() {
        return None;
    }
    Some(Location {
        source,
        frame,
        line,
        column,
    })
}

fn position(value: &str) -> Option<usize> {
    if !value.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    value.parse::<usize>().ok()?.checked_sub(1)
}

fn frame_location(body: &str) -> Option<&str> {
    // V8 writes "name (location)" or just "location". The name can be
    // "async", so recognize a complete wrapper before stripping that marker.
    if let Some(named) = body.strip_suffix(')') {
        let (name, location) = named.split_once(" (")?;
        if name.trim().is_empty() {
            return None;
        }
        return checked_location(location);
    }

    let location = body.strip_prefix("async ").unwrap_or(body);
    // A space-open after a possible function name suggests a missing close.
    // Once inside a path, or in a group like "my (copy).js", it is literal.
    if let Some((name, rest)) = location.split_once(" (")
        && !name.contains('/')
        && !rest.split('/').next()?.contains(')')
    {
        return None;
    }
    checked_location(location)
}

// Reject an unclosed wrapper at the source boundary, including a doubled
// opening, but allow a parenthesized component like "(copy)/main.mjs".
fn checked_location(location: &str) -> Option<&str> {
    let first = location.trim_start().split('/').next()?;
    if first.starts_with('(') && !first.contains(')') {
        return None;
    }
    Some(location)
}

#[cfg(test)]
mod tests {
    use super::{Location, parse};

    fn check(text: &str, source: &str, frame: bool) {
        let expected = Location {
            source,
            frame,
            line: 1,
            column: 8,
        };
        assert_eq!(parse(text), Some(expected), "{text}");
    }

    #[test]
    fn run_frame_syntax() {
        for source in [
            "file:///project/my%20app.mjs",
            "file:///project/a(b.mjs",
            "file:///project/a)b.mjs",
            "FiLe:///project/a(b.mjs",
            "/project/a (b.mjs",
            "/project/a)b.mjs",
            "https://example.org/start.mjs",
            "/tmp/日本語 (copy)/part:one%20.mjs",
            "./relative (a (b))/main.mjs",
            "./src/a(b.mjs",
            "./src/a)b.mjs",
            "../src/a(b.mjs",
            "../src/a)b.mjs",
            "src/a(b.mjs",
            "src/a)b.mjs",
            "a(b.mjs",
            "a)b.mjs",
            "src/a (b.mjs",
            "my (copy).mjs",
            "(copy)/a)b.mjs",
            "src/a)b (copy)/a(b.mjs",
        ] {
            check(&format!("    at {source}:2:9"), source, true);
            check(&format!("    at start ({source}:2:9)"), source, true);
            check(&format!("    at async {source}:2:9"), source, true);
            check(&format!("    at async start ({source}:2:9)"), source, true);
            check(&format!("    at async ({source}:2:9)"), source, true);
            check(&format!("{source}:2:9"), source, false);
            let literal = format!("async {source}");
            check(&format!("{literal}:2:9"), &literal, false);
        }
        check("async main.mjs:2:9", "async main.mjs", false);
        check("  a (b):c%23:2:9", "  a (b):c%23", false);
        check("at async (copy)/main.mjs:2:9", "(copy)/main.mjs", true);
    }

    #[test]
    fn run_frame_bounds() {
        for text in [
            ":2:9",
            "at :2:9",
            "at async :2:9",
            "at f (:2:9)",
            "at f (   :2:9)",
            "main.mjs",
            "main.mjs:2",
            "at f (main.mjs:2:9",
            "at f (src/a)b.mjs:2:9",
            "at async (main.mjs:2:9",
            "at (main.mjs:2:9",
            "at async f (a(b.mjs:2:9",
            "at f (a)b.mjs:2:9))",
            "at f (file:///project/a(b.mjs:2:9",
            "at f (/project/a)b.mjs:2:9",
            "at f (/project/a)b.mjs:2:9))",
            "at f (./src/a)b.mjs:2:9",
            "at async f (../src/a(b.mjs:2:9))",
            "at f main.mjs:2:9)",
            "at f(main.mjs:2:9)",
            "at (main.mjs:2:9)",
            "at f (main.mjs:2:9))",
            "at f ((main.mjs:2:9)",
            "at f ( (main.mjs:2:9)",
            "at async Promise.all (index 0)",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        let overflow = format!("{}0", usize::MAX);
        for bad in ["", "0", "x", "2x", "+2", "-1", &overflow] {
            assert_eq!(parse(&format!("at main.mjs:{bad}:9")), None);
            assert_eq!(parse(&format!("at f (main.mjs:2:{bad})")), None);
        }

        let source = ":".repeat(super::super::MAX_LINE_BYTES - "at :2:9".len());
        let text = format!("at {source}:2:9");
        assert_eq!(text.len(), 4096);
        check(&text, &source, true);
    }
}
