//! One gateway session: the WebSocket handshake through the bridge's `gateway` socket, HELLO,
//! IDENTIFY, heartbeats on Discord's interval, and each dispatch handed to a `Handler`.
//!
//! What a payload means is decided by `react` and when to beat by `heartbeat_due`, both pure, so
//! they are tested with no socket; `run` only reads, writes and calls them. `run` returns why the
//! session ended, and resuming is the caller's to do. A `Handler` runs inside the loop, so a slow
//! one delays the next heartbeat by as long as it takes.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use json::{parse, Json};
use websocket::frame::{decode, Decoded};
use websocket::handshake::{self, HandshakeError};
use websocket::message::{close_frame, pong_frame, text_frame, Assembler, Close, Message};

use crate::random::Random;

pub const SOCKET: &str = "/var/lib/rattle/run/gateway.sock";
const HOST: &str = "gateway.discord.gg";
const PATH: &str = "/?v=10&encoding=json";
// READY for a bot in many servers runs to megabytes; this only bounds a broken server.
const MAX_MESSAGE: usize = 16 << 20;

pub trait Handler {
    fn event(&mut self, name: &str, data: &Json);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    Deadline,
    Reconnect,
    InvalidSession { resumable: bool },
    Closed(Option<Close>),
    Zombie,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Identify,
    Beat,
    Dispatch(String, Json),
    Nothing,
}

enum Received {
    Data(usize),
    Quiet,
    Closed,
}

struct Session {
    interval: Duration,
    next_beat: Option<Instant>,
    sequence: Option<u64>,
    acked: bool,
}

impl Session {
    fn new() -> Session {
        Session { interval: Duration::from_secs(41), next_beat: None, sequence: None, acked: true }
    }
}

fn failed(what: &str, error: std::io::Error) -> Ended {
    Ended::Failed(format!("{}: {}", what, error))
}

/// What one gateway payload asks for. `jitter` (0 to 255) places the first heartbeat a random
/// fraction into the interval, as Discord asks, so many clients do not beat in step.
fn react(session: &mut Session, payload: &Json, now: Instant, jitter: u8) -> Result<Action, Ended> {
    if let Some(sequence) = payload.get("s").and_then(Json::as_u64) {
        session.sequence = Some(sequence);
    }
    match payload.get("op").and_then(Json::as_u64) {
        Some(10) => {
            let interval = match payload.get("d").and_then(|data| data.get("heartbeat_interval")).and_then(Json::as_u64) {
                Some(ms) => Duration::from_millis(ms),
                None => return Err(Ended::Failed("HELLO with no heartbeat_interval".to_string())),
            };
            session.interval = interval;
            session.next_beat = Some(now + interval.mul_f64(jitter as f64 / 255.0));
            Ok(Action::Identify)
        }
        Some(11) => {
            session.acked = true;
            Ok(Action::Nothing)
        }
        Some(1) => Ok(Action::Beat),
        Some(0) => {
            let name = payload.get("t").and_then(Json::as_str).unwrap_or("").to_string();
            let data = match payload.get("d") {
                Some(data) => data.clone(),
                None => Json::Null,
            };
            Ok(Action::Dispatch(name, data))
        }
        Some(7) => Err(Ended::Reconnect),
        Some(9) => {
            let resumable = payload.get("d").and_then(Json::as_bool).unwrap_or(false);
            Err(Ended::InvalidSession { resumable })
        }
        _ => Ok(Action::Nothing),
    }
}

/// Whether a heartbeat is due now. One that comes due before the last was acked means Discord
/// stopped answering: the connection is a zombie, and staying on it would miss every event.
fn heartbeat_due(session: &mut Session, now: Instant) -> Result<bool, Ended> {
    let at = match session.next_beat {
        Some(at) => at,
        None => return Ok(false),
    };
    if now < at {
        return Ok(false);
    }
    if !session.acked {
        return Err(Ended::Zombie);
    }
    session.acked = false;
    session.next_beat = Some(at + session.interval);
    Ok(true)
}

struct Connection {
    stream: UnixStream,
    random: Random,
}

impl Connection {
    fn write(&mut self, bytes: &[u8]) -> Result<(), Ended> {
        match self.stream.write_all(bytes) {
            Ok(()) => Ok(()),
            Err(error) => Err(failed("write failed", error)),
        }
    }

    fn mask(&mut self) -> Result<[u8; 4], Ended> {
        match self.random.mask() {
            Ok(mask) => Ok(mask),
            Err(problem) => Err(Ended::Failed(problem)),
        }
    }

    fn send(&mut self, payload: &Json) -> Result<(), Ended> {
        let frame = text_frame(&payload.to_text(), self.mask()?);
        self.write(&frame)
    }

    fn read(&mut self, chunk: &mut [u8], wait: Duration) -> Result<Received, Ended> {
        if let Err(error) = self.stream.set_read_timeout(Some(wait)) {
            return Err(failed("cannot set a read timeout", error));
        }
        match self.stream.read(chunk) {
            Ok(0) => Ok(Received::Closed),
            Ok(count) => Ok(Received::Data(count)),
            Err(error) => {
                let kind = error.kind();
                if kind == ErrorKind::WouldBlock || kind == ErrorKind::TimedOut {
                    return Ok(Received::Quiet);
                }
                Err(failed("read failed", error))
            }
        }
    }
}

fn op(code: u64, data: Json) -> Json {
    Json::Object(vec![("op".to_string(), Json::Number(code.to_string())), ("d".to_string(), data)])
}

fn beat(connection: &mut Connection, session: &Session) -> Result<(), Ended> {
    let sequence = match session.sequence {
        Some(value) => Json::Number(value.to_string()),
        None => Json::Null,
    };
    connection.send(&op(1, sequence))
}

fn identify(connection: &mut Connection, token: &str, intents: u64) -> Result<(), Ended> {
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

/// Runs until the session ends, or for `seconds` and then closes with 1000 (`Ended::Deadline`).
pub fn run<H: Handler>(token: &str, intents: u64, seconds: Option<u64>, handler: &mut H) -> Ended {
    match session_loop(token, intents, seconds, handler) {
        Ok(()) => Ended::Deadline,
        Err(ended) => ended,
    }
}

fn session_loop<H: Handler>(token: &str, intents: u64, seconds: Option<u64>, handler: &mut H) -> Result<(), Ended> {
    let mut random = match Random::open() {
        Ok(random) => random,
        Err(problem) => return Err(Ended::Failed(problem)),
    };
    let mut nonce = [0u8; 17];
    if let Err(problem) = random.fill(&mut nonce) {
        return Err(Ended::Failed(problem));
    }
    let jitter = nonce[16];
    let mut key_bytes = [0u8; 16];
    key_bytes.copy_from_slice(&nonce[..16]);
    let stream = match UnixStream::connect(SOCKET) {
        Ok(stream) => stream,
        Err(error) => return Err(failed(&format!("cannot reach the bridge at {}", SOCKET), error)),
    };
    let mut connection = Connection { stream, random };

    let key = handshake::key_from(&key_bytes);
    connection.write(handshake::request(HOST, PATH, &key).as_bytes())?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match connection.read(&mut chunk, Duration::from_secs(10))? {
            Received::Data(count) => buffer.extend_from_slice(&chunk[..count]),
            Received::Quiet => return Err(Ended::Failed("no handshake reply in 10 seconds".to_string())),
            Received::Closed => return Err(Ended::Failed("the gateway closed during the handshake".to_string())),
        }
        match handshake::read_response(&buffer, &key) {
            Ok(head) => {
                buffer.drain(..head);
                break;
            }
            Err(HandshakeError::Incomplete) => {}
            Err(error) => return Err(Ended::Failed(format!("handshake refused: {:?}", error))),
        }
    }
    println!("gateway: connected, accept checked against our key");

    let mut assembler = Assembler::new(MAX_MESSAGE);
    let deadline = match seconds {
        Some(seconds) => Some(Instant::now() + Duration::from_secs(seconds)),
        None => None,
    };
    let mut session = Session::new();

    loop {
        // Frames are read at an offset and the buffer is compacted once per read, so a burst of
        // frames costs one copy and not one per frame.
        let mut start = 0;
        loop {
            match decode(&buffer[start..], MAX_MESSAGE) {
                Ok(Decoded::Frame(frame, used)) => {
                    start += used;
                    let message = match assembler.push(frame) {
                        Ok(message) => message,
                        Err(error) => return Err(Ended::Failed(format!("bad message: {:?}", error))),
                    };
                    if let Some(message) = message {
                        handle(message, &mut connection, &mut session, token, intents, jitter, handler)?;
                    }
                }
                Ok(Decoded::NeedMore) => break,
                Err(error) => return Err(Ended::Failed(format!("bad frame: {:?}", error))),
            }
        }
        buffer.drain(..start);

        let now = Instant::now();
        if let Some(end) = deadline {
            if now >= end {
                let close = close_frame(1000, connection.mask()?);
                connection.write(&close)?;
                println!("gateway: closed with 1000 at the deadline");
                return Ok(());
            }
        }
        if heartbeat_due(&mut session, now)? {
            beat(&mut connection, &session)?;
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
        match connection.read(&mut chunk, wait)? {
            Received::Data(count) => buffer.extend_from_slice(&chunk[..count]),
            Received::Quiet => {}
            Received::Closed => return Err(Ended::Failed("the gateway closed the socket".to_string())),
        }
    }
}

fn handle<H: Handler>(
    message: Message,
    connection: &mut Connection,
    session: &mut Session,
    token: &str,
    intents: u64,
    jitter: u8,
    handler: &mut H,
) -> Result<(), Ended> {
    match message {
        Message::Text(text) => {
            let payload = match parse(&text) {
                Ok(payload) => payload,
                Err(error) => {
                    return Err(Ended::Failed(format!("unreadable payload at byte {}: {:?}", error.at, error.kind)))
                }
            };
            match react(session, &payload, Instant::now(), jitter)? {
                Action::Identify => {
                    println!("gateway: hello, heartbeat every {} ms", session.interval.as_millis());
                    identify(connection, token, intents)?;
                }
                Action::Beat => beat(connection, session)?,
                Action::Dispatch(name, data) => handler.event(&name, &data),
                Action::Nothing => {}
            }
        }
        Message::Ping(payload) => {
            let pong = pong_frame(&payload, connection.mask()?);
            connection.write(&pong)?;
        }
        Message::Close(close) => return Err(Ended::Closed(close)),
        Message::Pong(_) | Message::Binary(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(text: &str) -> Json {
        parse(text).unwrap()
    }

    #[test]
    fn hello_identifies_and_places_the_first_beat_by_jitter() {
        let now = Instant::now();
        let hello = payload(r#"{"op":10,"d":{"heartbeat_interval":1000}}"#);
        let mut early = Session::new();
        assert_eq!(react(&mut early, &hello, now, 0), Ok(Action::Identify));
        assert_eq!(early.next_beat, Some(now));
        let mut late = Session::new();
        assert_eq!(react(&mut late, &hello, now, 255), Ok(Action::Identify));
        assert_eq!(late.next_beat, Some(now + Duration::from_millis(1000)));
        assert_eq!(late.interval, Duration::from_millis(1000));
    }

    #[test]
    fn refuses_a_hello_with_no_interval() {
        let mut session = Session::new();
        let ended = react(&mut session, &payload(r#"{"op":10,"d":{}}"#), Instant::now(), 0);
        assert!(matches!(ended, Err(Ended::Failed(_))));
    }

    #[test]
    fn hands_a_dispatch_on_and_keeps_its_sequence() {
        let mut session = Session::new();
        let action = react(&mut session, &payload(r#"{"op":0,"s":42,"t":"GUILD_CREATE","d":{"id":"1"}}"#), Instant::now(), 0);
        assert_eq!(action, Ok(Action::Dispatch("GUILD_CREATE".to_string(), payload(r#"{"id":"1"}"#))));
        assert_eq!(session.sequence, Some(42));
        react(&mut session, &payload(r#"{"op":11,"s":null}"#), Instant::now(), 0).unwrap();
        assert_eq!(session.sequence, Some(42));
    }

    #[test]
    fn names_why_discord_ended_the_session() {
        let mut session = Session::new();
        let now = Instant::now();
        assert_eq!(react(&mut session, &payload(r#"{"op":7,"d":null}"#), now, 0), Err(Ended::Reconnect));
        assert_eq!(react(&mut session, &payload(r#"{"op":9,"d":true}"#), now, 0), Err(Ended::InvalidSession { resumable: true }));
        assert_eq!(react(&mut session, &payload(r#"{"op":9,"d":false}"#), now, 0), Err(Ended::InvalidSession { resumable: false }));
        assert_eq!(react(&mut session, &payload(r#"{"op":1,"d":null}"#), now, 0), Ok(Action::Beat));
    }

    #[test]
    fn beats_on_time_and_calls_an_unanswered_beat_a_zombie() {
        let start = Instant::now();
        let mut session = Session::new();
        assert_eq!(heartbeat_due(&mut session, start), Ok(false));
        react(&mut session, &payload(r#"{"op":10,"d":{"heartbeat_interval":1000}}"#), start, 0).unwrap();

        assert_eq!(heartbeat_due(&mut session, start), Ok(true));
        assert!(!session.acked);
        assert_eq!(session.next_beat, Some(start + Duration::from_millis(1000)));
        assert_eq!(heartbeat_due(&mut session, start + Duration::from_millis(999)), Ok(false));

        react(&mut session, &payload(r#"{"op":11}"#), start, 0).unwrap();
        assert_eq!(heartbeat_due(&mut session, start + Duration::from_millis(1000)), Ok(true));
        assert_eq!(heartbeat_due(&mut session, start + Duration::from_millis(2000)), Err(Ended::Zombie));
    }
}
