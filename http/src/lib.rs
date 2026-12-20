//! HTTP/1.1, the little of it a Discord bot needs, with no IO: `read_head` reads a reply's status
//! line and headers (the WebSocket handshake uses it alone), `parse_response` reads a whole reply
//! read to the end of its connection, and `request` writes one with `Connection: close`.
//!
//! A declared length or chunk the bytes do not reach is `Incomplete`, never a short body read as
//! whole, and no size a server sends can overflow the arithmetic.

#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub head: Head,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HttpError {
    Incomplete,
    TooLong,
    Malformed,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut i = 0;
        while i < self.headers.len() {
            if self.headers[i].0.eq_ignore_ascii_case(name) {
                return Some(&self.headers[i].1);
            }
            i += 1;
        }
        None
    }
}

/// The head, and where the body starts. A head with no end within `max` bytes is `TooLong`, so a
/// server that never ends its headers cannot make the caller hold more.
pub fn read_head(bytes: &[u8], max: usize) -> Result<(Head, usize), HttpError> {
    let end = match find(bytes, 0, b"\r\n\r\n") {
        Some(end) => end,
        None => {
            if bytes.len() > max {
                return Err(HttpError::TooLong);
            }
            return Err(HttpError::Incomplete);
        }
    };
    let text = match std::str::from_utf8(&bytes[..end]) {
        Ok(text) => text,
        Err(_) => return Err(HttpError::Malformed),
    };
    let mut lines = text.split("\r\n");
    let status = match lines.next() {
        Some(line) => status_of(line)?,
        None => return Err(HttpError::Malformed),
    };
    let mut headers = Vec::new();
    for line in lines {
        let colon = match line.find(':') {
            Some(colon) => colon,
            None => return Err(HttpError::Malformed),
        };
        headers.push((line[..colon].trim().to_string(), line[colon + 1..].trim().to_string()));
    }
    Ok((Head { status, headers }, end + 4))
}

pub fn parse_response(bytes: &[u8], max_head: usize) -> Result<Response, HttpError> {
    let (head, start) = read_head(bytes, max_head)?;
    let rest = &bytes[start..];
    let chunked = match head.header("transfer-encoding") {
        Some(value) => value.eq_ignore_ascii_case("chunked"),
        None => false,
    };
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(length) = head.header("content-length") {
        let length = match length.parse::<usize>() {
            Ok(length) => length,
            Err(_) => return Err(HttpError::Malformed),
        };
        if rest.len() < length {
            return Err(HttpError::Incomplete);
        }
        rest[..length].to_vec()
    } else {
        rest.to_vec()
    };
    Ok(Response { head, body })
}

pub fn request(method: &str, host: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = String::new();
    head.push_str(method);
    head.push(' ');
    head.push_str(path);
    head.push_str(" HTTP/1.1\r\nHost: ");
    head.push_str(host);
    head.push_str("\r\nConnection: close\r\nContent-Length: ");
    head.push_str(&body.len().to_string());
    head.push_str("\r\n");
    let mut i = 0;
    while i < headers.len() {
        head.push_str(headers[i].0);
        head.push_str(": ");
        head.push_str(headers[i].1);
        head.push_str("\r\n");
        i += 1;
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

fn status_of(line: &str) -> Result<u16, HttpError> {
    let bytes = line.as_bytes();
    if bytes.len() < 12 || !line.starts_with("HTTP/1.1 ") {
        return Err(HttpError::Malformed);
    }
    let mut status: u16 = 0;
    let mut i = 9;
    while i < 12 {
        let digit = bytes[i];
        if digit < b'0' || digit > b'9' {
            return Err(HttpError::Malformed);
        }
        status = status * 10 + (digit - b'0') as u16;
        i += 1;
    }
    Ok(status)
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let mut i = from;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn hex_digit(byte: u8) -> Option<usize> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as usize),
        b'a'..=b'f' => Some((byte - b'a' + 10) as usize),
        b'A'..=b'F' => Some((byte - b'A' + 10) as usize),
        _ => None,
    }
}

fn dechunk(bytes: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    let mut at = 0;
    loop {
        let line_end = match find(bytes, at, b"\r\n") {
            Some(line_end) => line_end,
            None => return Err(HttpError::Incomplete),
        };
        let mut size: usize = 0;
        let mut i = at;
        while i < line_end && bytes[i] != b';' {
            let digit = match hex_digit(bytes[i]) {
                Some(digit) => digit,
                None => return Err(HttpError::Malformed),
            };
            size = match size.checked_mul(16) {
                Some(shifted) => match shifted.checked_add(digit) {
                    Some(grown) => grown,
                    None => return Err(HttpError::Malformed),
                },
                None => return Err(HttpError::Malformed),
            };
            i += 1;
        }
        if i == at {
            return Err(HttpError::Malformed);
        }
        let start = line_end + 2;
        if size == 0 {
            return Ok(body);
        }
        if bytes.len() < start || bytes.len() - start < size || bytes.len() - start - size < 2 {
            return Err(HttpError::Incomplete);
        }
        body.extend_from_slice(&bytes[start..start + size]);
        if &bytes[start + size..start + size + 2] != b"\r\n" {
            return Err(HttpError::Malformed);
        }
        at = start + size + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: usize = 64 * 1024;

    #[test]
    fn writes_a_request() {
        let bytes = request("POST", "discord.com", "/api/v10/x", &[("Content-Type", "application/json")], b"{}");
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "POST /api/v10/x HTTP/1.1\r\nHost: discord.com\r\nConnection: close\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}"
        );
    }

    #[test]
    fn reads_a_head_and_names_where_the_body_starts() {
        let bytes = b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n\x81\x00";
        let (head, start) = read_head(bytes, MAX).unwrap();
        assert_eq!(head.status, 101);
        assert_eq!(head.header("UPGRADE"), Some("websocket"));
        assert_eq!(&bytes[start..], b"\x81\x00");
    }

    #[test]
    fn waits_for_a_whole_head_and_bounds_it() {
        let bytes = b"HTTP/1.1 200 OK\r\nA: b\r\n\r\n";
        let mut cut = 0;
        while cut < bytes.len() {
            assert_eq!(read_head(&bytes[..cut], MAX), Err(HttpError::Incomplete), "cut at {}", cut);
            cut += 1;
        }
        assert_eq!(read_head(&vec![b'x'; 65], 64), Err(HttpError::TooLong));
    }

    #[test]
    fn reads_a_body_by_its_length() {
        let response = parse_response(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nX-RateLimit-Remaining: 4\r\n\r\n{}{}extra", MAX).unwrap();
        assert_eq!(response.head.status, 200);
        assert_eq!(response.body, b"{}{}".to_vec());
        assert_eq!(response.head.header("x-ratelimit-remaining"), Some("4"));
    }

    #[test]
    fn joins_a_chunked_body() {
        let response = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n6\r\npedia \r\nE\r\nin \r\n\r\nchunks.\r\n0\r\n\r\n", MAX).unwrap();
        assert_eq!(response.body, b"Wikipedia in \r\n\r\nchunks.".to_vec());
    }

    #[test]
    fn reads_an_empty_reply() {
        let response = parse_response(b"HTTP/1.1 204 No Content\r\nDate: x\r\n\r\n", MAX).unwrap();
        assert_eq!(response.head.status, 204);
        assert!(response.body.is_empty());
    }

    #[test]
    fn never_reads_a_short_body_as_whole() {
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort", MAX), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\nshort", MAX), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n", MAX), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nab", MAX), Err(HttpError::Incomplete));
    }

    #[test]
    fn refuses_what_is_not_http() {
        assert_eq!(read_head(b"SSH-2.0\r\n\r\n", MAX), Err(HttpError::Malformed));
        assert_eq!(read_head(b"HTTP/1.1 1x1 Odd\r\n\r\n", MAX), Err(HttpError::Malformed));
        assert_eq!(read_head(b"HTTP/1.1 200 OK\r\nno colon here\r\n\r\n", MAX), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n", MAX), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabXY0\r\n\r\n", MAX), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1ffffffffffffffff\r\nab", MAX), Err(HttpError::Malformed));
    }
}
