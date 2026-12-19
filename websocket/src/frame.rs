//! Frames (RFC 6455 §5.2): `encode` writes a client's frame and `decode` reads a server's.
//!
//! A client's frame is always masked and a server's never is (§5.1), so `decode` refuses a masked
//! one. `decode` answers `NeedMore` until a whole frame is in the buffer, and refuses a length past
//! `max_payload` from the header alone, before any of the payload has to be held.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn from_bits(bits: u8) -> Option<Opcode> {
        match bits {
            0x0 => Some(Opcode::Continuation),
            0x1 => Some(Opcode::Text),
            0x2 => Some(Opcode::Binary),
            0x8 => Some(Opcode::Close),
            0x9 => Some(Opcode::Ping),
            0xA => Some(Opcode::Pong),
            _ => None,
        }
    }

    fn bits(self) -> u8 {
        match self {
            Opcode::Continuation => 0x0,
            Opcode::Text => 0x1,
            Opcode::Binary => 0x2,
            Opcode::Close => 0x8,
            Opcode::Ping => 0x9,
            Opcode::Pong => 0xA,
        }
    }

    pub fn is_control(self) -> bool {
        match self {
            Opcode::Close | Opcode::Ping | Opcode::Pong => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub fin: bool,
    pub opcode: Opcode,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FrameError {
    ReservedBits,
    UnknownOpcode,
    MaskedByServer,
    ControlTooLong,
    ControlFragmented,
    TooLarge,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    Frame(Frame, usize),
    NeedMore,
}

pub fn decode(bytes: &[u8], max_payload: usize) -> Result<Decoded, FrameError> {
    if bytes.len() < 2 {
        return Ok(Decoded::NeedMore);
    }
    let first = bytes[0];
    let second = bytes[1];
    if first & 0x70 != 0 {
        return Err(FrameError::ReservedBits);
    }
    let opcode = match Opcode::from_bits(first & 0x0f) {
        Some(opcode) => opcode,
        None => return Err(FrameError::UnknownOpcode),
    };
    let fin = first & 0x80 != 0;
    if second & 0x80 != 0 {
        return Err(FrameError::MaskedByServer);
    }
    let short = (second & 0x7f) as u64;
    if opcode.is_control() {
        if !fin {
            return Err(FrameError::ControlFragmented);
        }
        if short > 125 {
            return Err(FrameError::ControlTooLong);
        }
    }

    let mut length = short;
    let mut head = 2;
    if short == 126 {
        if bytes.len() < 4 {
            return Ok(Decoded::NeedMore);
        }
        length = ((bytes[2] as u64) << 8) | (bytes[3] as u64);
        head = 4;
    } else if short == 127 {
        if bytes.len() < 10 {
            return Ok(Decoded::NeedMore);
        }
        length = 0;
        let mut i = 2;
        while i < 10 {
            length = (length << 8) | (bytes[i] as u64);
            i += 1;
        }
        head = 10;
    }
    if length > max_payload as u64 {
        return Err(FrameError::TooLarge);
    }
    let length = length as usize;
    if bytes.len() - head < length {
        return Ok(Decoded::NeedMore);
    }
    let frame = Frame { fin, opcode, payload: bytes[head..head + length].to_vec() };
    Ok(Decoded::Frame(frame, head + length))
}

/// Always one final frame. A control frame's payload has to fit in 125 bytes (§5.5); the senders
/// in `message` hold to that.
pub fn encode(opcode: Opcode, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let length = payload.len();
    let mut out = Vec::with_capacity(length + 14);
    out.push(0x80 | opcode.bits());
    if length < 126 {
        out.push(0x80 | length as u8);
    } else if length <= 0xffff {
        out.push(0x80 | 126);
        out.push((length >> 8) as u8);
        out.push(length as u8);
    } else {
        out.push(0x80 | 127);
        let wide = length as u64;
        let mut shift = 56;
        loop {
            out.push((wide >> shift) as u8);
            if shift == 0 {
                break;
            }
            shift -= 8;
        }
    }
    out.extend_from_slice(&mask);
    let mut i = 0;
    while i < length {
        out.push(payload[i] ^ mask[i % 4]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: usize = 1 << 20;

    fn frame_of(bytes: &[u8]) -> (Frame, usize) {
        match decode(bytes, MAX) {
            Ok(Decoded::Frame(frame, used)) => (frame, used),
            other => panic!("wanted a frame, got {:?}", other),
        }
    }

    fn server_frame(first: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![first];
        let length = payload.len();
        if length < 126 {
            out.push(length as u8);
        } else if length <= 0xffff {
            out.push(126);
            out.push((length >> 8) as u8);
            out.push(length as u8);
        } else {
            out.push(127);
            out.extend_from_slice(&(length as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn reads_the_rfc_6455_examples() {
        let (frame, used) = frame_of(&[0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]);
        assert_eq!(frame, Frame { fin: true, opcode: Opcode::Text, payload: b"Hello".to_vec() });
        assert_eq!(used, 7);

        let (first, _) = frame_of(&[0x01, 0x03, 0x48, 0x65, 0x6c]);
        assert_eq!((first.fin, first.opcode, first.payload), (false, Opcode::Text, b"Hel".to_vec()));
        let (last, _) = frame_of(&[0x80, 0x02, 0x6c, 0x6f]);
        assert_eq!((last.fin, last.opcode, last.payload), (true, Opcode::Continuation, b"lo".to_vec()));

        let (ping, _) = frame_of(&[0x89, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]);
        assert_eq!(ping.opcode, Opcode::Ping);
    }

    #[test]
    fn writes_the_rfc_6455_masked_example() {
        assert_eq!(
            encode(Opcode::Text, b"Hello", [0x37, 0xfa, 0x21, 0x3d]),
            vec![0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]
        );
    }

    #[test]
    fn reads_all_three_length_forms() {
        for length in [0usize, 125, 126, 65535, 65536, 70000] {
            let payload = vec![7u8; length];
            let bytes = server_frame(0x82, &payload);
            let (frame, used) = frame_of(&bytes);
            assert_eq!(frame.payload.len(), length);
            assert_eq!(used, bytes.len());
        }
    }

    #[test]
    fn writes_all_three_length_forms_and_masks_every_byte() {
        let mask = [1, 2, 3, 4];
        for (length, head) in [(125usize, 6usize), (126, 8), (65535, 8), (65536, 14)] {
            let payload: Vec<u8> = (0..length).map(|i| i as u8).collect();
            let out = encode(Opcode::Binary, &payload, mask);
            assert_eq!(out.len(), head + length, "length {}", length);
            assert_eq!(out[1] & 0x80, 0x80);
            let mut i = 0;
            while i < length {
                assert_eq!(out[head + i] ^ mask[i % 4], payload[i]);
                i += 1;
            }
        }
    }

    #[test]
    fn waits_for_every_byte_of_a_frame() {
        for length in [5usize, 300, 70000] {
            let bytes = server_frame(0x81, &vec![b'a'; length]);
            let mut cut = 0;
            while cut < bytes.len() {
                assert_eq!(decode(&bytes[..cut], MAX), Ok(Decoded::NeedMore), "length {} cut {}", length, cut);
                cut += 1;
            }
        }
    }

    #[test]
    fn leaves_the_next_frame_in_the_buffer() {
        let mut bytes = server_frame(0x81, b"one");
        bytes.extend(server_frame(0x81, b"two"));
        let (first, used) = frame_of(&bytes);
        assert_eq!(first.payload, b"one".to_vec());
        let (second, _) = frame_of(&bytes[used..]);
        assert_eq!(second.payload, b"two".to_vec());
    }

    #[test]
    fn refuses_what_a_server_must_not_send() {
        assert_eq!(decode(&[0xC1, 0x00], MAX), Err(FrameError::ReservedBits));
        assert_eq!(decode(&[0x83, 0x00], MAX), Err(FrameError::UnknownOpcode));
        assert_eq!(decode(&[0x81, 0x80, 1, 2, 3, 4], MAX), Err(FrameError::MaskedByServer));
        assert_eq!(decode(&[0x89, 126, 0, 126], MAX), Err(FrameError::ControlTooLong));
        assert_eq!(decode(&[0x09, 0x00], MAX), Err(FrameError::ControlFragmented));
    }

    #[test]
    fn refuses_an_oversized_frame_from_its_header_alone() {
        assert_eq!(decode(&[0x82, 127, 0xff, 0, 0, 0, 0, 0, 0, 0], MAX), Err(FrameError::TooLarge));
        assert_eq!(decode(&[0x82, 126, 0x01, 0x00], 255), Err(FrameError::TooLarge));
        assert!(decode(&[0x82, 126, 0x01, 0x00], 256).is_ok());
    }
}
