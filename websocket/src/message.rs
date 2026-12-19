//! Messages (RFC 6455 §5.4 and §5.5): `Assembler` puts fragments back together, and the frame
//! builders here are the only way this crate sends.
//!
//! A control frame may arrive between two fragments of a message, so `push` hands it straight
//! back and keeps the half-built message. A text message is checked as UTF-8 only once whole,
//! since a fragment may end inside a character.

use crate::frame::{encode, Frame, Opcode};

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<Close>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Close {
    pub code: u16,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MessageError {
    UnexpectedContinuation,
    Interleaved,
    TooLarge,
    InvalidUtf8,
    BadClose,
}

pub struct Assembler {
    pending: Option<Opcode>,
    parts: Vec<u8>,
    max_message: usize,
}

impl Assembler {
    pub fn new(max_message: usize) -> Assembler {
        Assembler { pending: None, parts: Vec::new(), max_message }
    }

    pub fn push(&mut self, frame: Frame) -> Result<Option<Message>, MessageError> {
        match frame.opcode {
            Opcode::Ping => return Ok(Some(Message::Ping(frame.payload))),
            Opcode::Pong => return Ok(Some(Message::Pong(frame.payload))),
            Opcode::Close => return Ok(Some(close_of(&frame.payload)?)),
            Opcode::Continuation => {
                if self.pending.is_none() {
                    return Err(MessageError::UnexpectedContinuation);
                }
            }
            Opcode::Text | Opcode::Binary => {
                if self.pending.is_some() {
                    return Err(MessageError::Interleaved);
                }
                self.pending = Some(frame.opcode);
            }
        }
        if frame.payload.len() > self.max_message - self.parts.len() {
            return Err(MessageError::TooLarge);
        }
        self.parts.extend_from_slice(&frame.payload);
        if !frame.fin {
            return Ok(None);
        }
        let kind = self.pending.take();
        let bytes = std::mem::replace(&mut self.parts, Vec::new());
        if kind == Some(Opcode::Text) {
            return match String::from_utf8(bytes) {
                Ok(text) => Ok(Some(Message::Text(text))),
                Err(_) => Err(MessageError::InvalidUtf8),
            };
        }
        Ok(Some(Message::Binary(bytes)))
    }
}

fn close_of(payload: &[u8]) -> Result<Message, MessageError> {
    if payload.is_empty() {
        return Ok(Message::Close(None));
    }
    if payload.len() == 1 {
        return Err(MessageError::BadClose);
    }
    let code = ((payload[0] as u16) << 8) | (payload[1] as u16);
    match std::str::from_utf8(&payload[2..]) {
        Ok(reason) => Ok(Message::Close(Some(Close { code, reason: reason.to_string() }))),
        Err(_) => Err(MessageError::BadClose),
    }
}

pub fn text_frame(text: &str, mask: [u8; 4]) -> Vec<u8> {
    encode(Opcode::Text, text.as_bytes(), mask)
}

/// `decode` refuses a ping past 125 bytes, so the echo always fits a control frame.
pub fn pong_frame(ping: &[u8], mask: [u8; 4]) -> Vec<u8> {
    encode(Opcode::Pong, ping, mask)
}

pub fn close_frame(code: u16, mask: [u8; 4]) -> Vec<u8> {
    encode(Opcode::Close, &[(code >> 8) as u8, code as u8], mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{decode, Decoded};

    fn data(fin: bool, opcode: Opcode, payload: &[u8]) -> Frame {
        Frame { fin, opcode, payload: payload.to_vec() }
    }

    #[test]
    fn joins_the_rfc_6455_fragments_around_a_ping() {
        let stream: Vec<u8> = vec![
            0x01, 0x03, 0x48, 0x65, 0x6c, 0x89, 0x02, 0x68, 0x69, 0x80, 0x02, 0x6c, 0x6f,
        ];
        let mut assembler = Assembler::new(1024);
        let mut got = Vec::new();
        let mut at = 0;
        while at < stream.len() {
            match decode(&stream[at..], 1024).unwrap() {
                Decoded::Frame(frame, used) => {
                    at += used;
                    if let Some(message) = assembler.push(frame).unwrap() {
                        got.push(message);
                    }
                }
                Decoded::NeedMore => panic!("stream ended inside a frame"),
            }
        }
        assert_eq!(got, vec![Message::Ping(b"hi".to_vec()), Message::Text("Hello".to_string())]);
    }

    #[test]
    fn checks_utf8_only_once_the_message_is_whole() {
        let crab = "🦀".as_bytes();
        let mut assembler = Assembler::new(1024);
        assert_eq!(assembler.push(data(false, Opcode::Text, &crab[..2])), Ok(None));
        assert_eq!(assembler.push(data(true, Opcode::Continuation, &crab[2..])), Ok(Some(Message::Text("🦀".to_string()))));
        assert_eq!(assembler.push(data(true, Opcode::Text, &[0xff])), Err(MessageError::InvalidUtf8));
    }

    #[test]
    fn refuses_fragments_out_of_order() {
        let mut assembler = Assembler::new(1024);
        assert_eq!(assembler.push(data(true, Opcode::Continuation, b"x")), Err(MessageError::UnexpectedContinuation));
        assert_eq!(assembler.push(data(false, Opcode::Text, b"a")), Ok(None));
        assert_eq!(assembler.push(data(true, Opcode::Binary, b"b")), Err(MessageError::Interleaved));
    }

    #[test]
    fn bounds_a_message_across_its_fragments() {
        let mut assembler = Assembler::new(10);
        assert_eq!(assembler.push(data(false, Opcode::Binary, &[0; 6])), Ok(None));
        assert_eq!(assembler.push(data(true, Opcode::Continuation, &[0; 5])), Err(MessageError::TooLarge));
        let mut exact = Assembler::new(10);
        assert_eq!(exact.push(data(false, Opcode::Binary, &[0; 6])), Ok(None));
        assert_eq!(exact.push(data(true, Opcode::Continuation, &[0; 4])), Ok(Some(Message::Binary(vec![0; 10]))));
    }

    #[test]
    fn reads_a_close_with_and_without_a_reason() {
        let mut assembler = Assembler::new(1024);
        assert_eq!(assembler.push(data(true, Opcode::Close, &[])), Ok(Some(Message::Close(None))));
        let mut payload = vec![0x0f, 0xa4];
        payload.extend_from_slice(b"Authentication failed.");
        assert_eq!(
            assembler.push(data(true, Opcode::Close, &payload)),
            Ok(Some(Message::Close(Some(Close { code: 4004, reason: "Authentication failed.".to_string() }))))
        );
        assert_eq!(assembler.push(data(true, Opcode::Close, &[0x03])), Err(MessageError::BadClose));
        assert_eq!(assembler.push(data(true, Opcode::Close, &[0x03, 0xe8, 0xff])), Err(MessageError::BadClose));
    }

    #[test]
    fn sends_frames_a_server_reads_back() {
        let mask = [9, 8, 7, 6];
        let close = close_frame(1000, mask);
        assert_eq!(close, vec![0x88, 0x82, 9, 8, 7, 6, 0x03 ^ 9, 0xe8 ^ 8]);
        let pong = pong_frame(b"hi", mask);
        assert_eq!(pong[0], 0x8A);
        let text = text_frame("{\"op\":1}", mask);
        assert_eq!(text[0], 0x81);
        assert_eq!(text[1], 0x80 | 8);
    }
}
