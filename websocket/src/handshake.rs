//! The opening handshake (RFC 6455 §4.1): the HTTP/1.1 upgrade request a client sends, and the
//! check on the server's `101` reply.
//!
//! The reply is refused unless its Sec-WebSocket-Accept is the SHA-1 of our own key, so a cached
//! or misrouted HTTP response is never read as a WebSocket.

use crate::base64;
use crate::sha1::sha1;

pub const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

// A real reply is a few hundred bytes; this only bounds what a server that never ends its
// headers can make us hold.
pub const MAX_RESPONSE_HEAD: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum HandshakeError {
    Incomplete,
    TooLong,
    NotHttp,
    Status(u16),
    MissingUpgrade,
    WrongAccept,
}

pub fn key_from(nonce: &[u8; 16]) -> String {
    base64::encode(nonce)
}

pub fn accept_for(key: &str) -> String {
    let mut joined = String::new();
    joined.push_str(key);
    joined.push_str(GUID);
    base64::encode(&sha1(joined.as_bytes()))
}

pub fn request(host: &str, path: &str, key: &str) -> String {
    let mut out = String::new();
    out.push_str("GET ");
    out.push_str(path);
    out.push_str(" HTTP/1.1\r\nHost: ");
    out.push_str(host);
    out.push_str("\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ");
    out.push_str(key);
    out.push_str("\r\nSec-WebSocket-Version: 13\r\n\r\n");
    out
}

/// On success, the length of the reply's head: any bytes past it are already frames.
pub fn read_response(bytes: &[u8], key: &str) -> Result<usize, HandshakeError> {
    let end = match find_head_end(bytes) {
        Some(end) => end,
        None => {
            if bytes.len() > MAX_RESPONSE_HEAD {
                return Err(HandshakeError::TooLong);
            }
            return Err(HandshakeError::Incomplete);
        }
    };
    let head = match std::str::from_utf8(&bytes[..end]) {
        Ok(head) => head,
        Err(_) => return Err(HandshakeError::NotHttp),
    };

    let mut lines = head.split("\r\n");
    let status_line = match lines.next() {
        Some(line) => line,
        None => return Err(HandshakeError::NotHttp),
    };
    let status = status_of(status_line)?;
    if status != 101 {
        return Err(HandshakeError::Status(status));
    }

    let mut upgrade = false;
    let mut connection = false;
    let mut accept_ok = false;
    let expected = accept_for(key);
    for line in lines {
        let colon = match line.find(':') {
            Some(colon) => colon,
            None => continue,
        };
        let name = line[..colon].trim();
        let value = line[colon + 1..].trim();
        if name.eq_ignore_ascii_case("upgrade") {
            upgrade = value.eq_ignore_ascii_case("websocket");
        } else if name.eq_ignore_ascii_case("connection") {
            connection = has_token(value, "upgrade");
        } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
            accept_ok = value == expected;
        }
    }
    if !upgrade || !connection {
        return Err(HandshakeError::MissingUpgrade);
    }
    if !accept_ok {
        return Err(HandshakeError::WrongAccept);
    }
    Ok(end + 4)
}

fn find_head_end(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if bytes[i] == b'\r' && bytes[i + 1] == b'\n' && bytes[i + 2] == b'\r' && bytes[i + 3] == b'\n' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn status_of(line: &str) -> Result<u16, HandshakeError> {
    let bytes = line.as_bytes();
    if bytes.len() < 12 || !line.starts_with("HTTP/1.1 ") {
        return Err(HandshakeError::NotHttp);
    }
    let mut status: u16 = 0;
    let mut i = 9;
    while i < 12 {
        let digit = bytes[i];
        if digit < b'0' || digit > b'9' {
            return Err(HandshakeError::NotHttp);
        }
        status = status * 10 + (digit - b'0') as u16;
        i += 1;
    }
    Ok(status)
}

fn has_token(value: &str, token: &str) -> bool {
    for part in value.split(',') {
        if part.trim().eq_ignore_ascii_case(token) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

    fn reply(accept: &str) -> String {
        let mut out = String::from("HTTP/1.1 101 Switching Protocols\r\nupgrade: WebSocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Accept: ");
        out.push_str(accept);
        out.push_str("\r\n\r\n");
        out
    }

    #[test]
    fn matches_the_rfc_6455_example() {
        assert_eq!(key_from(b"the sample nonce"), KEY);
        assert_eq!(accept_for(KEY), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn writes_the_upgrade_request() {
        assert_eq!(
            request("gateway.discord.gg", "/?v=10&encoding=json", KEY),
            "GET /?v=10&encoding=json HTTP/1.1\r\nHost: gateway.discord.gg\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
    }

    #[test]
    fn accepts_a_right_reply_and_names_where_frames_start() {
        let mut bytes = reply("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=").into_bytes();
        let head = bytes.len();
        bytes.extend_from_slice(&[0x81, 0x00]);
        assert_eq!(read_response(&bytes, KEY), Ok(head));
    }

    #[test]
    fn refuses_a_wrong_accept() {
        let bytes = reply("AAAAAAAAAAAAAAAAAAAAAAAAAAA=");
        assert_eq!(read_response(bytes.as_bytes(), KEY), Err(HandshakeError::WrongAccept));
    }

    #[test]
    fn refuses_a_reply_with_no_upgrade() {
        let bytes = "HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
        assert_eq!(read_response(bytes.as_bytes(), KEY), Err(HandshakeError::MissingUpgrade));
    }

    #[test]
    fn names_a_refusing_status() {
        let bytes = "HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(read_response(bytes.as_bytes(), KEY), Err(HandshakeError::Status(400)));
    }

    #[test]
    fn waits_for_the_whole_head_and_bounds_it() {
        let full = reply("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        let bytes = full.as_bytes();
        let mut cut = 0;
        while cut < bytes.len() {
            assert_eq!(read_response(&bytes[..cut], KEY), Err(HandshakeError::Incomplete), "cut at {}", cut);
            cut += 1;
        }
        let endless = vec![b'x'; MAX_RESPONSE_HEAD + 1];
        assert_eq!(read_response(&endless, KEY), Err(HandshakeError::TooLong));
    }

    #[test]
    fn refuses_what_is_not_http() {
        assert_eq!(read_response(b"SSH-2.0-OpenSSH\r\n\r\n", KEY), Err(HandshakeError::NotHttp));
        assert_eq!(read_response(b"HTTP/1.1 1x1 Odd\r\n\r\n", KEY), Err(HandshakeError::NotHttp));
    }
}
