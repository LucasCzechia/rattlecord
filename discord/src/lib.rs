//! A Discord bot library in Rattle, with no network of its own: the gateway and REST both reach
//! Discord through Unix sockets a TLS bridge listens on, and the token comes in as a systemd
//! credential.
//!
//! A message can only be sent as a `MessageData`, which only `message::message` builds, and that
//! always says nobody may be pinged: the types hold that today, and a contract will hold it next.

pub mod gateway;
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
