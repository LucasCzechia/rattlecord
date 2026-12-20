//! One gateway session: the WebSocket handshake through the bridge's `gateway` socket, HELLO,
//! IDENTIFY, heartbeats on Discord's interval, and each dispatch handed to a `Handler`.
//!
//! `run` returns on a close, a reconnect request, a refused session or a heartbeat Discord did not
//! ack; resuming is the caller's to do. A `Handler` runs inside the loop, so a slow one delays the
//! next heartbeat by as long as it takes.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use json::{parse, Json};
use websocket::frame::{decode, Decoded};
use websocket::handshake::{self, HandshakeError};
use websocket::message::{close_frame, pong_frame, text_frame, Assembler, Message};

use crate::random::Random;

pub const SOCKET: &str = "/var/lib/rattle/run/gateway.sock";
const HOST: &str = "gateway.discord.gg";
const PATH: &str = "/?v=10&encoding=json";
// READY for a bot in many servers runs to megabytes; this only bounds a broken server.
const MAX_MESSAGE: usize = 16 << 20;

pub trait Handler {
    fn event(&mut self, name: &str, data: &Json);
}

struct Connection {
    stream: UnixStream,
    random: Random,
}

impl Connection {
    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        match self.stream.write_all(bytes) {
            Ok(()) => Ok(()),
            Err(error) => Err(format!("write failed: {}", error)),
        }
    }

    fn send(&mut self, payload: &Json) -> Result<(), String> {
        let frame = text_frame(&payload.to_text(), self.random.mask()?);
        self.write(&frame)
    }
}

struct Session {
    interval: Duration,
    next_beat: Option<Instant>,
    sequence: Option<u64>,
    acked: bool,
}

fn op(code: u64, data: Json) -> Json {
    Json::Object(vec![("op".to_string(), Json::Number(code.to_string())), ("d".to_string(), data)])
}

/// Runs until the session ends, or for `seconds` and then closes with 1000.
pub fn run<H: Handler>(token: &str, intents: u64, seconds: Option<u64>, handler: &mut H) -> Result<(), String> {
    let mut random = Random::open()?;
    let stream = match UnixStream::connect(SOCKET) {
        Ok(stream) => stream,
        Err(error) => return Err(format!("cannot reach the bridge at {}: {}", SOCKET, error)),
    };
    let mut nonce = [0u8; 16];
    random.fill(&mut nonce)?;
    let mut connection = Connection { stream, random };

    let key = handshake::key_from(&nonce);
    connection.write(handshake::request(HOST, PATH, &key).as_bytes())?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let count = read_some(&mut connection.stream, &mut chunk, Duration::from_secs(10))?;
        if count == 0 {
            return Err("the gateway closed during the handshake".to_string());
        }
        if count == usize::MAX {
            return Err("no handshake reply in 10 seconds".to_string());
        }
        buffer.extend_from_slice(&chunk[..count]);
        match handshake::read_response(&buffer, &key) {
            Ok(head) => {
                buffer = buffer[head..].to_vec();
                break;
            }
            Err(HandshakeError::Incomplete) => {}
            Err(error) => return Err(format!("handshake refused: {:?}", error)),
        }
    }
    println!("gateway: connected, accept checked against our key");

    let mut assembler = Assembler::new(MAX_MESSAGE);
    let deadline = match seconds {
        Some(seconds) => Some(Instant::now() + Duration::from_secs(seconds)),
        None => None,
    };
    let mut session = Session { interval: Duration::from_secs(41), next_beat: None, sequence: None, acked: true };

    loop {
        loop {
            match decode(&buffer, MAX_MESSAGE) {
                Ok(Decoded::Frame(frame, used)) => {
                    buffer = buffer[used..].to_vec();
                    let message = match assembler.push(frame) {
                        Ok(message) => message,
                        Err(error) => return Err(format!("bad message: {:?}", error)),
                    };
                    if let Some(message) = message {
                        handle(message, &mut connection, &mut session, token, intents, handler)?;
                    }
                }
                Ok(Decoded::NeedMore) => break,
                Err(error) => return Err(format!("bad frame: {:?}", error)),
            }
        }

        let now = Instant::now();
        if let Some(end) = deadline {
            if now >= end {
                let close = close_frame(1000, connection.random.mask()?);
                connection.write(&close)?;
                println!("gateway: closed with 1000 at the deadline");
                return Ok(());
            }
        }
        if let Some(at) = session.next_beat {
            if now >= at {
                if !session.acked {
                    return Err("no ack for the last heartbeat: the connection is a zombie".to_string());
                }
                beat(&mut connection, &session)?;
                session.acked = false;
                session.next_beat = Some(at + session.interval);
            }
        }

        let mut wake = now + Duration::from_secs(60);
        if let Some(end) = deadline {
            if end < wake {
                wake = end;
            }
        }
        if let Some(at) = session.next_beat {
            if at < wake {
                wake = at;
            }
        }
        let wait = wake.saturating_duration_since(Instant::now()).max(Duration::from_millis(5));
        let count = read_some(&mut connection.stream, &mut chunk, wait)?;
        if count == usize::MAX {
            continue;
        }
        if count == 0 {
            return Err("the gateway closed the socket".to_string());
        }
        buffer.extend_from_slice(&chunk[..count]);
    }
}

// usize::MAX means the wait ran out with nothing read.
fn read_some(stream: &mut UnixStream, chunk: &mut [u8], wait: Duration) -> Result<usize, String> {
    if let Err(error) = stream.set_read_timeout(Some(wait)) {
        return Err(format!("cannot set a read timeout: {}", error));
    }
    match stream.read(chunk) {
        Ok(count) => Ok(count),
        Err(error) => {
            let kind = error.kind();
            if kind == ErrorKind::WouldBlock || kind == ErrorKind::TimedOut {
                return Ok(usize::MAX);
            }
            Err(format!("read failed: {}", error))
        }
    }
}

fn beat(connection: &mut Connection, session: &Session) -> Result<(), String> {
    let sequence = match session.sequence {
        Some(value) => Json::Number(value.to_string()),
        None => Json::Null,
    };
    connection.send(&op(1, sequence))
}

fn identify(connection: &mut Connection, token: &str, intents: u64) -> Result<(), String> {
    let text = |value: &str| Json::String(value.to_string());
    let properties = Json::Object(vec![
        ("os".to_string(), text("linux")),
        ("browser".to_string(), text("rattlecord")),
        ("device".to_string(), text("rattlecord")),
    ]);
    let data = Json::Object(vec![
        ("token".to_string(), text(token)),
        ("intents".to_string(), Json::Number(intents.to_string())),
        ("properties".to_string(), properties),
    ]);
    connection.send(&op(2, data))
}

fn handle<H: Handler>(
    message: Message,
    connection: &mut Connection,
    session: &mut Session,
    token: &str,
    intents: u64,
    handler: &mut H,
) -> Result<(), String> {
    match message {
        Message::Text(text) => {
            let value = match parse(&text) {
                Ok(value) => value,
                Err(error) => return Err(format!("unreadable payload at byte {}: {:?}", error.at, error.kind)),
            };
            if let Some(sequence) = value.get("s").and_then(Json::as_u64) {
                session.sequence = Some(sequence);
            }
            match value.get("op").and_then(Json::as_u64) {
                Some(10) => {
                    let interval = match value.get("d").and_then(|data| data.get("heartbeat_interval")).and_then(Json::as_u64) {
                        Some(ms) => Duration::from_millis(ms),
                        None => return Err("HELLO with no heartbeat_interval".to_string()),
                    };
                    let mut jitter = [0u8; 1];
                    connection.random.fill(&mut jitter)?;
                    session.interval = interval;
                    session.next_beat = Some(Instant::now() + interval.mul_f64(jitter[0] as f64 / 255.0));
                    println!("gateway: hello, heartbeat every {} ms", interval.as_millis());
                    identify(connection, token, intents)?;
                }
                Some(11) => session.acked = true,
                Some(1) => beat(connection, session)?,
                Some(0) => {
                    let name = value.get("t").and_then(Json::as_str).unwrap_or("");
                    match value.get("d") {
                        Some(data) => handler.event(name, data),
                        None => handler.event(name, &Json::Null),
                    }
                }
                Some(7) => return Err("Discord asked us to reconnect (op 7)".to_string()),
                Some(9) => return Err("Discord refused the session (op 9)".to_string()),
                _ => {}
            }
        }
        Message::Ping(payload) => {
            let pong = pong_frame(&payload, connection.random.mask()?);
            connection.write(&pong)?;
        }
        Message::Close(close) => return Err(format!("the gateway closed: {:?}", close)),
        Message::Pong(_) | Message::Binary(_) => {}
    }
    Ok(())
}
