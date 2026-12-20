//! Unbeatable: `/play` opens a tic-tac-toe board of buttons, the person plays ✕, and the bot
//! answers as ◯ with a move that never loses.
//!
//! The game lives in the buttons: each `custom_id` is `t:<player>:<board>:<cell>`, so the bot
//! keeps nothing between clicks and a restart loses no game. Every click is checked again from
//! that id alone: whose game it is, whose turn, which cell, and whether the game is over.

use discord::gateway::{run, Ended, Handler};
use discord::message::{
    emoji_button, message, reply_with, row, Emoji, Reply, ReplyKind, BUTTON_DANGER, BUTTON_PRIMARY, BUTTON_SECONDARY,
};
use discord::rest::Rest;
use json::Json;
use tictactoe::{decode, encode, outcome, play, reply, Board, Cell, MoveError, Outcome, EMPTY};

const GUILDS_INTENT: u64 = 1;
const APPLICATION_COMMAND: u64 = 2;
const MESSAGE_COMPONENT: u64 = 3;

struct Game {
    rest: Rest,
    application: Option<String>,
    marks: Option<Marks>,
}

// The ids of the app's own ✕, ◯ and dot emojis, found by name at READY. With none found the board
// falls back to unicode marks, which look different but play the same.
struct Marks {
    x: String,
    o: String,
    empty: String,
}

impl Handler for Game {
    fn event(&mut self, name: &str, data: &Json) {
        let result = match name {
            "READY" => {
                self.application = data.get("application").and_then(|it| it.get("id")).and_then(Json::as_str).map(String::from);
                let user = data.get("user").and_then(|it| it.get("username")).and_then(Json::as_str).unwrap_or("?");
                println!("unbeatable: ready as {}", user);
                self.marks = self.find_marks();
                if self.marks.is_none() {
                    eprintln!("unbeatable: no ttt_x, ttt_o and ttt_empty app emojis; using unicode marks");
                }
                Ok(())
            }
            "GUILD_CREATE" => self.register(data),
            "INTERACTION_CREATE" => self.interaction(data),
            _ => Ok(()),
        };
        if let Err(problem) = result {
            eprintln!("unbeatable: {}: {}", name, problem);
        }
    }
}

impl Game {
    fn find_marks(&self) -> Option<Marks> {
        let application = self.application.as_ref()?;
        let reply = self.rest.app_emojis(application).ok()?;
        if reply.status != 200 {
            return None;
        }
        let listed = json::parse(&reply.body).ok()?;
        let items = match listed.get("items") {
            Some(Json::Array(items)) => items,
            _ => return None,
        };
        let mut x = None;
        let mut o = None;
        let mut empty = None;
        let mut i = 0;
        while i < items.len() {
            let name = items[i].get("name").and_then(Json::as_str);
            let id = items[i].get("id").and_then(Json::as_str).map(String::from);
            match name {
                Some("ttt_x") => x = id,
                Some("ttt_o") => o = id,
                Some("ttt_empty") => empty = id,
                _ => {}
            }
            i += 1;
        }
        Some(Marks { x: x?, o: o?, empty: empty? })
    }

    fn register(&mut self, guild: &Json) -> Result<(), String> {
        let application = match &self.application {
            Some(id) => id.clone(),
            None => return Err("GUILD_CREATE before READY named the application".to_string()),
        };
        let guild_id = match guild.get("id").and_then(Json::as_str) {
            Some(id) => id,
            None => return Err("a server with no id".to_string()),
        };
        let command = Json::Object(vec![
            ("name".to_string(), Json::String("play".to_string())),
            ("description".to_string(), Json::String("Play tic-tac-toe against a bot that never loses".to_string())),
            ("type".to_string(), Json::Number("1".to_string())),
        ]);
        let reply = match self.rest.put_guild_commands(&application, guild_id, &Json::Array(vec![command])) {
            Ok(reply) => reply,
            Err(error) => return Err(format!("registering /play failed: {:?}", error)),
        };
        if reply.status != 200 {
            return Err(format!("registering /play answered {}: {}", reply.status, reply.body));
        }
        let name = guild.get("name").and_then(Json::as_str).unwrap_or("?");
        println!("unbeatable: /play registered in {}", name);
        Ok(())
    }

    fn interaction(&mut self, data: &Json) -> Result<(), String> {
        let id = field(data, "id")?;
        let token = field(data, "token")?;
        let user = match data.get("member").and_then(|it| it.get("user")).or_else(|| data.get("user")) {
            Some(user) => field(user, "id")?,
            None => return Err("an interaction from nobody".to_string()),
        };
        let kind = data.get("type").and_then(Json::as_u64);
        let inner = data.get("data");

        let answer = if kind == Some(APPLICATION_COMMAND) {
            match inner.and_then(|it| it.get("name")).and_then(Json::as_str) {
                Some("play") => reply_with(ReplyKind::NewMessage, board_message(&EMPTY, &user, &self.marks)),
                _ => return Ok(()),
            }
        } else if kind == Some(MESSAGE_COMPONENT) {
            let custom_id = inner.and_then(|it| it.get("custom_id")).and_then(Json::as_str).unwrap_or("");
            self.click(custom_id, &user)
        } else {
            return Ok(());
        };

        let reply = match self.rest.reply(&id, &token, &answer) {
            Ok(reply) => reply,
            Err(error) => return Err(format!("the interaction reply failed: {:?}", error)),
        };
        if reply.status != 204 && reply.status != 200 {
            return Err(format!("the interaction reply answered {}: {}", reply.status, reply.body));
        }
        Ok(())
    }

    fn click(&self, custom_id: &str, clicker: &str) -> Reply {
        let (player, board, cell) = match read_button(custom_id) {
            Some(parts) => parts,
            None => return only_you("That button isn't from a game I know."),
        };
        if player != clicker {
            return only_you(&format!("That's <@{}>'s game. Start your own with /play.", player));
        }
        let mut next = match play(&board, cell) {
            Ok(next) => next,
            Err(MoveError::Taken) => return only_you("That square is taken."),
            Err(MoveError::GameOver) => return only_you("This game is over. Start a new one with /play."),
            Err(_) => return only_you("That move doesn't fit this board."),
        };
        if let Some(answer) = reply(&next) {
            next[answer] = Cell::O;
        }
        reply_with(ReplyKind::UpdateMessage, board_message(&next, &player, &self.marks))
    }
}

fn field(value: &Json, name: &str) -> Result<String, String> {
    match value.get(name).and_then(Json::as_str) {
        Some(text) => Ok(text.to_string()),
        None => Err(format!("no {} on the interaction", name)),
    }
}

fn only_you(content: &str) -> Reply {
    reply_with(ReplyKind::NewMessage, message(content, vec![], true))
}

// `t:<player>:<board>:<cell>`; anything else, or a player id that is not a snowflake, is None.
fn read_button(custom_id: &str) -> Option<(String, Board, usize)> {
    let parts: Vec<&str> = custom_id.split(':').collect();
    if parts.len() != 4 || parts[0] != "t" {
        return None;
    }
    let player = parts[1];
    if player.is_empty() || player.len() > 20 || !player.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let board = decode(parts[2])?;
    let cell = parts[3].parse::<usize>().ok()?;
    Some((player.to_string(), board, cell))
}

fn board_message(board: &Board, player: &str, marks: &Option<Marks>) -> discord::message::MessageData {
    let state = outcome(board);
    let over = state != Outcome::Playing;
    let content = match state {
        Outcome::Playing => format!("**Unbeatable** · <@{}> plays ✕ · your move", player),
        Outcome::OWins => format!("**Unbeatable** · ◯ wins. <@{}>, it never loses.", player),
        Outcome::Draw => format!("**Unbeatable** · Draw, <@{}>. That's the best anyone gets.", player),
        Outcome::XWins => "**Unbeatable** · You won?! That should be impossible. Please open an issue.".to_string(),
    };
    let code = encode(board);
    let mut rows = Vec::new();
    let mut r = 0;
    while r < 3 {
        let mut buttons = Vec::new();
        let mut c = 0;
        while c < 3 {
            let cell = r * 3 + c;
            let custom_id = format!("t:{}:{}:{}", player, code, cell);
            let style = match board[cell] {
                Cell::Empty => BUTTON_SECONDARY,
                Cell::X => BUTTON_PRIMARY,
                Cell::O => BUTTON_DANGER,
            };
            let emoji = match (marks, board[cell]) {
                (Some(own), Cell::Empty) => Emoji::Custom { id: &own.empty, name: "ttt_empty" },
                (Some(own), Cell::X) => Emoji::Custom { id: &own.x, name: "ttt_x" },
                (Some(own), Cell::O) => Emoji::Custom { id: &own.o, name: "ttt_o" },
                (None, Cell::Empty) => Emoji::Unicode("▫️"),
                (None, Cell::X) => Emoji::Unicode("✖️"),
                (None, Cell::O) => Emoji::Unicode("⭕"),
            };
            buttons.push(emoji_button(&custom_id, &emoji, style, over || board[cell] != Cell::Empty));
            c += 1;
        }
        rows.push(row(buttons));
        r += 1;
    }
    message(&content, rows, false)
}

fn main() {
    let mut seconds = None;
    if let Some(argument) = std::env::args().nth(1) {
        match argument.parse::<u64>() {
            Ok(value) => seconds = Some(value),
            Err(_) => {
                eprintln!("unbeatable: the argument is a number of seconds, not {:?}", argument);
                std::process::exit(2);
            }
        }
    }
    let token = match discord::token_from_credentials() {
        Ok(token) => token,
        Err(problem) => {
            eprintln!("unbeatable: {}", problem);
            std::process::exit(1);
        }
    };
    let mut game = Game { rest: Rest::new(token.clone()), application: None, marks: None };
    match run(&token, GUILDS_INTENT, seconds, &mut game) {
        Ended::Deadline => {}
        ended => {
            eprintln!("unbeatable: the session ended: {:?}", ended);
            std::process::exit(1);
        }
    }
}
