//! Randomness from the kernel, for the handshake's nonce, each frame's mask and the first
//! heartbeat's jitter.

use std::io::Read;

pub struct Random {
    source: std::fs::File,
}

impl Random {
    pub fn open() -> Result<Random, String> {
        match std::fs::File::open("/dev/urandom") {
            Ok(source) => Ok(Random { source }),
            Err(error) => Err(format!("cannot open /dev/urandom: {}", error)),
        }
    }

    pub fn fill(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        match self.source.read_exact(bytes) {
            Ok(()) => Ok(()),
            Err(error) => Err(format!("cannot read /dev/urandom: {}", error)),
        }
    }

    pub fn mask(&mut self) -> Result<[u8; 4], String> {
        let mut mask = [0u8; 4];
        self.fill(&mut mask)?;
        Ok(mask)
    }
}
