//! The gateway: the WebSocket handshake through the bridge's `gateway` socket, HELLO, IDENTIFY or
//! RESUME, heartbeats on Discord's interval, each dispatch handed to a `Handler`, and a new
//! connection whenever one ends in a way Discord lets us come back from.
//!
//! Every decision is a pure function, tested with no socket: `react` reads a payload,
//! `heartbeat_due` says when to beat, `remember` keeps what a resume needs, `next_step` says what
//! an ending leads to and `backoff` how long to wait. `run` only does the IO around them.
//!
//! A resume goes through the bridge's one address, gateway.discord.gg, and not the regional
//! `resume_gateway_url` Discord names, since the bot has no network to choose a host with. When
//! Discord refuses it there, op 9 arrives and the next connection identifies afresh.
//!
//! A `Handler` runs inside the loop, so a slow one delays the next heartbeat by as long as it takes.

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
// Past this many connections in a row that never reach READY or RESUMED, something outside the bot
// is broken (the bridge, the network, Discord), and retrying forever would only hide it.
const MAX_FAILED_CONNECTS: u32 = 10;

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

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Stop,
    Resume,
    Identify,
}

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Hello,
    Beat,
    Dispatch(String, Json),
    Nothing,
}

enum Received {
    Data(usize),
    Quiet,
    Closed,
}

/// What a resume sends back: the session READY named, and the last sequence seen on it.
#[derive(Debug, Clone, PartialEq)]
struct Resume {
    session_id: String,
    sequence: Option<u64>,
}

struct Session {
    interval: Duration,
    next_beat: Option<Instant>,
    sequence: Option<u64>,
    acked: bool,
}

impl Session {
    fn new(sequence: Option<u64>) -> Session {
        Session { interval: Duration::from_secs(41), next_beat: None, sequence, acked: true }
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
            Ok(Action::Hello)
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

/// Keeps what the next resume needs: READY's session id, and every sequence number after it.
fn remember(resume: &mut Option<Resume>, name: &str, data: &Json, sequence: Option<u64>) {
    if name == "READY" {
        *resume = match data.get("session_id").and_then(Json::as_str) {
            Some(id) => Some(Resume { session_id: id.to_string(), sequence }),
            None => None,
        };
        return;
    }
    if let Some(kept) = resume {
        if sequence.is_some() {
            kept.sequence = sequence;
        }
    }
}

/// What an ending leads to, by Discord's close codes. A resume with no session to resume becomes
/// an identify in `run`.
fn next_step(ended: &Ended) -> Step {
    match ended {
        Ended::Deadline => Step::Stop,
        Ended::InvalidSession { resumable: true } => Step::Resume,
        Ended::InvalidSession { resumable: false } => Step::Identify,
        Ended::Closed(Some(close)) => match close.code {
            4004 | 4010 | 4011 | 4012 | 4013 | 4014 => Step::Stop,
            4007 | 4009 | 1000 | 1001 => Step::Identify,
            _ => Step::Resume,
        },
        Ended::Closed(None) | Ended::Reconnect | Ended::Zombie | Ended::Failed(_) => Step::Resume,
    }
}

/// One second after a connection that got going, doubling with each one in a row that did not,
/// up to a minute.
fn backoff(failures: u32) -> Duration {
    if failures >= 6 {
        return Duration::from_secs(60);
    }
    Duration::from_secs(1u64 << failures)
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

fn text(value: &str) -> Json {
    Json::String(value.to_string())
}

fn sequence_json(sequence: Option<u64>) -> Json {
    match sequence {
        Some(value) => Json::Number(value.to_string()),
        None => Json::Null,
    }
}

fn identify_payload(token: &str, intents: u64) -> Json {
    let properties = Json::Object(vec![
        ("os".to_string(), text("linux")),
        ("browser".to_string(), text("rattlecord")),
        ("device".to_string(), text("rattlecord")),
    ]);
    op(
        2,
        Json::Object(vec![
            ("token".to_string(), text(token)),
            ("intents".to_string(), Json::Number(intents.to_string())),
            ("properties".to_string(), properties),
        ]),
    )
}

fn resume_payload(token: &str, resume: &Resume) -> Json {
    op(
        6,
        Json::Object(vec![
            ("token".to_string(), text(token)),
            ("session_id".to_string(), text(&resume.session_id)),
            ("seq".to_string(), sequence_json(resume.sequence)),
        ]),
    )
}

/// Runs until `seconds` pass (then closes with 1000 and returns `Ended::Deadline`), or until an
/// ending Discord does not let us come back from, which it returns.
pub fn run<H: Handler>(token: &str, intents: u64, seconds: Option<u64>, handler: &mut H) -> Ended {
    let deadline = match seconds {
        Some(seconds) => Some(Instant::now() + Duration::from_secs(seconds)),
        None => None,
    };
    let mut resume: Option<Resume> = None;
    let mut failures: u32 = 0;
    loop {
        let mut ready = false;
        let ended = match connection_loop(token, intents, deadline, &mut resume, &mut ready, handler) {
            Ok(()) => Ended::Deadline,
            Err(ended) => ended,
        };
        // A connection that got going resets the count, but still waits a second before the next:
        // an identify spends one of Discord's daily session starts, so no ending may loop at once.
        if ready {
            failures = 0;
        } else {
            failures += 1;
        }
        let step = next_step(&ended);
        if step == Step::Stop {
            return ended;
        }
        if failures >= MAX_FAILED_CONNECTS {
            eprintln!("gateway: {} connections in a row never got going; giving up", failures);
            return ended;
        }
        let mut wait = backoff(failures);
        if step == Step::Identify {
            resume = None;
            // Discord asks for a random wait of 1 to 5 seconds before identifying after op 9.
            // A failed read leaves 0, which is Discord's shortest wait, still a valid one.
            let mut byte = [0u8; 1];
            if let Ok(mut random) = Random::open() {
                if random.fill(&mut byte).is_err() {
                    byte[0] = 0;
                }
            }
            wait = wait.max(Duration::from_millis(1000 + (byte[0] as u64) * 4000 / 255));
        }
        let how = if resume.is_some() { "resume" } else { "identify" };
        println!("gateway: ended ({:?}); will {} in {} ms", ended, how, wait.as_millis());
        std::thread::sleep(wait);
    }
}

fn connection_loop<H: Handler>(
    token: &str,
    intents: u64,
    deadline: Option<Instant>,
    resume: &mut Option<Resume>,
    ready: &mut bool,
    handler: &mut H,
) -> Result<(), Ended> {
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
    let first_sequence = match resume {
        Some(kept) => kept.sequence,
        None => None,
    };
    let mut session = Session::new(first_sequence);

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
                        handle(message, &mut connection, &mut session, resume, ready, token, intents, jitter, handler)?;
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
            connection.send(&op(1, sequence_json(session.sequence)))?;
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
    resume: &mut Option<Resume>,
    ready: &mut bool,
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
                Action::Hello => match resume {
                    Some(kept) => {
                        println!("gateway: hello, resuming session at sequence {:?}", kept.sequence);
                        connection.send(&resume_payload(token, kept))?;
                    }
                    None => {
                        println!("gateway: hello, identifying");
                        connection.send(&identify_payload(token, intents))?;
                    }
                },
                Action::Beat => connection.send(&op(1, sequence_json(session.sequence)))?,
                Action::Dispatch(name, data) => {
                    remember(resume, &name, &data, session.sequence);
                    if name == "READY" || name == "RESUMED" {
                        *ready = true;
                        println!("gateway: {}", name);
                    }
                    handler.event(&name, &data);
                }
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

    fn closed(code: u16) -> Ended {
        Ended::Closed(Some(Close { code, reason: String::new() }))
    }

    #[test]
    fn hello_answers_and_places_the_first_beat_by_jitter() {
        let now = Instant::now();
        let hello = payload(r#"{"op":10,"d":{"heartbeat_interval":1000}}"#);
        let mut early = Session::new(None);
        assert_eq!(react(&mut early, &hello, now, 0), Ok(Action::Hello));
        assert_eq!(early.next_beat, Some(now));
        let mut late = Session::new(None);
        assert_eq!(react(&mut late, &hello, now, 255), Ok(Action::Hello));
        assert_eq!(late.next_beat, Some(now + Duration::from_millis(1000)));
        assert_eq!(late.interval, Duration::from_millis(1000));
    }

    #[test]
    fn refuses_a_hello_with_no_interval() {
        let mut session = Session::new(None);
        let ended = react(&mut session, &payload(r#"{"op":10,"d":{}}"#), Instant::now(), 0);
        assert!(matches!(ended, Err(Ended::Failed(_))));
    }

    #[test]
    fn hands_a_dispatch_on_and_keeps_its_sequence() {
        let mut session = Session::new(None);
        let action = react(&mut session, &payload(r#"{"op":0,"s":42,"t":"GUILD_CREATE","d":{"id":"1"}}"#), Instant::now(), 0);
        assert_eq!(action, Ok(Action::Dispatch("GUILD_CREATE".to_string(), payload(r#"{"id":"1"}"#))));
        assert_eq!(session.sequence, Some(42));
        react(&mut session, &payload(r#"{"op":11,"s":null}"#), Instant::now(), 0).unwrap();
        assert_eq!(session.sequence, Some(42));
    }

    #[test]
    fn names_why_discord_ended_the_session() {
        let mut session = Session::new(None);
        let now = Instant::now();
        assert_eq!(react(&mut session, &payload(r#"{"op":7,"d":null}"#), now, 0), Err(Ended::Reconnect));
        assert_eq!(react(&mut session, &payload(r#"{"op":9,"d":true}"#), now, 0), Err(Ended::InvalidSession { resumable: true }));
        assert_eq!(react(&mut session, &payload(r#"{"op":9,"d":false}"#), now, 0), Err(Ended::InvalidSession { resumable: false }));
        assert_eq!(react(&mut session, &payload(r#"{"op":1,"d":null}"#), now, 0), Ok(Action::Beat));
    }

    #[test]
    fn beats_on_time_and_calls_an_unanswered_beat_a_zombie() {
        let start = Instant::now();
        let mut session = Session::new(None);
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

    #[test]
    fn keeps_what_a_resume_needs() {
        let mut resume = None;
        remember(&mut resume, "GUILD_CREATE", &Json::Null, Some(3));
        assert_eq!(resume, None);
        remember(&mut resume, "READY", &payload(r#"{"session_id":"abc"}"#), Some(1));
        assert_eq!(resume, Some(Resume { session_id: "abc".to_string(), sequence: Some(1) }));
        remember(&mut resume, "GUILD_CREATE", &Json::Null, Some(7));
        assert_eq!(resume.as_ref().and_then(|kept| kept.sequence), Some(7));
        remember(&mut resume, "READY", &payload(r#"{"session_id":"next"}"#), Some(1));
        assert_eq!(resume, Some(Resume { session_id: "next".to_string(), sequence: Some(1) }));
    }

    #[test]
    fn writes_a_resume_discord_reads() {
        let resume = Resume { session_id: "abc".to_string(), sequence: Some(9) };
        assert_eq!(resume_payload("t", &resume).to_text(), r#"{"op":6,"d":{"token":"t","session_id":"abc","seq":9}}"#);
    }

    #[test]
    fn follows_discords_close_codes() {
        assert_eq!(next_step(&Ended::Deadline), Step::Stop);
        for fatal in [4004u16, 4010, 4011, 4012, 4013, 4014] {
            assert_eq!(next_step(&closed(fatal)), Step::Stop, "code {}", fatal);
        }
        for fresh in [4007u16, 4009, 1000, 1001] {
            assert_eq!(next_step(&closed(fresh)), Step::Identify, "code {}", fresh);
        }
        for again in [4000u16, 4001, 4002, 4003, 4005, 4008, 1006] {
            assert_eq!(next_step(&closed(again)), Step::Resume, "code {}", again);
        }
        assert_eq!(next_step(&Ended::InvalidSession { resumable: false }), Step::Identify);
        assert_eq!(next_step(&Ended::InvalidSession { resumable: true }), Step::Resume);
        assert_eq!(next_step(&Ended::Reconnect), Step::Resume);
        assert_eq!(next_step(&Ended::Zombie), Step::Resume);
        assert_eq!(next_step(&Ended::Closed(None)), Step::Resume);
        assert_eq!(next_step(&Ended::Failed("x".to_string())), Step::Resume);
    }

    #[test]
    fn backs_off_by_doubling_up_to_a_minute() {
        let waits: Vec<u64> = (0..9).map(|failures| backoff(failures).as_secs()).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(backoff(u32::MAX), Duration::from_secs(60));
    }
}
