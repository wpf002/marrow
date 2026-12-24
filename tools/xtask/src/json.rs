//! The part of JSON that QMP needs: a parser for its messages and string quoting for commands.

use std::fmt::Write;

const MAXIMUM_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

impl Value {
    pub fn get(&self, key: &str) -> Option<&Value> {
        let Self::Object(members) = self else {
            return None;
        };
        members.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    pub fn as_str(&self) -> Option<&str> {
        let Self::String(text) = self else {
            return None;
        };
        Some(text)
    }
}

/// Returns `text` as a JSON string literal.
pub fn quote(text: &str) -> String {
    let mut quoted = String::from('"');
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            control if control < ' ' => {
                write!(quoted, "\\u{:04x}", control as u32).expect("writing to a String");
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

pub fn parse(text: &str) -> Result<Value, String> {
    let mut parser = Parser { text, position: 0 };
    let value = parser.value(0)?;
    parser.skip_whitespace();
    if parser.position < text.len() {
        return Err(parser.error("unexpected trailing data"));
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    position: usize,
}

impl Parser<'_> {
    fn error(&self, problem: &str) -> String {
        format!("invalid JSON at byte {}: {problem}", self.position)
    }

    fn rest(&self) -> &str {
        &self.text[self.position..]
    }

    fn skip_whitespace(&mut self) {
        let rest = self.rest();
        let blank = rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
        self.position += blank;
    }

    fn next_char(&mut self) -> Result<char, String> {
        let character =
            self.rest().chars().next().ok_or_else(|| self.error("unexpected end of input"))?;
        self.position += character.len_utf8();
        Ok(character)
    }

    /// Skips whitespace, then consumes `token` if it comes next.
    fn accept(&mut self, token: &str) -> bool {
        self.skip_whitespace();
        let found = self.rest().starts_with(token);
        if found {
            self.position += token.len();
        }
        found
    }

    fn expect(&mut self, token: &str) -> Result<(), String> {
        if self.accept(token) { Ok(()) } else { Err(self.error(&format!("expected {token:?}"))) }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAXIMUM_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        if self.accept("{") {
            self.object(depth)
        } else if self.accept("[") {
            self.array(depth)
        } else if self.accept("\"") {
            Ok(Value::String(self.string()?))
        } else if self.accept("true") {
            Ok(Value::Bool(true))
        } else if self.accept("false") {
            Ok(Value::Bool(false))
        } else if self.accept("null") {
            Ok(Value::Null)
        } else {
            self.number()
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, String> {
        let mut members = Vec::new();
        if self.accept("}") {
            return Ok(Value::Object(members));
        }
        loop {
            self.expect("\"")?;
            let name = self.string()?;
            self.expect(":")?;
            members.push((name, self.value(depth + 1)?));
            if !self.accept(",") {
                self.expect("}")?;
                return Ok(Value::Object(members));
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, String> {
        let mut elements = Vec::new();
        if self.accept("]") {
            return Ok(Value::Array(elements));
        }
        loop {
            elements.push(self.value(depth + 1)?);
            if !self.accept(",") {
                self.expect("]")?;
                return Ok(Value::Array(elements));
            }
        }
    }

    /// Reads the rest of a string whose opening quote has been consumed.
    fn string(&mut self) -> Result<String, String> {
        let mut text = String::new();
        loop {
            match self.next_char()? {
                '"' => return Ok(text),
                '\\' => text.push(self.escape()?),
                control if control < ' ' => return Err(self.error("control character in string")),
                other => text.push(other),
            }
        }
    }

    fn escape(&mut self) -> Result<char, String> {
        match self.next_char()? {
            character @ ('"' | '\\' | '/') => Ok(character),
            'b' => Ok('\u{8}'),
            'f' => Ok('\u{c}'),
            'n' => Ok('\n'),
            'r' => Ok('\r'),
            't' => Ok('\t'),
            'u' => self.unicode_escape(),
            _ => Err(self.error("unknown escape")),
        }
    }

    /// Characters outside the basic plane are written as two escapes, a UTF-16 surrogate pair.
    fn unicode_escape(&mut self) -> Result<char, String> {
        let first = self.hex_unit()?;
        let mut units = vec![first];
        if (0xd800..0xdc00).contains(&first) && self.rest().starts_with("\\u") {
            self.position += "\\u".len();
            units.push(self.hex_unit()?);
        }
        let mut decoded = char::decode_utf16(units);
        match (decoded.next(), decoded.next()) {
            (Some(Ok(character)), None) => Ok(character),
            _ => Err(self.error("unpaired surrogate")),
        }
    }

    fn hex_unit(&mut self) -> Result<u16, String> {
        let mut unit = 0;
        for _ in 0..4 {
            let digit = self.next_char()?.to_digit(16);
            let digit = digit.ok_or_else(|| self.error("expected a hexadecimal digit"))?;
            unit = unit << 4 | digit as u16;
        }
        Ok(unit)
    }

    fn number(&mut self) -> Result<Value, String> {
        let rest = self.rest();
        let is_number_character = |character: char| {
            character.is_ascii_digit() || matches!(character, '-' | '+' | '.' | 'e' | 'E')
        };
        let length = rest.find(|character| !is_number_character(character)).unwrap_or(rest.len());
        let number = rest[..length].parse().map_err(|_| self.error("expected a value"))?;
        self.position += length;
        Ok(Value::Number(number))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_qmp_greeting() {
        let greeting = r#"{"QMP": {"version": {"qemu": {"micro": 0, "major": 11}, "package": ""},
            "capabilities": ["oob"]}}"#;
        let value = parse(greeting).unwrap();
        let qmp = value.get("QMP").unwrap();
        let version = qmp.get("version").unwrap();
        assert_eq!(version.get("qemu").unwrap().get("major"), Some(&Value::Number(11.0)));
        assert_eq!(version.get("package").unwrap().as_str(), Some(""));
        assert_eq!(
            qmp.get("capabilities"),
            Some(&Value::Array(vec![Value::String("oob".to_owned())]))
        );
        assert_eq!(value.get("return"), None);
    }

    #[test]
    fn parses_scalars_and_empty_containers() {
        assert_eq!(parse(" null "), Ok(Value::Null));
        assert_eq!(
            parse("[true,false,-1.5e2,{},[]]"),
            Ok(Value::Array(vec![
                Value::Bool(true),
                Value::Bool(false),
                Value::Number(-150.0),
                Value::Object(vec![]),
                Value::Array(vec![]),
            ]))
        );
    }

    #[test]
    fn decodes_string_escapes() {
        assert_eq!(
            parse(r#""a\"\\\/\n\u00e9\ud83d\ude00 b""#),
            Ok(Value::String("a\"\\/\n\u{e9}\u{1f600} b".to_owned()))
        );
        for text in [r#""\ud83d""#, r#""\ud83d\u0041""#, r#""\ude00""#, r#""\x""#, r#""\u12"#] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn quoted_text_parses_back_to_itself() {
        let text = "/tmp/a \"b\"\\c\n\t\u{1}\u{e9}\u{1f600}";
        assert_eq!(parse(&quote(text)), Ok(Value::String(text.to_owned())));
        assert_eq!(quote("a\"\n"), "\"a\\\"\\u000a\"");
    }

    #[test]
    fn rejects_malformed_documents() {
        for text in ["", "{", "[1,]", "{\"a\" 1}", "{a:1}", "\"open", "1 2", "nul", "\"\n\"", "--1"]
        {
            assert!(parse(text).is_err(), "{text}");
        }
        assert!(parse(&"[".repeat(100_000)).unwrap_err().contains("nested too deeply"));
    }
}
