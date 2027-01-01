//! Outer groups in a proposed name, relative to the start of the frame body.

use std::ops::Range;

fn groups(prefix: &str, visits: &mut usize) -> Vec<Range<usize>> {
    let mut bytes = prefix.bytes().inspect(|_| *visits += 1).enumerate();
    let mut spans = Vec::new();
    let mut stem = false;
    while let Some((start, byte)) = bytes.next() {
        match byte {
            b'/' | b')' | b'[' => break,
            b'(' if !stem => break,
            b'(' => {
                let Some(end) = group_end(&mut bytes) else {
                    break;
                };
                match bytes.next() {
                    Some((_, b'.')) => {
                        let Some((_, first)) = bytes.next() else {
                            break;
                        };
                        if !name_byte(first) {
                            break;
                        }
                    }
                    Some((_, b' ')) if alias(&mut bytes) => {}
                    _ => break,
                }
                spans.push(start..end);
            }
            _ => stem |= name_byte(byte),
        }
    }
    spans
}

fn name_byte(byte: u8) -> bool {
    !byte.is_ascii_whitespace() && !matches!(byte, b'.' | b'/' | b'(' | b')' | b'[' | b']')
}

fn group_end(bytes: &mut impl Iterator<Item = (usize, u8)>) -> Option<usize> {
    let mut depth = 1usize;
    for (index, byte) in bytes {
        match byte {
            b'(' => depth += 1,
            b')' if depth == 1 => return Some(index + 1),
            b')' => depth -= 1,
            _ => {}
        }
    }
    None
}

// V8 prints the alias literally. The first ']' may close an inner index.
fn alias(bytes: &mut impl Iterator<Item = (usize, u8)>) -> bool {
    for expected in b"[as " {
        if bytes.next().map(|(_, byte)| byte) != Some(*expected) {
            return false;
        }
    }
    let mut depth = 1usize;
    let mut nonempty = false;
    for (_, byte) in bytes {
        match byte {
            b'/' => return false,
            b'[' => depth += 1,
            b']' if depth == 1 => return nonempty,
            b']' => depth -= 1,
            _ => {}
        }
        nonempty |= !byte.is_ascii_whitespace();
    }
    false
}

fn check(prefix: &str, expected: &[(usize, usize)]) {
    let mut visits = 0;
    let spans = groups(prefix, &mut visits);
    assert_eq!(spans.len(), expected.len(), "{prefix}");
    for (span, &(start, end)) in spans.iter().zip(expected) {
        assert_eq!(span, &(start..end), "{prefix}");
    }
    assert!(visits <= prefix.len());
}

#[test]
fn run_name_group_spans() {
    let plain = "render(preview/v2).draw";
    let aliased = "render(preview/v2).draw [as draw[0]]";
    let https = "    at render(preview/v2).draw (https://example.org/start.mjs:2:9)";
    let local = "    at render(preview/v2).draw (a)b.mjs:2:9)";
    let alias = "    at render(preview/v2).draw [as draw[0]] (https://example.org/start.mjs:2:9)";
    let open = "    at render(preview/v2).draw (https://example.org/start.mjs:2:9";
    for (line, name) in [
        (https, plain),
        (local, plain),
        (alias, aliased),
        (open, plain),
    ] {
        let body = crate::frame_fields::parse(line).unwrap().body;
        let prefix = &body[..name.len()];
        assert_eq!(prefix, name);
        check(prefix, &[(6, 18)]);
        assert_eq!(&body[6..18], "(preview/v2)");
    }

    check("render (preview/v2).draw", &[(7, 19)]);
    check("async rénder(one(two/v2)).paint", &[(13, 26)]);
    check("r(a/b).go (c/d).paint(e).x", &[(1, 6), (10, 15), (21, 24)]);
    check("render (./preview/v2) [as draw[0]]", &[(7, 21)]);
    check("r(a) [as draw[x[0]](b).go]", &[(1, 4)]);
    check("r(a).go [as draw(b).go]", &[(1, 4)]);
}

#[test]
fn run_name_group_literals() {
    for prefix in [
        "",
        "src/render(preview/v2).draw",
        "file:///project/a(copy).mjs",
        "(copy)/a)b.mjs",
        "(copy).draw",
        "  (copy).draw",
        "my (first) (second (copy)).mjs",
        "render(a).",
        "render(a)..draw",
        "render(a). (b).draw",
        "render(a) [draft]",
        "render(a(b).draw",
        "render(a) [as ]",
        "render(a) [as draw",
        "render(a) [as draw[0]",
        "render(a) [as draw[x[0]]",
        "render(a) [as draw/x]",
    ] {
        check(prefix, &[]);
    }
    check("r(a).go/src(b).draw", &[(1, 4)]);
    check("r(a).go (b) (c).draw", &[(1, 4)]);
}

#[test]
fn run_name_group_bounds() {
    fn scan(prefix: &str) -> Vec<Range<usize>> {
        assert_eq!(prefix.len(), 4096);
        let mut visits = 0;
        let spans = groups(prefix, &mut visits);
        assert_eq!(visits, prefix.len());
        spans
    }

    let repeated = format!("receiver{}", "(a/b).go".repeat(511));
    let spans = scan(&repeated);
    assert_eq!(spans.len(), 511);
    for (index, span) in spans.into_iter().enumerate() {
        let start = 8 + index * 8;
        assert_eq!(span, start..start + 5);
    }

    let nested = format!("r{}x{}.m", "(".repeat(2046), ")".repeat(2046));
    let spans = scan(&nested);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0], 1..4094);
    let truncated = format!("r{}x{}.m", "(".repeat(2047), ")".repeat(2045));
    assert!(scan(&truncated).is_empty());

    let alias = format!("r(a) [as {}xx{}]", "[".repeat(2042), "]".repeat(2042));
    let spans = scan(&alias);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0], 1..4);
    let truncated = format!("r(a) [as {}xx{}]", "[".repeat(2043), "]".repeat(2041));
    assert!(scan(&truncated).is_empty());
}
