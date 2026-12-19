//! RFC 6455 WebSockets, the client side, with no IO: every function takes bytes and returns bytes.
//! The caller owns the socket and the randomness, so the handshake nonce and each frame's mask
//! arrive as arguments, and everything here runs the same in a test as on the wire.

pub mod base64;
pub mod frame;
pub mod handshake;
pub mod message;
pub mod sha1;
