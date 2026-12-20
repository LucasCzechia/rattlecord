//! A Discord bot library in Rattle, with no network of its own: the gateway and REST both reach
//! Discord through Unix sockets a TLS bridge listens on, and the token comes in as a systemd
//! credential.
//!
//! `message` is the only way this crate builds a message, and it always says that nobody may be
//! pinged; that is the first guarantee a contract will hold.

pub mod gateway;
pub mod http;
pub mod message;
pub mod random;
pub mod rest;

pub fn token_from_credentials() -> Result<String, String> {
    let folder = match std::env::var("CREDENTIALS_DIRECTORY") {
        Ok(folder) => folder,
        Err(_) => return Err("no CREDENTIALS_DIRECTORY: start the bot with its token credential".to_string()),
    };
    match std::fs::read_to_string(format!("{}/token", folder)) {
        Ok(text) => Ok(text.trim().to_string()),
        Err(error) => Err(format!("cannot read the token credential: {}", error)),
    }
}
