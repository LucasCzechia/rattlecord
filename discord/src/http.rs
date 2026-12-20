//! HTTP/1.1 for REST, with no IO: `request` writes one and `parse_response` reads a whole reply
//! read to the end of the connection (every request says `Connection: close`).
//!
//! Discord may send a body chunked, so `parse_response` joins chunks; a declared length or chunk
//! the bytes do not reach is `Incomplete`, never a short body read as whole.

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HttpError {
    Incomplete,
    Malformed,
}

impl Response {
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

pub fn parse_response(bytes: &[u8]) -> Result<Response, HttpError> {
    let end = match find(bytes, 0, b"\r\n\r\n") {
        Some(end) => end,
        None => return Err(HttpError::Incomplete),
    };
    let head = match std::str::from_utf8(&bytes[..end]) {
        Ok(head) => head,
        Err(_) => return Err(HttpError::Malformed),
    };
    let mut lines = head.split("\r\n");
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
    let mut response = Response { status, headers, body: Vec::new() };
    let rest = &bytes[end + 4..];

    let chunked = match response.header("transfer-encoding") {
        Some(value) => value.eq_ignore_ascii_case("chunked"),
        None => false,
    };
    if chunked {
        response.body = dechunk(rest)?;
    } else if let Some(length) = response.header("content-length") {
        let length = match length.parse::<usize>() {
            Ok(length) => length,
            Err(_) => return Err(HttpError::Malformed),
        };
        if rest.len() < length {
            return Err(HttpError::Incomplete);
        }
        response.body = rest[..length].to_vec();
    } else {
        response.body = rest.to_vec();
    }
    Ok(response)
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
            let digit = match bytes[i] {
                byte @ b'0'..=b'9' => (byte - b'0') as usize,
                byte @ b'a'..=b'f' => (byte - b'a' + 10) as usize,
                byte @ b'A'..=b'F' => (byte - b'A' + 10) as usize,
                _ => return Err(HttpError::Malformed),
            };
            size = match size.checked_mul(16).and_then(|shifted| shifted.checked_add(digit)) {
                Some(grown) => grown,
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

    #[test]
    fn writes_a_request() {
        let bytes = request("POST", "discord.com", "/api/v10/x", &[("Content-Type", "application/json")], b"{}");
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "POST /api/v10/x HTTP/1.1\r\nHost: discord.com\r\nConnection: close\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}"
        );
    }

    #[test]
    fn reads_a_body_by_its_length() {
        let response = parse_response(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\nX-RateLimit-Remaining: 4\r\n\r\n{}{}extra").unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"{}{}".to_vec());
        assert_eq!(response.header("x-ratelimit-remaining"), Some("4"));
    }

    #[test]
    fn joins_a_chunked_body() {
        let response = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\nWiki\r\n6\r\npedia \r\nE\r\nin \r\n\r\nchunks.\r\n0\r\n\r\n").unwrap();
        assert_eq!(response.body, b"Wikipedia in \r\n\r\nchunks.".to_vec());
    }

    #[test]
    fn reads_an_empty_reply() {
        let response = parse_response(b"HTTP/1.1 204 No Content\r\nDate: x\r\n\r\n").unwrap();
        assert_eq!(response.status, 204);
        assert!(response.body.is_empty());
    }

    #[test]
    fn never_reads_a_short_body_as_whole() {
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort"), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\nshort"), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n"), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nab"), Err(HttpError::Incomplete));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1ffffffffffffffff\r\nab"), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\n"), Err(HttpError::Incomplete));
    }

    #[test]
    fn refuses_what_is_not_http() {
        assert_eq!(parse_response(b"SSH-2.0\r\n\r\n"), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nno colon here\r\n\r\n"), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"), Err(HttpError::Malformed));
        assert_eq!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabXY0\r\n\r\n"), Err(HttpError::Malformed));
    }
}
