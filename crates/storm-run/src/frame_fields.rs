//! Split Run locations before choosing a named wrapper or a bare source.

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fields<'a> {
    pub(crate) body: &'a str,
    pub(crate) frame: bool,
    pub(crate) closed: bool,
    pub(crate) line: usize,
    pub(crate) column: usize,
}

pub(crate) fn parse(text: &str) -> Option<Fields<'_>> {
    let text = text.trim_end();
    let (location, frame, closed) = match text.trim_start().strip_prefix("at ") {
        Some(body) => match body.strip_suffix(')') {
            Some(inner) => (inner, true, true),
            None => (body, true, false),
        },
        None => (text, false, false),
    };

    // The two reverse searches cover disjoint suffixes, even for colon-heavy paths.
    let (prefix, column) = location.rsplit_once(':')?;
    let (body, line) = prefix.rsplit_once(':')?;
    if body.trim().is_empty() {
        return None;
    }
    Some(Fields {
        body,
        frame,
        closed,
        line: position(line)?,
        column: position(column)?,
    })
}

fn position(value: &str) -> Option<usize> {
    // Unsigned integer parsing alone accepts a leading plus.
    if !value.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    value.parse::<usize>().ok()?.checked_sub(1)
}

impl<'a> Fields<'a> {
    /// Call only after wrapper selection. A function can itself be named async.
    pub(crate) fn bare(&self) -> Option<&'a str> {
        if self.closed {
            return None;
        }
        let source = if self.frame {
            self.body.strip_prefix("async ").unwrap_or(self.body)
        } else {
            self.body
        };
        (!source.trim().is_empty()).then_some(source)
    }
}

#[cfg(test)]
mod tests {
    use super::{Fields, parse};

    fn check(text: &str, body: &str, frame: bool, closed: bool, source: Option<&str>) {
        let fields = parse(text).unwrap();
        let expected = Fields {
            body,
            frame,
            closed,
            line: 1,
            column: 8,
        };
        assert_eq!(fields, expected, "{text}");
        let start = text.find(body).unwrap();
        assert!(std::ptr::eq(fields.body, &text[start..start + body.len()]));
        assert_eq!(fields.bare(), source, "{text}");
        if let Some(source) = source {
            let end = start + body.len();
            let original = &text[end - source.len()..end];
            assert!(std::ptr::eq(fields.bare().unwrap(), original));
        }
    }

    #[test]
    fn run_frame_fields() {
        for source in [
            "file:///project/main.mjs",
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
            "a)b (copy).mjs",
            "src/a (b.mjs",
            "my (copy).mjs",
            "my (first) (second (copy)).mjs",
            "file:///project/a)b (copy).mjs",
            "(copy)/a)b.mjs",
            "src/a)b (copy)/a(b.mjs",
            "src/a) (copy).mjs",
            "(copy)/main.mjs",
            "  a (b):c%23",
            "  async 日本語 (copy):100% ",
            "async main.mjs",
        ] {
            let marked = format!("async {source}");
            // Run currently leaves the marker in both bare URL paths.
            let text = format!(" \tat {marked}:2:9 \t\r\n");
            check(&text, &marked, true, false, Some(source));
            for literal in [source, &marked] {
                let plain = format!("{literal}:2:9 \t");
                check(&plain, literal, false, false, Some(literal));
            }
            if !source.starts_with("async ") {
                let bare = format!("    at {source}:2:9");
                check(&bare, source, true, false, Some(source));
            }
            for name in [
                "start",
                "async",
                "async start",
                "render (preview) (draft (local)) [as draw] (extra)",
                "render (preview/v2).draw",
            ] {
                let body = format!("{name} ({source}");
                let named = format!("    at {body}:2:9) \t");
                check(&named, &body, true, true, None);
            }
        }
        let text = "at async main.mjs:2:9";
        check(text, "async main.mjs", true, false, Some("main.mjs"));
    }

    #[test]
    fn run_frame_suffix() {
        for text in [
            "",
            ":2:9",
            "  :2:9",
            "at :2:9",
            "main.mjs",
            "main.mjs:2",
            "main.mjs:9",
            "main.mjs:2:9)",
            "at f (main.mjs:2:9))",
            "at async Promise.all (index 0)",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        for text in ["at async :2:9", "at async   :2:9"] {
            assert_eq!(parse(text).unwrap().bare(), None);
        }

        let overflow = (usize::MAX as u128 + 1).to_string();
        for bad in ["", "0", "00", "+2", "-1", "x", "2x", "２", " 2", &overflow] {
            assert_eq!(parse(&format!("at main.mjs:{bad}:9")), None);
            assert_eq!(parse(&format!("at f (main.mjs:2:{bad})")), None);
        }
        let max = usize::MAX;
        let text = format!("main.mjs:{max}:{max}");
        let fields = parse(&text).unwrap();
        assert_eq!((fields.line, fields.column), (max - 1, max - 1));

        let source = ":".repeat(4096 - "at :2:9".len());
        let text = format!("at {source}:2:9");
        assert_eq!(text.len(), 4096);
        check(&text, &source, true, false, Some(&source));
    }
}
