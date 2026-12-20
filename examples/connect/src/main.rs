//! Connects to Discord's gateway, identifies, and prints what arrives, heartbeating on Discord's
//! interval, for as many seconds as its one argument says (60 by default), then closes with 1000.
//!
//! It has no network: it reaches Discord through the TLS bridge's Unix socket, and reads its token
//! from the credential systemd hands it. It never prints the token, or READY's session fields.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use json::{parse, Json};
use websocket::frame::{decode, Decoded};
use websocket::handshake::{self, HandshakeError};
use websocket::message::{close_frame, pong_frame, text_frame, Assembler, Message};

const SOCKET: &str = "/var/lib/rattle/run/gateway.sock";
const HOST: &str = "gateway.discord.gg";
const PATH: &str = "/?v=10&encoding=json";
// READY for a bot in many servers runs to megabytes; this only bounds a broken server.
const MAX_MESSAGE: usize = 16 << 20;
const GUILDS_INTENT: u64 = 1;

struct Random {
    source: std::fs::File,
}

impl Random {
    fn open() -> Result<Random, String> {
        match std::fs::File::open("/dev/urandom") {
            Ok(source) => Ok(Random { source }),
            Err(error) => Err(format!("cannot open /dev/urandom: {}", error)),
        }
    }

    fn fill(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        match self.source.read_exact(bytes) {
            Ok(()) => Ok(()),
            Err(error) => Err(format!("cannot read /dev/urandom: {}", error)),
        }
    }

    fn mask(&mut self) -> Result<[u8; 4], String> {
        let mut mask = [0u8; 4];
        self.fill(&mut mask)?;
        Ok(mask)
    }
}

struct Gateway {
    stream: UnixStream,
    random: Random,
}

impl Gateway {
    fn send_text(&mut self, text: &str) -> Result<(), String> {
        let frame = text_frame(text, self.random.mask()?);
        self.write(&frame)
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        match self.stream.write_all(bytes) {
            Ok(()) => Ok(()),
            Err(error) => Err(format!("write failed: {}", error)),
        }
    }
}

fn main() {
    let mut seconds = 60;
    if let Some(argument) = std::env::args().nth(1) {
        match argument.parse::<u64>() {
            Ok(value) => seconds = value,
            Err(_) => {
                eprintln!("connect: the argument is a number of seconds, not {:?}", argument);
                std::process::exit(2);
            }
        }
    }
    if let Err(message) = run(seconds) {
        eprintln!("connect: {}", message);
        std::process::exit(1);
    }
}

fn read_token() -> Result<String, String> {
    let folder = match std::env::var("CREDENTIALS_DIRECTORY") {
        Ok(folder) => folder,
        Err(_) => return Err("no CREDENTIALS_DIRECTORY: run it with RATTLE_TOKEN=1".to_string()),
    };
    match std::fs::read_to_string(format!("{}/token", folder)) {
        Ok(text) => Ok(text.trim().to_string()),
        Err(error) => Err(format!("cannot read the token credential: {}", error)),
    }
}

fn run(seconds: u64) -> Result<(), String> {
    let token = read_token()?;
    let mut random = Random::open()?;
    let stream = match UnixStream::connect(SOCKET) {
        Ok(stream) => stream,
        Err(error) => return Err(format!("cannot reach the bridge at {}: {}", SOCKET, error)),
    };
    let mut nonce = [0u8; 16];
    random.fill(&mut nonce)?;
    let mut gateway = Gateway { stream, random };

    let key = handshake::key_from(&nonce);
    gateway.write(handshake::request(HOST, PATH, &key).as_bytes())?;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let count = read_some(&mut gateway.stream, &mut chunk, Duration::from_secs(10))?;
        if count == 0 {
            return Err("the gateway closed during the handshake".to_string());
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
    println!("connected · 101 Switching Protocols · accept checked against our key");

    let mut assembler = Assembler::new(MAX_MESSAGE);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut state = Session { interval: None, next_beat: None, sequence: None, acked: true };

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
                        handle(message, &mut gateway, &mut state, &token)?;
                    }
                }
                Ok(Decoded::NeedMore) => break,
                Err(error) => return Err(format!("bad frame: {:?}", error)),
            }
        }

        let now = Instant::now();
        if now >= deadline {
            let close = close_frame(1000, gateway.random.mask()?);
            gateway.write(&close)?;
            println!("closed with 1000 after {} seconds", seconds);
            return Ok(());
        }
        if let Some(at) = state.next_beat {
            if now >= at {
                if !state.acked {
                    return Err("no ack for the last heartbeat: the connection is a zombie".to_string());
                }
                beat(&mut gateway, &state)?;
                state.acked = false;
                state.next_beat = Some(at + state.interval.unwrap_or(Duration::from_secs(41)));
            }
        }

        let mut wake = deadline;
        if let Some(at) = state.next_beat {
            if at < wake {
                wake = at;
            }
        }
        let wait = wake.saturating_duration_since(Instant::now()).max(Duration::from_millis(5));
        let count = read_some(&mut gateway.stream, &mut chunk, wait)?;
        if count == usize::MAX {
            continue;
        }
        if count == 0 {
            return Err("the gateway closed the socket".to_string());
        }
        buffer.extend_from_slice(&chunk[..count]);
    }
}

struct Session {
    interval: Option<Duration>,
    next_beat: Option<Instant>,
    sequence: Option<u64>,
    acked: bool,
}

// usize::MAX means the wait ran out with nothing read.
fn read_some(stream: &mut UnixStream, chunk: &mut [u8], wait: Duration) -> Result<usize, String> {
    if let Err(error) = stream.set_read_timeout(Some(wait)) {
        return Err(format!("cannot set a read timeout: {}", error));
    }
    match stream.read(chunk) {
        Ok(count) => Ok(count),
        Err(error) => match error.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => Ok(usize::MAX),
            _ => Err(format!("read failed: {}", error)),
        },
    }
}

fn beat(gateway: &mut Gateway, state: &Session) -> Result<(), String> {
    let sequence = match state.sequence {
        Some(value) => Json::Number(value.to_string()),
        None => Json::Null,
    };
    let payload = Json::Object(vec![("op".to_string(), Json::Number("1".to_string())), ("d".to_string(), sequence)]);
    gateway.send_text(&payload.to_text())?;
    println!("→ heartbeat (sequence {:?})", state.sequence);
    Ok(())
}

fn identify(gateway: &mut Gateway, token: &str) -> Result<(), String> {
    let text = |value: &str| Json::String(value.to_string());
    let properties = Json::Object(vec![
        ("os".to_string(), text("linux")),
        ("browser".to_string(), text("rattlecord")),
        ("device".to_string(), text("rattlecord")),
    ]);
    let data = Json::Object(vec![
        ("token".to_string(), text(token)),
        ("intents".to_string(), Json::Number(GUILDS_INTENT.to_string())),
        ("properties".to_string(), properties),
    ]);
    let payload = Json::Object(vec![("op".to_string(), Json::Number("2".to_string())), ("d".to_string(), data)]);
    gateway.send_text(&payload.to_text())?;
    println!("→ identify (intents {})", GUILDS_INTENT);
    Ok(())
}

fn handle(message: Message, gateway: &mut Gateway, state: &mut Session, token: &str) -> Result<(), String> {
    match message {
        Message::Text(text) => {
            let value = match parse(&text) {
                Ok(value) => value,
                Err(error) => return Err(format!("unreadable payload at byte {}: {:?}", error.at, error.kind)),
            };
            if let Some(sequence) = value.get("s").and_then(Json::as_u64) {
                state.sequence = Some(sequence);
            }
            match value.get("op").and_then(Json::as_u64) {
                Some(10) => {
                    let interval = match value.get("d").and_then(|data| data.get("heartbeat_interval")).and_then(Json::as_u64) {
                        Some(ms) => ms,
                        None => return Err("HELLO with no heartbeat_interval".to_string()),
                    };
                    println!("← hello · heartbeat every {} ms", interval);
                    let mut jitter = [0u8; 1];
                    gateway.random.fill(&mut jitter)?;
                    let interval = Duration::from_millis(interval);
                    state.interval = Some(interval);
                    state.next_beat = Some(Instant::now() + interval.mul_f64(jitter[0] as f64 / 255.0));
                    identify(gateway, token)?;
                }
                Some(11) => {
                    state.acked = true;
                    println!("← heartbeat ack");
                }
                Some(1) => {
                    println!("← heartbeat asked for");
                    beat(gateway, state)?;
                }
                Some(0) => dispatch(&value, text.len()),
                Some(7) => return Err("Discord asked us to reconnect (op 7)".to_string()),
                Some(9) => return Err("Discord refused the session (op 9)".to_string()),
                other => println!("← op {:?}, {} bytes", other, text.len()),
            }
        }
        Message::Ping(payload) => {
            let pong = pong_frame(&payload, gateway.random.mask()?);
            gateway.write(&pong)?;
        }
        Message::Close(close) => return Err(format!("the gateway closed: {:?}", close)),
        Message::Pong(_) | Message::Binary(_) => {}
    }
    Ok(())
}

fn dispatch(value: &Json, size: usize) {
    let name = value.get("t").and_then(Json::as_str).unwrap_or("?");
    let data = value.get("d");
    match name {
        "READY" => {
            let user = data.and_then(|it| it.get("user"));
            let username = user.and_then(|it| it.get("username")).and_then(Json::as_str).unwrap_or("?");
            let guilds = match data.and_then(|it| it.get("guilds")) {
                Some(Json::Array(items)) => items.len(),
                _ => 0,
            };
            println!("← READY · logged in as {} · in {} servers · {} bytes", username, guilds, size);
        }
        "GUILD_CREATE" => {
            let server = data.and_then(|it| it.get("name")).and_then(Json::as_str).unwrap_or("?");
            println!("← GUILD_CREATE · {}", server);
        }
        _ => println!("← {} · {} bytes", name, size),
    }
}
