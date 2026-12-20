//! The smallest bot: it connects, then prints the name and size of every dispatch Discord sends,
//! for as many seconds as its one argument says (60 by default).

use discord::gateway::{run, Ended, Handler};
use json::Json;

const GUILDS_INTENT: u64 = 1;

struct Printer;

impl Handler for Printer {
    fn event(&mut self, name: &str, data: &Json) {
        println!("← {} · {} bytes", name, data.to_text().len());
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
    let token = match discord::token_from_credentials() {
        Ok(token) => token,
        Err(message) => {
            eprintln!("connect: {}", message);
            std::process::exit(1);
        }
    };
    match run(&token, GUILDS_INTENT, Some(seconds), &mut Printer) {
        Ended::Deadline => {}
        ended => {
            eprintln!("connect: the session ended: {:?}", ended);
            std::process::exit(1);
        }
    }
}
