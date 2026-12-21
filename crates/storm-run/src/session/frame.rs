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
    // Match the outer wrapper from the right so parentheses in paths stay literal.
    // Test for a named frame before consuming async, which can itself be the name.
    let wrapped = body.ends_with(')');
    let mut depth = 0usize;
    let mut location = None;
    for (index, byte) in body.bytes().enumerate().rev() {
        match byte {
            b')' => depth += 1,
            b'(' => {
                depth = depth.checked_sub(1)?;
                if wrapped && depth == 0 && location.is_none() {
                    let name = body[..index].strip_suffix(' ')?;
                    if name.trim().is_empty() {
                        return None;
                    }
                    location = Some(&body[index + 1..body.len() - 1]);
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    if wrapped {
        return location;
    }
    Some(body.strip_prefix("async ").unwrap_or(body))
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
            "https://example.org/start.mjs",
            "/tmp/日本語 (copy)/part:one%20.mjs",
            "./relative (a (b))/main.mjs",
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
