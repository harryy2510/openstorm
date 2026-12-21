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

fn explicit_path(source: &str) -> bool {
    source.starts_with('/')
        || source.starts_with("./")
        || source.starts_with("../")
        || source
            .get(.."file:/".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:/"))
}

fn named_location(body: &str, index: usize) -> Option<&str> {
    // The name can itself be "async".
    let name = body[..index].strip_suffix(' ')?;
    if name.trim().is_empty() {
        return None;
    }
    body[index + 1..].strip_suffix(')')
}

fn frame_location(body: &str) -> Option<&str> {
    // Node leaves parentheses literal in paths. Once the source is unambiguous,
    // only the final ')' of a named frame belongs to the wrapper.
    let anonymous = body.strip_prefix("async ").unwrap_or(body);
    if explicit_path(anonymous) {
        return Some(anonymous);
    }

    let mut depth = 0usize;
    let mut opening = None;
    for (index, byte) in body.bytes().enumerate() {
        match byte {
            b'(' => {
                if depth == 0 {
                    opening = Some(index);
                    if body[..index].ends_with(' ') && explicit_path(&body[index + 1..]) {
                        return named_location(body, index);
                    }
                }
                depth += 1;
            }
            b')' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    if body.ends_with(')') {
        return named_location(body, opening?);
    }
    Some(anonymous)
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
