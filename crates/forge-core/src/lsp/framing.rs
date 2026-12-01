//! `Content-Length` message framing (LSP base protocol).

use std::io::{self, BufRead};

/// Encode a JSON body into a framed message.
pub fn encode(body: &[u8]) -> Vec<u8> {
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

/// Read one frame body. Returns `Ok(None)` on a clean EOF before any header.
///
/// Handles messages split across arbitrary read boundaries and several
/// messages arriving in one read. Header names are case-insensitive; headers
/// other than `Content-Length` (e.g. `Content-Type`) are ignored.
pub fn read_frame<R: BufRead>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = r.read_until(b'\n', &mut line)?;
        if n == 0 {
            return if saw_header {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF inside LSP header",
                ))
            } else {
                Ok(None)
            };
        }
        saw_header = true;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = Some(value.trim().parse().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "bad Content-Length value")
            })?);
        }
    }
    let len = content_length.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length header")
    })?;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    /// A reader that returns at most `chunk` bytes per read.
    struct Trickle<'a> {
        data: &'a [u8],
        chunk: usize,
    }
    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.chunk.min(buf.len()).min(self.data.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Ok(n)
        }
    }

    #[test]
    fn roundtrip_utf8_body() {
        let body = "{\"t\":\"héllo ✓ 😀\"}".as_bytes();
        let framed = encode(body);
        assert!(framed.starts_with(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes()));
        let got = read_frame(&mut BufReader::new(&framed[..]))
            .unwrap()
            .unwrap();
        assert_eq!(got, body);
    }

    #[test]
    fn partial_reads_one_byte_at_a_time() {
        let framed = encode(b"{\"a\":1}");
        let mut r = BufReader::with_capacity(
            4,
            Trickle {
                data: &framed,
                chunk: 1,
            },
        );
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{\"a\":1}");
        assert!(read_frame(&mut r).unwrap().is_none());
    }

    #[test]
    fn several_messages_in_one_read() {
        let mut data = encode(b"{\"a\":1}");
        data.extend(encode(b"{\"b\":2}"));
        data.extend(encode("{\"c\":\"é\"}".as_bytes()));
        let mut r = BufReader::new(&data[..]);
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{\"a\":1}");
        assert_eq!(read_frame(&mut r).unwrap().unwrap(), b"{\"b\":2}");
        assert_eq!(
            read_frame(&mut r).unwrap().unwrap(),
            "{\"c\":\"é\"}".as_bytes()
        );
        assert!(read_frame(&mut r).unwrap().is_none());
    }

    #[test]
    fn extra_headers_and_case_insensitive() {
        let data = b"content-type: application/vscode-jsonrpc; charset=utf-8\r\nCONTENT-LENGTH: 2\r\n\r\n{}";
        let got = read_frame(&mut BufReader::new(&data[..])).unwrap().unwrap();
        assert_eq!(got, b"{}");
    }

    #[test]
    fn errors() {
        assert!(read_frame(&mut BufReader::new(&b"X: 1\r\n\r\n{}"[..])).is_err());
        assert!(read_frame(&mut BufReader::new(&b"Content-Length: 10\r\n\r\n{}"[..])).is_err());
        assert!(read_frame(&mut BufReader::new(&b"Content-Length: 1"[..])).is_err());
        assert!(read_frame(&mut BufReader::new(&b"Content-Length: x\r\n\r\n"[..])).is_err());
    }
}
