//! JSON as RFC 8259 defines it, for Discord's payloads: `parse` reads text into a `Json` tree and
//! `to_text` writes one back.
//!
//! A number keeps its exact text, so a 64-bit sequence number never rounds through a float.
//! Nesting stops at MAX_DEPTH, so no payload can run the parser out of stack.
//! The code keeps to index loops and plain matches: that is the shape Rattle proves, for when this
//! crate leaves the Rust dialect and `parse` gets its "no input can crash it" contract.

pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ErrorKind {
    EndOfInput,
    Unexpected,
    BadNumber,
    BadEscape,
    LoneSurrogate,
    ControlInString,
    TooDeep,
    TrailingText,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParseError {
    pub kind: ErrorKind,
    pub at: usize,
}

pub fn parse(text: &str) -> Result<Json, ParseError> {
    let mut parser = Parser { text, bytes: text.as_bytes(), at: 0 };
    parser.skip_space();
    let value = parser.value(0)?;
    parser.skip_space();
    if parser.at < parser.bytes.len() {
        return Err(parser.fail(ErrorKind::TrailingText));
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Parser<'a> {
    fn fail(&self, kind: ErrorKind) -> ParseError {
        ParseError { kind, at: self.at }
    }

    fn peek(&self) -> Option<u8> {
        if self.at < self.bytes.len() {
            Some(self.bytes[self.at])
        } else {
            None
        }
    }

    fn missing(&self) -> ParseError {
        match self.peek() {
            None => self.fail(ErrorKind::EndOfInput),
            Some(_) => self.fail(ErrorKind::Unexpected),
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), ParseError> {
        if self.peek() != Some(byte) {
            return Err(self.missing());
        }
        self.at += 1;
        Ok(())
    }

    fn skip_space(&mut self) {
        while self.at < self.bytes.len() {
            match self.bytes[self.at] {
                b' ' | b'\t' | b'\n' | b'\r' => self.at += 1,
                _ => return,
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, ParseError> {
        match self.peek() {
            None => Err(self.fail(ErrorKind::EndOfInput)),
            Some(b'n') => self.word(b"null", Json::Null),
            Some(b't') => self.word(b"true", Json::Bool(true)),
            Some(b'f') => self.word(b"false", Json::Bool(false)),
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-') => self.number(),
            Some(b'0'..=b'9') => self.number(),
            Some(_) => Err(self.fail(ErrorKind::Unexpected)),
        }
    }

    fn word(&mut self, word: &[u8], value: Json) -> Result<Json, ParseError> {
        let mut i = 0;
        while i < word.len() {
            self.expect(word[i])?;
            i += 1;
        }
        Ok(value)
    }

    fn array(&mut self, depth: usize) -> Result<Json, ParseError> {
        if depth >= MAX_DEPTH {
            return Err(self.fail(ErrorKind::TooDeep));
        }
        self.at += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_space();
            items.push(self.value(depth + 1)?);
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(self.missing()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json, ParseError> {
        if depth >= MAX_DEPTH {
            return Err(self.fail(ErrorKind::TooDeep));
        }
        self.at += 1;
        let mut fields = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip_space();
            if self.peek() != Some(b'"') {
                return Err(self.missing());
            }
            let key = self.string()?;
            self.skip_space();
            self.expect(b':')?;
            self.skip_space();
            let value = self.value(depth + 1)?;
            fields.push((key, value));
            self.skip_space();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Json::Object(fields));
                }
                _ => return Err(self.missing()),
            }
        }
    }

    // `run` only ever starts and ends beside an ASCII byte (a quote or a backslash), so each slice
    // of `text` falls on a character boundary.
    fn string(&mut self) -> Result<String, ParseError> {
        self.at += 1;
        let mut out = String::new();
        let mut run = self.at;
        loop {
            let byte = match self.peek() {
                Some(byte) => byte,
                None => return Err(self.fail(ErrorKind::EndOfInput)),
            };
            match byte {
                b'"' => {
                    out.push_str(&self.text[run..self.at]);
                    self.at += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(&self.text[run..self.at]);
                    self.at += 1;
                    self.escape(&mut out)?;
                    run = self.at;
                }
                0x00..=0x1f => return Err(self.fail(ErrorKind::ControlInString)),
                _ => self.at += 1,
            }
        }
    }

    fn escape(&mut self, out: &mut String) -> Result<(), ParseError> {
        let byte = match self.peek() {
            Some(byte) => byte,
            None => return Err(self.fail(ErrorKind::EndOfInput)),
        };
        match byte {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{8}'),
            b'f' => out.push('\u{c}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                self.at += 1;
                let unit = self.unicode()?;
                out.push(unit);
                return Ok(());
            }
            _ => return Err(self.fail(ErrorKind::BadEscape)),
        }
        self.at += 1;
        Ok(())
    }

    // A character past U+FFFF arrives as two escapes, a high surrogate then a low one; either alone
    // names no character at all.
    fn unicode(&mut self) -> Result<char, ParseError> {
        let start = self.at - 2;
        let first = self.hex4()?;
        let code = if first >= 0xD800 && first < 0xDC00 {
            let paired = self.at + 1 < self.bytes.len()
                && self.bytes[self.at] == b'\\'
                && self.bytes[self.at + 1] == b'u';
            if !paired {
                return Err(ParseError { kind: ErrorKind::LoneSurrogate, at: start });
            }
            self.at += 2;
            let second = self.hex4()?;
            if second < 0xDC00 || second >= 0xE000 {
                return Err(ParseError { kind: ErrorKind::LoneSurrogate, at: start });
            }
            0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
        } else if first >= 0xDC00 && first < 0xE000 {
            return Err(ParseError { kind: ErrorKind::LoneSurrogate, at: start });
        } else {
            first
        };
        match char::from_u32(code) {
            Some(unit) => Ok(unit),
            None => Err(ParseError { kind: ErrorKind::BadEscape, at: start }),
        }
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let mut value: u32 = 0;
        let mut i = 0;
        while i < 4 {
            let digit = match self.peek() {
                Some(byte @ b'0'..=b'9') => (byte - b'0') as u32,
                Some(byte @ b'a'..=b'f') => (byte - b'a' + 10) as u32,
                Some(byte @ b'A'..=b'F') => (byte - b'A' + 10) as u32,
                Some(_) => return Err(self.fail(ErrorKind::BadEscape)),
                None => return Err(self.fail(ErrorKind::EndOfInput)),
            };
            value = value * 16 + digit;
            self.at += 1;
            i += 1;
        }
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, ParseError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.fail(ErrorKind::BadNumber)),
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return Err(self.fail(ErrorKind::BadNumber));
            }
        }
        if self.peek() == Some(b'e') || self.peek() == Some(b'E') {
            self.at += 1;
            if self.peek() == Some(b'+') || self.peek() == Some(b'-') {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(self.fail(ErrorKind::BadNumber));
            }
        }
        Ok(Json::Number(self.text[start..self.at].to_string()))
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.at < self.bytes.len() && self.bytes[self.at] >= b'0' && self.bytes[self.at] <= b'9' {
            self.at += 1;
        }
        self.at - start
    }
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        if let Json::Object(fields) = self {
            let mut i = 0;
            while i < fields.len() {
                if fields[i].0 == key {
                    return Some(&fields[i].1);
                }
                i += 1;
            }
        }
        None
    }

    pub fn at(&self, index: usize) -> Option<&Json> {
        if let Json::Array(items) = self {
            if index < items.len() {
                return Some(&items[index]);
            }
        }
        None
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    // Only a plain run of digits converts: a sign, a fraction or an exponent is no u64, and neither
    // is a value past u64::MAX.
    pub fn as_u64(&self) -> Option<u64> {
        let text = match self {
            Json::Number(text) => text.as_bytes(),
            _ => return None,
        };
        let mut value: u64 = 0;
        let mut i = 0;
        while i < text.len() {
            let byte = text[i];
            if byte < b'0' || byte > b'9' {
                return None;
            }
            value = value.checked_mul(10)?.checked_add((byte - b'0') as u64)?;
            i += 1;
        }
        Some(value)
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        write_value(self, &mut out);
        out
    }
}

fn write_value(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number(text) => out.push_str(text),
        Json::String(text) => write_string(text, out),
        Json::Array(items) => {
            out.push('[');
            let mut i = 0;
            while i < items.len() {
                if i > 0 {
                    out.push(',');
                }
                write_value(&items[i], out);
                i += 1;
            }
            out.push(']');
        }
        Json::Object(fields) => {
            out.push('{');
            let mut i = 0;
            while i < fields.len() {
                if i > 0 {
                    out.push(',');
                }
                write_string(&fields[i].0, out);
                out.push(':');
                write_value(&fields[i].1, out);
                i += 1;
            }
            out.push('}');
        }
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for unit in text.chars() {
        match unit {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            _ => {
                let code = unit as u32;
                if code < 0x20 {
                    out.push_str("\\u00");
                    out.push(HEX[(code >> 4) as usize] as char);
                    out.push(HEX[(code & 0xf) as usize] as char);
                } else {
                    out.push(unit);
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fails(text: &str, kind: ErrorKind) {
        match parse(text) {
            Ok(value) => panic!("{:?} parsed as {:?}, wanted {:?}", text, value, kind),
            Err(error) => assert_eq!(error.kind, kind, "{:?}", text),
        }
    }

    fn nested(levels: usize) -> String {
        let mut text = String::new();
        let mut i = 0;
        while i < levels {
            text.push('[');
            i += 1;
        }
        i = 0;
        while i < levels {
            text.push(']');
            i += 1;
        }
        text
    }

    #[test]
    fn reads_discords_hello() {
        let hello = r#"{"t":null,"s":null,"op":10,"d":{"heartbeat_interval":41250,"_trace":["[\"gateway-prd-us-east1-b-0568\",{\"micros\":0.0}]"]}}"#;
        let value = parse(hello).unwrap();
        assert_eq!(value.get("op").and_then(Json::as_u64), Some(10));
        assert!(value.get("t").unwrap().is_null());
        let data = value.get("d").unwrap();
        assert_eq!(data.get("heartbeat_interval").and_then(Json::as_u64), Some(41250));
        let trace = data.get("_trace").and_then(|it| it.at(0)).and_then(Json::as_str).unwrap();
        assert_eq!(trace, r#"["gateway-prd-us-east1-b-0568",{"micros":0.0}]"#);
    }

    #[test]
    fn reads_every_kind_of_value() {
        let value = parse(r#" [ null , true , false , -12.5e+3 , "x" , [] , {} ] "#).unwrap();
        assert_eq!(
            value,
            Json::Array(vec![
                Json::Null,
                Json::Bool(true),
                Json::Bool(false),
                Json::Number("-12.5e+3".to_string()),
                Json::String("x".to_string()),
                Json::Array(vec![]),
                Json::Object(vec![]),
            ])
        );
    }

    #[test]
    fn keeps_a_number_exact_past_a_floats_reach() {
        let value = parse("18446744073709551615").unwrap();
        assert_eq!(value.as_u64(), Some(u64::MAX));
        assert_eq!(parse("18446744073709551616").unwrap().as_u64(), None);
        assert_eq!(parse("-1").unwrap().as_u64(), None);
        assert_eq!(parse("1.0").unwrap().as_u64(), None);
    }

    #[test]
    fn decodes_escapes_and_a_surrogate_pair() {
        let value = parse(r#""a\"b\\c\/d\n\t\u00e9\ud83e\udd80""#).unwrap();
        assert_eq!(value.as_str(), Some("a\"b\\c/d\n\té🦀"));
    }

    #[test]
    fn keeps_raw_utf8_as_it_came() {
        assert_eq!(parse("\"příliš 🦀\"").unwrap().as_str(), Some("příliš 🦀"));
    }

    #[test]
    fn refuses_a_lone_surrogate() {
        fails(r#""\ud800""#, ErrorKind::LoneSurrogate);
        fails(r#""\ud800x""#, ErrorKind::LoneSurrogate);
        fails(r#""\ud800\u0041""#, ErrorKind::LoneSurrogate);
        fails(r#""\udc00""#, ErrorKind::LoneSurrogate);
    }

    #[test]
    fn refuses_what_rfc_8259_refuses() {
        fails("", ErrorKind::EndOfInput);
        fails("   ", ErrorKind::EndOfInput);
        fails("[1,]", ErrorKind::Unexpected);
        fails("[1 2]", ErrorKind::Unexpected);
        fails(r#"{"a" 1}"#, ErrorKind::Unexpected);
        fails(r#"{"a":1,}"#, ErrorKind::Unexpected);
        fails("{a:1}", ErrorKind::Unexpected);
        fails(r#""\x""#, ErrorKind::BadEscape);
        fails(r#""\u12g4""#, ErrorKind::BadEscape);
        fails("\"a\nb\"", ErrorKind::ControlInString);
        fails("\"open", ErrorKind::EndOfInput);
        fails("[1", ErrorKind::EndOfInput);
        fails("tru", ErrorKind::EndOfInput);
        fails("nul!", ErrorKind::Unexpected);
        fails("-", ErrorKind::BadNumber);
        fails("1.", ErrorKind::BadNumber);
        fails("1e", ErrorKind::BadNumber);
        fails(".5", ErrorKind::Unexpected);
        fails("+1", ErrorKind::Unexpected);
        fails("01", ErrorKind::TrailingText);
        fails("[01]", ErrorKind::Unexpected);
        fails("[1] x", ErrorKind::TrailingText);
    }

    #[test]
    fn stops_at_max_depth() {
        assert!(parse(&nested(MAX_DEPTH)).is_ok());
        fails(&nested(MAX_DEPTH + 1), ErrorKind::TooDeep);
        fails(&nested(100_000), ErrorKind::TooDeep);
    }

    #[test]
    fn names_where_it_stopped() {
        assert_eq!(parse("[1, x]").unwrap_err(), ParseError { kind: ErrorKind::Unexpected, at: 4 });
        assert_eq!(parse(r#""ab\ud800""#).unwrap_err().at, 3);
    }

    #[test]
    fn writes_what_it_reads() {
        let text = r#"{"op":2,"d":{"token":"t","intents":513,"properties":{"os":"linux"},"list":[1,-2.5,true,null,"q\"\\\n\u0001🦀"]}}"#;
        let value = parse(text).unwrap();
        let written = value.to_text();
        assert_eq!(parse(&written).unwrap(), value);
        assert_eq!(Json::String("\u{1}\u{1f}".to_string()).to_text(), r#""\u0001\u001f""#);
    }

    #[test]
    fn reads_the_first_of_two_equal_keys() {
        let value = parse(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(value.get("a").and_then(Json::as_u64), Some(1));
        assert_eq!(value.get("b"), None);
    }
}
