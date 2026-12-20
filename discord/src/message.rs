//! Messages, buttons and interaction replies, as the JSON Discord takes.
//!
//! A message's data is a `MessageData`, which only `message` can build, and `message` always sets
//! `allowed_mentions` to parse nothing. An interaction reply is a `Reply`, which only `reply_with`
//! builds from a `MessageData`, and `Rest::reply` sends nothing else. So no code outside this
//! crate can send a message that pings @everyone, a role, or the person it names.

use json::Json;

pub const BUTTON_PRIMARY: u64 = 1;
pub const BUTTON_SECONDARY: u64 = 2;
pub const BUTTON_DANGER: u64 = 4;

const EPHEMERAL: u64 = 1 << 6;

pub struct MessageData(Json);

pub struct Reply(Json);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReplyKind {
    NewMessage,
    UpdateMessage,
}

pub enum Emoji<'a> {
    Unicode(&'a str),
    Custom { id: &'a str, name: &'a str },
}

impl MessageData {
    pub fn as_json(&self) -> &Json {
        &self.0
    }
}

impl Reply {
    pub fn as_json(&self) -> &Json {
        &self.0
    }
}

fn text(value: &str) -> Json {
    Json::String(value.to_string())
}

fn number(value: u64) -> Json {
    Json::Number(value.to_string())
}

fn field(name: &str, value: Json) -> (String, Json) {
    (name.to_string(), value)
}

pub fn message(content: &str, rows: Vec<Json>, ephemeral: bool) -> MessageData {
    let nobody = Json::Object(vec![field("parse", Json::Array(vec![]))]);
    let mut fields = vec![
        field("content", text(content)),
        field("components", Json::Array(rows)),
        field("allowed_mentions", nobody),
    ];
    if ephemeral {
        fields.push(field("flags", number(EPHEMERAL)));
    }
    MessageData(Json::Object(fields))
}

pub fn reply_with(kind: ReplyKind, data: MessageData) -> Reply {
    let code = match kind {
        ReplyKind::NewMessage => 4,
        ReplyKind::UpdateMessage => 7,
    };
    Reply(Json::Object(vec![field("type", number(code)), field("data", data.0)]))
}

pub fn button(custom_id: &str, label: &str, style: u64, disabled: bool) -> Json {
    Json::Object(vec![
        field("type", number(2)),
        field("style", number(style)),
        field("label", text(label)),
        field("custom_id", text(custom_id)),
        field("disabled", Json::Bool(disabled)),
    ])
}

/// A button showing only an emoji. Discord draws these at one width whatever the emoji, where a
/// text label sizes its button to the text, so a grid of them stays aligned.
pub fn emoji_button(custom_id: &str, emoji: &Emoji, style: u64, disabled: bool) -> Json {
    let face = match emoji {
        Emoji::Unicode(glyph) => Json::Object(vec![field("name", text(glyph))]),
        Emoji::Custom { id, name } => Json::Object(vec![field("id", text(id)), field("name", text(name))]),
    };
    Json::Object(vec![
        field("type", number(2)),
        field("style", number(style)),
        field("emoji", face),
        field("custom_id", text(custom_id)),
        field("disabled", Json::Bool(disabled)),
    ])
}

pub fn row(buttons: Vec<Json>) -> Json {
    Json::Object(vec![field("type", number(1)), field("components", Json::Array(buttons))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pings_nobody_whatever_the_content_says() {
        let sent = message("@everyone <@123> <@&456>", vec![], false);
        let parse = sent.as_json().get("allowed_mentions").and_then(|it| it.get("parse"));
        assert_eq!(parse, Some(&Json::Array(vec![])));
        assert_eq!(sent.as_json().get("flags"), None);
    }

    #[test]
    fn marks_a_reply_only_its_reader_sees() {
        let sent = message("just you", vec![], true);
        assert_eq!(sent.as_json().get("flags").and_then(Json::as_u64), Some(64));
        assert!(sent.as_json().get("allowed_mentions").is_some());
    }

    #[test]
    fn writes_an_emoji_button_with_no_label() {
        let sent = emoji_button("a", &Emoji::Unicode("⭕"), BUTTON_DANGER, true);
        assert_eq!(sent.to_text(), r#"{"type":2,"style":4,"emoji":{"name":"⭕"},"custom_id":"a","disabled":true}"#);
        assert_eq!(sent.get("label"), None);
        let custom = emoji_button("b", &Emoji::Custom { id: "123", name: "ttt_x" }, BUTTON_PRIMARY, false);
        assert_eq!(custom.get("emoji").map(Json::to_text), Some(r#"{"id":"123","name":"ttt_x"}"#.to_string()));
    }

    #[test]
    fn writes_a_reply_discord_reads() {
        let sent = reply_with(ReplyKind::NewMessage, message("hi", vec![row(vec![button("a", "A", BUTTON_PRIMARY, false)])], false));
        assert_eq!(
            sent.as_json().to_text(),
            r#"{"type":4,"data":{"content":"hi","components":[{"type":1,"components":[{"type":2,"style":1,"label":"A","custom_id":"a","disabled":false}]}],"allowed_mentions":{"parse":[]}}}"#
        );
        let update = reply_with(ReplyKind::UpdateMessage, message("hi", vec![], false));
        assert_eq!(update.as_json().get("type").and_then(Json::as_u64), Some(7));
    }
}
