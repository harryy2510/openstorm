//! Bounded Content-Length framing shared by LSP and DAP.

use std::io::{self, BufRead, Read, Write};

const MAX_HEADER_BYTES: usize = 8 * 1024;
pub(crate) const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Read a UTF-8 message body. Clean EOF between messages returns `None`.
/// An invalid frame ends the connection since the next frame boundary may be unknown.
pub fn read_message(reader: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut consumed = 0;
    let mut length = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = MAX_HEADER_BYTES - consumed + 1;
        let size = reader.take(limit as u64).read_until(b'\n', &mut line)?;
        if size == 0 && consumed == 0 {
            return Ok(None);
        }
        consumed += size;
        if consumed > MAX_HEADER_BYTES {
            return Err(invalid("protocol header too large"));
        }
        let line = line.strip_suffix(b"\r\n").ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "unterminated protocol header")
        })?;
        if line.is_empty() {
            break;
        }
        if !line.is_ascii() {
            return Err(invalid("protocol header must be ASCII"));
        }
        let separator = line
            .iter()
            .position(|byte| *byte == b':')
            .ok_or_else(|| invalid("malformed protocol header"))?;
        let (key, value) = (&line[..separator], &line[separator + 1..]);
        if key.eq_ignore_ascii_case(b"content-length") {
            if length.is_some() {
                return Err(invalid("duplicate Content-Length"));
            }
            let value = value.trim_ascii();
            if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
                return Err(invalid("invalid Content-Length"));
            }
            length = std::str::from_utf8(value)
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .filter(|&value| value <= MAX_BODY_BYTES);
            if length.is_none() {
                return Err(invalid("protocol message too large"));
            }
        }
    }

    let mut body = vec![0; length.ok_or_else(|| invalid("missing Content-Length"))?];
    reader.read_exact(&mut body)?;
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| invalid("protocol body must be UTF-8"))
}

/// Write a frame and flush it for delivery to the child.
pub fn write_message(writer: &mut impl Write, body: &str) -> io::Result<()> {
    if body.len() > MAX_BODY_BYTES {
        return Err(invalid("protocol message too large"));
    }
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(body.as_bytes())?;
    writer.flush()
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor, Read};

    #[test]
    fn framing_counts_bytes_and_reads_consecutive_messages() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, r#"{"text":"😀"}"#).unwrap();
        write_message(&mut bytes, "{}").unwrap();
        assert!(bytes.starts_with(b"Content-Length: 15\r\n\r\n"));
        let mut reader = BufReader::with_capacity(2, Cursor::new(bytes));
        assert_eq!(
            read_message(&mut reader).unwrap().as_deref(),
            Some(r#"{"text":"😀"}"#)
        );
        assert_eq!(read_message(&mut reader).unwrap().as_deref(), Some("{}"));
        assert!(read_message(&mut reader).unwrap().is_none());
    }

    #[test]
    fn rejects_missing_duplicate_and_oversized_lengths() {
        for input in [
            &b"Content-Type: application/vscode-jsonrpc\r\n\r\n"[..],
            b"Content-Length: 2\r\ncontent-length: 2\r\n\r\n{}",
            b"Content-Length: 1000000000\r\n\r\n",
            b"Content-Length: +2\r\n\r\n{}",
        ] {
            assert_eq!(
                read_message(&mut Cursor::new(input)).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn rejects_truncated_body_and_limits_header_reads() {
        let mut reader = Cursor::new(b"Content-Length: 8\r\n\r\n{}");
        assert_eq!(
            read_message(&mut reader).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let mut reader = BufReader::new(io::repeat(b'x').take(50_000));
        assert_eq!(
            read_message(&mut reader).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
