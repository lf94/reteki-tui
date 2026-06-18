use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};

#[derive(Clone, Debug, PartialEq)]
pub enum Edn {
    Nil,
    Bool(bool),
    Integer(i64),
    Float(f64),
    String(String),
    Keyword(String),
    Symbol(String),
    Vector(Vec<Edn>),
    Map(Vec<(Edn, Edn)>),
    Tagged(String, Box<Edn>),
}

impl Edn {
    pub fn keyword(name: impl Into<String>) -> Self {
        Self::Keyword(name.into())
    }

    pub fn string(value: impl Into<String>) -> Self {
        Self::String(value.into())
    }

    pub fn uuid(value: impl Into<String>) -> Self {
        Self::Tagged("uuid".to_string(), Box::new(Self::String(value.into())))
    }

    pub fn map(entries: impl IntoIterator<Item = (Edn, Edn)>) -> Self {
        Self::Map(entries.into_iter().collect())
    }

    pub fn as_keyword(&self) -> Option<&str> {
        match self {
            Self::Keyword(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_string_like(&self) -> Option<&str> {
        match self {
            Self::String(value) | Self::Keyword(value) | Self::Symbol(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_vector(&self) -> Option<&[Edn]> {
        match self {
            Self::Vector(values) => Some(values),
            _ => None,
        }
    }

    #[cfg(test)]
    fn get_key(&self, key: &str) -> Option<&Edn> {
        match self {
            Self::Map(entries) => entries.iter().find_map(|(k, v)| match k {
                Self::Keyword(name) if name == key => Some(v),
                Self::String(name) if name == key => Some(v),
                _ => None,
            }),
            _ => None,
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::Nil => Value::Null,
            Self::Bool(value) => Value::Bool(*value),
            Self::Integer(value) => json!(value),
            Self::Float(value) => json!(value),
            Self::String(value) => Value::String(value.clone()),
            Self::Keyword(value) | Self::Symbol(value) => Value::String(value.clone()),
            Self::Vector(values) => Value::Array(values.iter().map(Self::to_json).collect()),
            Self::Map(entries) => {
                let mut map = Map::new();
                for (key, value) in entries {
                    map.insert(edn_key_to_json_key(key), value.to_json());
                }
                Value::Object(map)
            }
            Self::Tagged(tag, value) => match value.as_ref() {
                Self::String(value) => Value::String(value.clone()),
                _ => {
                    let mut map = Map::new();
                    map.insert("tag".to_string(), Value::String(tag.clone()));
                    map.insert("value".to_string(), value.to_json());
                    Value::Object(map)
                }
            },
        }
    }

    pub fn to_edn(&self) -> String {
        match self {
            Self::Nil => "nil".to_string(),
            Self::Bool(value) => value.to_string(),
            Self::Integer(value) => value.to_string(),
            Self::Float(value) => value.to_string(),
            Self::String(value) => format!("\"{}\"", escape_string(value)),
            Self::Keyword(value) => format!(":{value}"),
            Self::Symbol(value) => value.clone(),
            Self::Vector(values) => format!(
                "[{}]",
                values
                    .iter()
                    .map(Self::to_edn)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            Self::Map(entries) => {
                let body = entries
                    .iter()
                    .flat_map(|(k, v)| [k.to_edn(), v.to_edn()])
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("{{{body}}}")
            }
            Self::Tagged(tag, value) => format!("#{tag} {}", value.to_edn()),
        }
    }
}

fn edn_key_to_json_key(value: &Edn) -> String {
    match value {
        Edn::Keyword(value) | Edn::Symbol(value) | Edn::String(value) => value.clone(),
        Edn::Tagged(_, value) => match value.as_ref() {
            Edn::String(value) | Edn::Symbol(value) | Edn::Keyword(value) => value.clone(),
            _ => value.to_edn(),
        },
        _ => value.to_edn(),
    }
}

fn escape_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn pack_legacy(value: Edn, callback_id: Option<&str>) -> String {
    if let Some(callback_id) = callback_id {
        format!(
            "+{}",
            Edn::Vector(vec![value, Edn::String(callback_id.to_string())]).to_edn()
        )
    } else {
        format!("-{}", value.to_edn())
    }
}

pub fn unpack(input: &str) -> Result<(Edn, Option<String>)> {
    let input = input.trim();
    if let Some(rest) = input.strip_prefix('-') {
        return Ok((parse(rest)?, None));
    }
    if let Some(rest) = input.strip_prefix('+') {
        return unpack_wrapped(rest);
    }

    unpack_wrapped(input)
}

fn unpack_wrapped(input: &str) -> Result<(Edn, Option<String>)> {
    let parsed = parse(input)?;
    let Edn::Vector(values) = parsed else {
        bail!("Sente packet must be an EDN vector");
    };

    if values.len() > 1 && values.first().and_then(Edn::as_keyword).is_some() {
        return Ok((Edn::Vector(values), None));
    }

    match values.as_slice() {
        [value] => Ok((value.clone(), None)),
        [value, callback] => Ok((
            value.clone(),
            Some(
                callback
                    .as_string_like()
                    .ok_or_else(|| anyhow!("Sente callback id must be string-like"))?
                    .to_string(),
            ),
        )),
        _ => bail!("Sente packet must contain one value and optional callback id"),
    }
}

pub fn event(id: &str, data: Option<Edn>) -> Edn {
    let mut values = vec![Edn::keyword(id)];
    if let Some(data) = data {
        values.push(data);
    }
    Edn::Vector(values)
}

pub fn json_to_edn(value: &Value) -> Edn {
    match value {
        Value::Null => Edn::Nil,
        Value::Bool(value) => Edn::Bool(*value),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Edn::Integer(value)
            } else if let Some(value) = value.as_f64() {
                Edn::Float(value)
            } else {
                Edn::String(value.to_string())
            }
        }
        Value::String(value) => Edn::String(value.clone()),
        Value::Array(values) => Edn::Vector(values.iter().map(json_to_edn).collect()),
        Value::Object(values) => Edn::Map(
            values
                .iter()
                .map(|(key, value)| (Edn::Keyword(key.clone()), json_to_edn(value)))
                .collect(),
        ),
    }
}

pub fn parse(input: &str) -> Result<Edn> {
    let mut parser = Parser::new(input);
    let value = parser.parse_value()?;
    parser.skip_ws();
    if parser.peek().is_some() {
        bail!("unexpected trailing EDN input at byte {}", parser.pos);
    }
    Ok(value)
}

struct Parser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn parse_value(&mut self) -> Result<Edn> {
        self.skip_ws();
        match self.peek() {
            Some('"') => self.parse_string().map(Edn::String),
            Some(':') => self.parse_keyword(),
            Some('[') => self.parse_vector(),
            Some('(') => self.parse_list(),
            Some('{') => self.parse_map(),
            Some('#') => self.parse_tagged(),
            Some(_) => self.parse_atom(),
            None => bail!("unexpected end of EDN input"),
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        self.expect('"')?;
        let mut value = String::new();
        while let Some(ch) = self.next() {
            match ch {
                '"' => return Ok(value),
                '\\' => {
                    let escaped = self
                        .next()
                        .ok_or_else(|| anyhow!("unterminated EDN string escape"))?;
                    match escaped {
                        '"' => value.push('"'),
                        '\\' => value.push('\\'),
                        '/' => value.push('/'),
                        'b' => value.push('\u{08}'),
                        'f' => value.push('\u{0c}'),
                        'n' => value.push('\n'),
                        'r' => value.push('\r'),
                        't' => value.push('\t'),
                        'u' => {
                            let hex = self.take_chars(4)?;
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|_| anyhow!("invalid unicode escape \\u{hex}"))?;
                            let ch = char::from_u32(code)
                                .ok_or_else(|| anyhow!("invalid unicode scalar \\u{hex}"))?;
                            value.push(ch);
                        }
                        other => value.push(other),
                    }
                }
                other => value.push(other),
            }
        }
        bail!("unterminated EDN string")
    }

    fn parse_keyword(&mut self) -> Result<Edn> {
        self.expect(':')?;
        let token = self.read_token();
        if token.is_empty() {
            bail!("empty EDN keyword");
        }
        Ok(Edn::Keyword(token))
    }

    fn parse_vector(&mut self) -> Result<Edn> {
        self.expect('[')?;
        let mut values = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_if(']') {
                return Ok(Edn::Vector(values));
            }
            values.push(self.parse_value()?);
        }
    }

    fn parse_list(&mut self) -> Result<Edn> {
        self.expect('(')?;
        let mut values = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_if(')') {
                return Ok(Edn::Vector(values));
            }
            values.push(self.parse_value()?);
        }
    }

    fn parse_map(&mut self) -> Result<Edn> {
        self.expect('{')?;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if self.consume_if('}') {
                return Ok(Edn::Map(entries));
            }
            let key = self.parse_value()?;
            self.skip_ws();
            if self.consume_if('}') {
                bail!(
                    "EDN map has an odd number of forms after key {}",
                    key.to_edn()
                );
            }
            let value = self.parse_value()?;
            entries.push((key, value));
        }
    }

    fn parse_tagged(&mut self) -> Result<Edn> {
        self.expect('#')?;
        if self.consume_if('{') {
            let mut values = Vec::new();
            loop {
                self.skip_ws();
                if self.consume_if('}') {
                    return Ok(Edn::Tagged(
                        "set".to_string(),
                        Box::new(Edn::Vector(values)),
                    ));
                }
                values.push(self.parse_value()?);
            }
        }

        let tag = self.read_token();
        if tag.is_empty() {
            bail!("empty EDN tag");
        }
        let value = self.parse_value()?;
        Ok(Edn::Tagged(tag, Box::new(value)))
    }

    fn parse_atom(&mut self) -> Result<Edn> {
        let token = self.read_token();
        match token.as_str() {
            "" => bail!("expected EDN token"),
            "nil" => Ok(Edn::Nil),
            "true" => Ok(Edn::Bool(true)),
            "false" => Ok(Edn::Bool(false)),
            _ => {
                if let Ok(value) = token.parse::<i64>() {
                    Ok(Edn::Integer(value))
                } else if token.contains('.') {
                    if let Ok(value) = token.parse::<f64>() {
                        Ok(Edn::Float(value))
                    } else {
                        Ok(Edn::Symbol(token))
                    }
                } else {
                    Ok(Edn::Symbol(token))
                }
            }
        }
    }

    fn read_token(&mut self) -> String {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if is_delimiter(ch) {
                break;
            }
            self.next();
        }
        self.input[start..self.pos].to_string()
    }

    fn skip_ws(&mut self) {
        loop {
            let Some(ch) = self.peek() else {
                break;
            };
            if ch.is_whitespace() || ch == ',' {
                self.next();
                continue;
            }
            if ch == ';' {
                while let Some(ch) = self.next() {
                    if ch == '\n' {
                        break;
                    }
                }
                continue;
            }
            break;
        }
    }

    fn take_chars(&mut self, n: usize) -> Result<String> {
        let mut out = String::new();
        for _ in 0..n {
            out.push(
                self.next()
                    .ok_or_else(|| anyhow!("unexpected end of EDN input"))?,
            );
        }
        Ok(out)
    }

    fn expect(&mut self, expected: char) -> Result<()> {
        match self.next() {
            Some(ch) if ch == expected => Ok(()),
            Some(ch) => bail!("expected '{expected}', got '{ch}'"),
            None => bail!("expected '{expected}', got end of input"),
        }
    }

    fn consume_if(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.next();
            true
        } else {
            false
        }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }
}

fn is_delimiter(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, ',' | '[' | ']' | '(' | ')' | '{' | '}' | '"' | ';')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sente_event_packet() {
        let (value, callback) = unpack(r#"-[:lobby/create {:title "TUI" :timer nil}]"#).unwrap();
        assert!(callback.is_none());
        let values = value.as_vector().unwrap();
        assert_eq!(values[0].as_keyword(), Some("lobby/create"));
        assert_eq!(
            values[1].get_key("title").unwrap().as_string_like(),
            Some("TUI")
        );
    }

    #[test]
    fn parses_buffered_events() {
        let (value, _) = unpack(r#"-[[:games/list []] [:lobby/notification "ting"]]"#).unwrap();
        let values = value.as_vector().unwrap();
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn parses_legacy_unwrapped_events() {
        let (value, callback) = unpack(r#"-[:chsk/handshake ["tui-probe" nil]]"#).unwrap();
        assert!(callback.is_none());
        let values = value.as_vector().unwrap();
        assert_eq!(values[0].as_keyword(), Some("chsk/handshake"));
    }

    #[test]
    fn parses_clojure_lists_as_vectors() {
        let value = parse(r#"({:side "Corp"} {:side "Runner"})"#).unwrap();
        let values = value.as_vector().unwrap();
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn parses_reteki_lobby_packet_shape() {
        let (value, _) = unpack(
            r#"-[[:games/list [{:gameid #uuid "00000000-0000-0000-0000-000000000000"
                                :date #inst "2026-06-18T00:00:00.000-00:00"
                                :players ({:side "Corp"} {:side "Runner"})
                                :spectators ()}]]]"#,
        )
        .unwrap();
        let event = value.as_vector().unwrap()[0].as_vector().unwrap();
        let lobby = event[1].as_vector().unwrap()[0].to_json();
        assert_eq!(
            lobby.get("gameid").and_then(serde_json::Value::as_str),
            Some("00000000-0000-0000-0000-000000000000")
        );
        assert_eq!(
            lobby
                .get("players")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(2)
        );
    }

    #[test]
    fn packs_legacy_unwrapped_event_packet() {
        let value = event("lobby/leave", None);
        assert_eq!(pack_legacy(value, None), "-[:lobby/leave]");
    }

    #[test]
    fn packs_legacy_callback_event_packet() {
        let value = event(
            "lobby/join",
            Some(Edn::map([(Edn::keyword("gameid"), Edn::uuid("abc"))])),
        );
        assert_eq!(
            pack_legacy(value, Some("cb1")),
            r#"+[[:lobby/join {:gameid #uuid "abc"}] "cb1"]"#
        );
    }
}
