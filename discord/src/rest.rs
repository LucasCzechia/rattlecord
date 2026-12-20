//! REST calls to Discord through the TLS bridge's `api` socket, one connection per call.
//!
//! The token goes into the Authorization header and nowhere else. A 429 is waited out at most
//! twice, for at most five seconds each, so a rate limit slows a call and never holds the
//! gateway loop for long; an interaction reply that waits longer has missed Discord's three
//! seconds anyway.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use json::{parse, Json};

use crate::http::{parse_response, request};

pub const SOCKET: &str = "/var/lib/rattle/run/api.sock";
const HOST: &str = "discord.com";
const USER_AGENT: &str = "DiscordBot (rattlecord, 0.1)";
const MAX_REPLY: usize = 8 << 20;

pub struct Rest {
    token: String,
}

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub body: String,
}

impl Rest {
    pub fn new(token: String) -> Rest {
        Rest { token }
    }

    pub fn send(&self, method: &str, path: &str, body: Option<&Json>) -> Result<Reply, String> {
        let mut waits = 0;
        loop {
            let reply = self.once(method, path, body)?;
            if reply.status != 429 || waits == 2 {
                return Ok(reply);
            }
            waits += 1;
            let seconds = match parse(&reply.body) {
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

    fn once(&self, method: &str, path: &str, body: Option<&Json>) -> Result<Reply, String> {
        let mut stream = match UnixStream::connect(SOCKET) {
            Ok(stream) => stream,
            Err(error) => return Err(format!("cannot reach the bridge at {}: {}", SOCKET, error)),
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
            return Err(format!("{} {}: write failed: {}", method, path, error));
        }
        if let Err(error) = stream.set_read_timeout(Some(Duration::from_secs(15))) {
            return Err(format!("cannot set a read timeout: {}", error));
        }
        let mut reply_bytes = Vec::new();
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(count) => {
                    reply_bytes.extend_from_slice(&chunk[..count]);
                    if reply_bytes.len() > MAX_REPLY {
                        return Err(format!("{} {}: reply over {} bytes", method, path, MAX_REPLY));
                    }
                }
                Err(error) => {
                    let kind = error.kind();
                    if kind == ErrorKind::WouldBlock || kind == ErrorKind::TimedOut {
                        return Err(format!("{} {}: no reply in 15 seconds", method, path));
                    }
                    return Err(format!("{} {}: read failed: {}", method, path, error));
                }
            }
        }
        match parse_response(&reply_bytes) {
            Ok(response) => Ok(Reply { status: response.status, body: String::from_utf8_lossy(&response.body).to_string() }),
            Err(error) => Err(format!("{} {}: unreadable reply: {:?}", method, path, error)),
        }
    }
}
