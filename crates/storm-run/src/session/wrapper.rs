//! D31 chooses one interpretation of the text V8 prints. The caller has
//! removed the frame marker and coordinates, but no async prefix yet.

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Wrapper<'a> {
    Bare,
    Named(&'a str),
}

pub(super) fn select(body: &str, closed: bool) -> Option<Wrapper<'_>> {
    scan(body, closed, &mut 0)
}

#[derive(PartialEq, Eq)]
enum Group {
    Plain,
    Slash,
    Explicit,
}

struct Input<'a> {
    text: &'a str,
    visits: &'a mut usize,
}

impl Input<'_> {
    fn byte(&mut self, i: usize) -> Option<u8> {
        let byte = *self.text.as_bytes().get(i)?;
        *self.visits += 1;
        Some(byte)
    }

    // Only scan leading whitespace. Keep the original bytes in the result.
    fn first(&mut self, start: usize) -> Option<usize> {
        for (i, ch) in self.text[start..].char_indices() {
            *self.visits += ch.len_utf8();
            if !ch.is_whitespace() {
                return Some(start + i);
            }
        }
        None
    }

    // A doubled open needs a parenthesized first component, e.g. (copy)/a.
    // Do not impose a balance rule on the rest of the filename.
    fn valid_start(&mut self, start: usize) -> Option<()> {
        let mut i = self.first(start)?;
        if self.byte(i) == Some(b'(') {
            loop {
                i += 1;
                match self.byte(i)? {
                    b')' => break,
                    b'/' => return None,
                    _ => {}
                }
            }
        }
        Some(())
    }

    // The cursor only advances. Slashes inside a complete name group
    // are not separators in the surrounding text.
    fn group(&mut self, i: &mut usize) -> Option<Group> {
        let start = *i;
        let mut kind = Group::Plain;
        let mut depth = 1usize;
        loop {
            let byte = self.byte(*i)?;
            *i += 1;
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(kind);
                    }
                }
                b'/' if kind == Group::Plain => {
                    let slash = *i - 1;
                    let scheme = depth == 1
                        && slash > start
                        && self.byte(slash - 1) == Some(b':')
                        && self.byte(*i) == Some(b'/');
                    let relative = match slash - start {
                        1 => self.byte(start) == Some(b'.'),
                        2 => self.byte(start) == Some(b'.') && self.byte(start + 1) == Some(b'.'),
                        _ => false,
                    };
                    kind = if slash == start || relative || scheme {
                        Group::Explicit
                    } else {
                        Group::Slash
                    };
                }
                _ => {}
            }
        }
    }
}

fn scan<'a>(body: &'a str, closed: bool, visits: &mut usize) -> Option<Wrapper<'a>> {
    let mut input = Input { text: body, visits };
    let first = input.first(0)?;
    let mut i = first;
    let mut wrapper = None;
    let mut path = None;
    let mut incomplete = false;
    while let Some(byte) = input.byte(i) {
        i += 1;
        if byte == b'/' {
            break;
        }
        if byte != b' ' {
            continue;
        }
        // An alias continues the name, even after several groups. Skip its
        // contents so a slash or another group inside cannot start a path.
        if input.byte(i) == Some(b'[')
            && input.byte(i + 1) == Some(b'a')
            && input.byte(i + 2) == Some(b's')
            && input.byte(i + 3) == Some(b' ')
        {
            i += 4;
            while input.byte(i)? != b']' {
                i += 1;
            }
            i += 1;
            path = None;
            wrapper = None;
            continue;
        }
        if input.byte(i) != Some(b'(') {
            continue;
        }
        i += 1;
        let start = i;
        wrapper = Some(start);
        let Some(group) = input.group(&mut i) else {
            incomplete = true;
            break;
        };

        // Explicit paths (/, ./, ../ or a scheme) survive a literal ") (".
        // Only a dotted member can still win over that source.
        let slash = group != Group::Plain;
        if group == Group::Explicit {
            path = None;
            if input.byte(i) != Some(b'.') {
                incomplete = true;
                break;
            }
        }

        // A dotted member followed by another wrapper wins even if this
        // group contained a slash. A terminal suffix like (copy).mjs or
        // (copy)/file instead belongs to an already started path.
        if input.byte(i) == Some(b'.') {
            while !matches!(input.byte(i), None | Some(b' ' | b'/')) {
                i += 1;
            }
            if input.byte(i) == Some(b' ') && matches!(input.byte(i + 1), Some(b'(' | b'[')) {
                path = None;
                continue;
            }
            wrapper = path.or(wrapper);
            incomplete = slash || path.is_some();
            break;
        }
        if input.byte(i) != Some(b' ') {
            if matches!(input.byte(i), None | Some(b'/')) {
                wrapper = path.or(wrapper);
            }
            incomplete = slash || path == wrapper;
            break;
        }
        if slash {
            path = Some(start);
        }
    }

    if !closed {
        if incomplete {
            return None;
        }
        input.valid_start(first)?;
        return Some(Wrapper::Bare);
    }
    let start = wrapper?;
    input.valid_start(start)?;
    Some(Wrapper::Named(&body[start..]))
}

#[cfg(test)]
mod tests {
    use super::{Wrapper, scan, select};

    fn named(name: &str, source: &str) {
        let body = format!("{name} ({source}");
        let Some(Wrapper::Named(actual)) = select(&body, true) else {
            panic!("expected named frame for {body}");
        };
        assert_eq!(actual, source, "{body}");
        assert!(std::ptr::eq(actual, &body[name.len() + 2..]));
    }

    #[test]
    fn run_wrapper_choice() {
        for name in [
            "render (preview/v2).draw",
            "paint (before (draft/v3)).show",
            "render (preview/v2) (draft (local)) [as draw] (extra)",
            "async 描画 (one) (two (v3/β)).display",
            "async load (foo/bar).list.each",
            "async load (foo/bar).list [as items]",
            "async render (preview/v2).draw",
            "render (preview/v2)",
            "render (/preview/v2).draw",
            "render (./preview/v2).draw",
            "render (../preview/v2).draw",
        ] {
            for source in [
                "a)b.mjs",
                "https://example.org/start.mjs",
                "https://example.org/a)b.mjs",
                "file:///project/main.mjs",
                "dir/a (draft) (copy).mjs",
                "src/a) (copy).mjs",
            ] {
                named(name, source);
            }
            for source in ["https://example.org/start.mjs", "main.mjs", "src/a)b.mjs"] {
                let body = format!("{name} ({source}");
                assert_eq!(select(&body, false), None, "{body}");
            }
        }
        for name in [
            "render (preview/v2) [as draw]",
            "async render (preview/v2) [as draw]",
            "render (preview/v2) (draft) [as draw/view] (extra)",
            "render (preview/v2) [as draw (v2/test)]",
        ] {
            named(name, "a).mjs");
            named(name, "src/a) (copy).mjs");
            assert_eq!(select(&format!("{name} (main.mjs"), false), None);
        }
    }

    #[test]
    fn run_wrapper_literals() {
        for name in ["start", "render (preview/v2)", "render (preview/v2).draw"] {
            for source in [
                "https://example.org/a) (b.mjs",
                "/project/a) (b.mjs",
                "./src/a) (b.mjs",
                "../src/a) (b.mjs",
                "../../src/a) (copy) (b.mjs",
                "file:///project/a) (b.mjs",
                "/project/a) (copy) (b.mjs",
            ] {
                named(name, source);
                assert_eq!(select(&format!("{name} ({source}"), false), None);
            }
        }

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
            "a)b (copy).mjs",
            "src/a (b.mjs",
            "my (copy).mjs",
            "my (first) (second (copy)).mjs",
            "file:///project/a)b (copy).mjs",
            "(copy)/a)b.mjs",
            "src/a)b (copy)/a(b.mjs",
            "src/a) (copy).mjs",
            "src/a) (copy)/main.mjs",
            "src/a) (copy) (last)",
            "a(",
            "a)",
            ")",
        ] {
            for prefix in ["", "async "] {
                let body = format!("{prefix}{source}");
                assert_eq!(select(&body, false), Some(Wrapper::Bare), "{body}");
            }
            for name in [
                "start",
                "async start",
                "async",
                "render (preview) (draft (local)) [as draw] (extra)",
                "render (preview/v2).draw",
            ] {
                named(name, source);
            }
        }

        for body in [
            "",
            " (main.mjs",
            "   (main.mjs",
            "(main.mjs",
            "f(main.mjs",
            "f main.mjs",
            "f (",
            "f (   ",
            "f ((main.mjs",
            "f ( (main.mjs",
            "main.mjs)",
            "src/a) (copy).mjs",
            "(copy)/a)b.mjs",
        ] {
            assert_eq!(select(body, true), None, "{body}");
        }
        for body in [
            "(main.mjs",
            "async (main.mjs",
            "f (src/a)b.mjs",
            "f (src/a (copy).mjs",
            "async f (a(b.mjs",
            "f (file:///project/a(b.mjs",
            "f (/project/a)b.mjs",
            "f (./src/a)b.mjs",
        ] {
            assert_eq!(select(body, false), None, "{body}");
        }

        let alias = Wrapper::Named("a).mjs");
        let rooted = Wrapper::Named("/project/a) (b.mjs");
        for (tail, closed, expected) in [
            (" (a)b.mjs", true, Some(Wrapper::Named("a)b.mjs"))),
            (" (a/b) [as c/d] (a).mjs", true, Some(alias)),
            (" (/project/a) (b.mjs", true, Some(rooted)),
            (" (main.mjs", false, None),
            (" ((main.mjs", true, None),
            (" (draft (file", false, None),
            (" (copy).mjs", false, Some(Wrapper::Bare)),
        ] {
            let group = " (x (a/b)).draw";
            let space = 4096 - tail.len();
            let prefix = "x".repeat(space % group.len() + group.len());
            let groups = group.repeat(space / group.len() - 1);
            let body = format!("{prefix}{groups}{tail}");
            assert_eq!(body.len(), 4096);
            let mut visits = 0;
            assert_eq!(scan(&body, closed, &mut visits), expected);
            assert!((4096..=8 * 4096).contains(&visits), "{visits}");
        }
    }
}
