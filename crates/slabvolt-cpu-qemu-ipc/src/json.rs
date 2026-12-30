//! Minimal, strict, dependency-free JSON value parser and writer for NDJSON IPC frames.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::error::IpcError;

/// A JSON value used for sidecar IPC frames and QMP replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Uint(u64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub(crate) fn as_object(&self) -> Result<&BTreeMap<String, JsonValue>, IpcError> {
        match self {
            Self::Object(map) => Ok(map),
            _ => Err(IpcError::Protocol("expected JSON object".into())),
        }
    }

    pub(crate) fn as_str(&self) -> Result<&str, IpcError> {
        match self {
            Self::Str(s) => Ok(s),
            _ => Err(IpcError::Protocol("expected JSON string".into())),
        }
    }

    pub(crate) fn as_u64(&self) -> Result<u64, IpcError> {
        match self {
            Self::Uint(n) => Ok(*n),
            _ => Err(IpcError::Protocol("expected JSON unsigned integer".into())),
        }
    }

    pub(crate) fn as_bool(&self) -> Result<bool, IpcError> {
        match self {
            Self::Bool(b) => Ok(*b),
            _ => Err(IpcError::Protocol("expected JSON boolean".into())),
        }
    }

    pub(crate) fn as_array(&self) -> Result<&[JsonValue], IpcError> {
        match self {
            Self::Array(items) => Ok(items),
            _ => Err(IpcError::Protocol("expected JSON array".into())),
        }
    }

    pub(crate) fn encode(&self) -> String {
        let mut out = String::new();
        self.write_into(&mut out);
        out
    }

    fn write_into(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Uint(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Str(s) => write_escaped_str(s, out),
            Self::Array(items) => {
                out.push('[');
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    item.write_into(out);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (idx, (k, v)) in map.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    write_escaped_str(k, out);
                    out.push(':');
                    v.write_into(out);
                }
                out.push('}');
            }
        }
    }
}

pub(crate) fn write_escaped_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub(crate) fn parse_json(input: &str) -> Result<JsonValue, IpcError> {
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let val = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(IpcError::Protocol(format!(
            "unexpected trailing data at byte {}",
            parser.pos
        )));
    }
    Ok(val)
}

const MAX_JSON_DEPTH: usize = 32;

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn next_byte(&mut self) -> Result<u8, IpcError> {
        let b = self
            .bytes
            .get(self.pos)
            .copied()
            .ok_or_else(|| IpcError::Protocol("unexpected end of JSON input".into()))?;
        self.pos += 1;
        Ok(b)
    }

    fn parse_value(&mut self) -> Result<JsonValue, IpcError> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b'0'..=b'9') => self.parse_uint().map(JsonValue::Uint),
            Some(other) => Err(IpcError::Protocol(format!(
                "unexpected JSON token '{}' at byte {}",
                other as char, self.pos
            ))),
            None => Err(IpcError::Protocol("empty JSON input".into())),
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), IpcError> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(IpcError::Protocol(format!("expected literal at byte {}", self.pos)))
        }
    }

    fn parse_uint(&mut self) -> Result<u64, IpcError> {
        let start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| IpcError::Protocol("invalid UTF-8 in integer".into()))?;
        slice
            .parse::<u64>()
            .map_err(|e| IpcError::Protocol(format!("invalid integer `{slice}`: {e}")))
    }

    fn parse_string(&mut self) -> Result<String, IpcError> {
        if self.next_byte()? != b'"' {
            return Err(IpcError::Protocol("expected opening quote".into()));
        }
        let mut out = String::new();
        loop {
            let b = self.next_byte()?;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self.next_byte()?;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| IpcError::Protocol(format!("invalid unicode escape \\u{code:04x}")))?;
                            out.push(ch);
                        }
                        other => {
                            return Err(IpcError::Protocol(format!("invalid escape \\{}", other as char)));
                        }
                    }
                }
                b if b < 0x80 => out.push(b as char),
                first => {
                    let start = self.pos - 1;
                    let width = if first & 0xE0 == 0xC0 {
                        2
                    } else if first & 0xF0 == 0xE0 {
                        3
                    } else if first & 0xF8 == 0xF0 {
                        4
                    } else {
                        return Err(IpcError::Protocol("invalid UTF-8 lead byte".into()));
                    };
                    let end = start + width;
                    if end > self.bytes.len() {
                        return Err(IpcError::Protocol("truncated UTF-8 sequence".into()));
                    }
                    let s = std::str::from_utf8(&self.bytes[start..end])
                        .map_err(|_| IpcError::Protocol("invalid UTF-8 in string".into()))?;
                    out.push_str(s);
                    self.pos = end;
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, IpcError> {
        let mut val = 0u16;
        for _ in 0..4 {
            let b = self.next_byte()?;
            let digit = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return Err(IpcError::Protocol("invalid hex digit in \\u escape".into())),
            };
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_array(&mut self) -> Result<JsonValue, IpcError> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(IpcError::Protocol("JSON nesting depth exceeded".into()));
        }
        self.depth += 1;
        let _ = self.next_byte()?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.next_byte()? {
                b',' => {}
                b']' => {
                    self.depth -= 1;
                    return Ok(JsonValue::Array(items));
                }
                other => {
                    return Err(IpcError::Protocol(format!(
                        "expected ',' or ']' in array, got '{}'",
                        other as char
                    )));
                }
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, IpcError> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err(IpcError::Protocol("JSON nesting depth exceeded".into()));
        }
        self.depth += 1;
        let _ = self.next_byte()?;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.next_byte()? != b':' {
                return Err(IpcError::Protocol("expected ':' after object key".into()));
            }
            let val = self.parse_value()?;
            map.insert(key, val);
            self.skip_ws();
            match self.next_byte()? {
                b',' => {}
                b'}' => {
                    self.depth -= 1;
                    return Ok(JsonValue::Object(map));
                }
                other => {
                    return Err(IpcError::Protocol(format!(
                        "expected ',' or '}}' in object, got '{}'",
                        other as char
                    )));
                }
            }
        }
    }
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub(crate) fn hex_decode(hex: &str) -> Result<Vec<u8>, IpcError> {
    if !hex.len().is_multiple_of(2) {
        return Err(IpcError::Protocol("odd-length hex payload".into()));
    }
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let (chunks, _) = bytes.as_chunks::<2>();
    for chunk in chunks {
        let hi = decode_nibble(chunk[0])?;
        let lo = decode_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn decode_nibble(b: u8) -> Result<u8, IpcError> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(IpcError::Protocol(format!("invalid hex byte '{}'", b as char))),
    }
}
