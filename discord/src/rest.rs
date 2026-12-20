//! REST calls to Discord through the TLS bridge's `api` socket, one connection per call.
//!
//! Only three calls are public, and the one that sends a message takes a `Reply`, so the no-pings
//! rule in `message` cannot be stepped around from outside this crate. The token goes into the
//! Authorization header and nowhere else, and every id or token put into a path is checked to be
//! one path segment, so a value from the gateway cannot turn a call into another one.
//! A 429 is waited out at most twice, for at most five seconds each.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use http::{parse_response, request, HttpError};
use json::{parse, Json};

use crate::message::Reply;

pub const SOCKET: &str = "/var/lib/rattle/run/api.sock";
const HOST: &str = "discord.com";
const USER_AGENT: &str = "DiscordBot (rattlecord, 0.1)";
const MAX_REPLY: usize = 8 << 20;
const MAX_HEAD: usize = 64 * 1024;

pub struct Rest {
    token: String,
}

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RestError {
    Bridge(String),
    Write(String),
    Read(String),
    Timeout,
    TooLarge,
    Unreadable(HttpError),
    BadPathSegment,
}

impl Rest {
    pub fn new(token: String) -> Rest {
        Rest { token }
    }

    pub fn reply(&self, interaction: &str, interaction_token: &str, reply: &Reply) -> Result<Answer, RestError> {
        let path = format!("/interactions/{}/{}/callback", segment(interaction)?, segment(interaction_token)?);
        self.send("POST", &path, Some(reply.as_json()))
    }

    pub fn put_guild_commands(&self, application: &str, guild: &str, commands: &Json) -> Result<Answer, RestError> {
        let path = format!("/applications/{}/guilds/{}/commands", segment(application)?, segment(guild)?);
        self.send("PUT", &path, Some(commands))
    }

    pub fn app_emojis(&self, application: &str) -> Result<Answer, RestError> {
        self.send("GET", &format!("/applications/{}/emojis", segment(application)?), None)
    }

    fn send(&self, method: &str, path: &str, body: Option<&Json>) -> Result<Answer, RestError> {
        let mut waits = 0;
        loop {
            let answer = self.once(method, path, body)?;
            if answer.status != 429 || waits == 2 {
                return Ok(answer);
            }
            waits += 1;
            let seconds = match parse(&answer.body) {
                Ok(value) => match value.get("retry_after") {
                    Some(Json::Number(text)) => text.parse::<f64>().unwrap_or(1.0),
                    _ => 1.0,
                },
                Err(_) => 1.0,
            };
            let capped = if seconds > 5.0 { 5.0 } else if seconds < 0.0 { 0.0 } else { seconds };
            eprintln!("rest: 429 on {} {}, waiting {:.2}s", method, path, capped);
            std::thread::sleep(Duration::from_secs_f64(capped));
        }
    }

    fn once(&self, method: &str, path: &str, body: Option<&Json>) -> Result<Answer, RestError> {
        let mut stream = match UnixStream::connect(SOCKET) {
            Ok(stream) => stream,
            Err(error) => return Err(RestError::Bridge(error.to_string())),
        };
        let mut authorization = String::from("Bot ");
        authorization.push_str(&self.token);
        let mut full_path = String::from("/api/v10");
        full_path.push_str(path);
        let payload = match body {
            Some(value) => value.to_text(),
            None => String::new(),
        };
        let mut headers = vec![("Authorization", authorization.as_str()), ("User-Agent", USER_AGENT)];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let bytes = request(method, HOST, &full_path, &headers, payload.as_bytes());
        if let Err(error) = stream.write_all(&bytes) {
            return Err(RestError::Write(error.to_string()));
        }
        if let Err(error) = stream.set_read_timeout(Some(Duration::from_secs(15))) {
            return Err(RestError::Read(error.to_string()));
        }
        let mut reply_bytes = Vec::new();
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    reply_bytes.extend_from_slice(&chunk[..count]);
                    if reply_bytes.len() > MAX_REPLY {
                        return Err(RestError::TooLarge);
                    }
                }
                Err(error) => {
                    let kind = error.kind();
                    if kind == ErrorKind::WouldBlock || kind == ErrorKind::TimedOut {
                        return Err(RestError::Timeout);
                    }
                    return Err(RestError::Read(error.to_string()));
                }
            }
        }
        match parse_response(&reply_bytes, MAX_HEAD) {
            Ok(response) => Ok(Answer {
                status: response.head.status,
                body: String::from_utf8_lossy(&response.body).to_string(),
            }),
            Err(error) => Err(RestError::Unreadable(error)),
        }
    }
}

// Snowflakes are digits and interaction tokens are base64url, so anything else means the value
// did not come from Discord as it should, and it never reaches a path.
fn segment(value: &str) -> Result<&str, RestError> {
    if value.is_empty() || value.len() > 512 {
        return Err(RestError::BadPathSegment);
    }
    for byte in value.bytes() {
        let allowed = byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte == b'.';
        if !allowed {
            return Err(RestError::BadPathSegment);
        }
    }
    if value == "." || value == ".." {
        return Err(RestError::BadPathSegment);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_value_to_one_path_segment() {
        assert_eq!(segment("1583999485397434370"), Ok("1583999485397434370"));
        assert_eq!(segment("aW50ZXJhY3Rpb246MTIz_-x.y"), Ok("aW50ZXJhY3Rpb246MTIz_-x.y"));
        assert_eq!(segment("123/../../channels/9/messages"), Err(RestError::BadPathSegment));
        assert_eq!(segment(".."), Err(RestError::BadPathSegment));
        assert_eq!(segment("a b"), Err(RestError::BadPathSegment));
        assert_eq!(segment("a?b"), Err(RestError::BadPathSegment));
        assert_eq!(segment(""), Err(RestError::BadPathSegment));
    }
}
