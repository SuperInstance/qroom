//! Minimal JSON: a value tree, a strict parser and a deterministic writer.
//!
//! The rules a kernel cares about: nesting is bounded ([`MAX_DEPTH`]),
//! duplicate object keys are rejected, raw control characters are rejected
//! inside strings, every number is finite, and every value has exactly one
//! serialization — object keys keep insertion order, integral numbers print
//! without a fraction, and non-ASCII text is passed through as UTF-8.

use std::fmt;

/// Deepest nesting the parser will accept.
pub const MAX_DEPTH: usize = 64;

/// A JSON value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// `null`
    Null,
    /// `true` or `false`
    Bool(bool),
    /// A finite number.
    Num(f64),
    /// A UTF-8 string.
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object; keys in insertion order, unique.
    Obj(Vec<(String, Json)>),
}

/// Why a document was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonError {
    /// An unexpected byte, or the end of input, at `pos`.
    Unexpected {
        /// Byte offset into the input.
        pos: usize,
        /// What was expected instead.
        what: &'static str,
    },
    /// Non-whitespace after the top-level value.
    Trailing {
        /// Byte offset of the first stray byte.
        pos: usize,
    },
    /// Nesting deeper than [`MAX_DEPTH`].
    Depth {
        /// Byte offset where the limit was hit.
        pos: usize,
    },
    /// A malformed escape sequence or surrogate pair.
    Escape {
        /// Byte offset of the backslash.
        pos: usize,
    },
    /// A malformed or non-finite number.
    Number {
        /// Byte offset where the number starts.
        pos: usize,
    },
    /// The same key twice in one object.
    DuplicateKey {
        /// Byte offset of the second occurrence.
        pos: usize,
        /// The repeated key.
        key: String,
    },
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "json: ")?;
        match self {
            JsonError::Unexpected { pos, what } => write!(f, "expected {} at byte {}", what, pos),
            JsonError::Trailing { pos } => write!(f, "trailing content at byte {}", pos),
            JsonError::Depth { pos } => {
                write!(f, "nesting deeper than {} at byte {}", MAX_DEPTH, pos)
            }
            JsonError::Escape { pos } => write!(f, "bad escape sequence at byte {}", pos),
            JsonError::Number { pos } => write!(f, "bad number at byte {}", pos),
            JsonError::DuplicateKey { pos, key } => {
                write!(f, "duplicate key {:?} at byte {}", key, pos)
            }
        }
    }
}

impl std::error::Error for JsonError {}

struct P<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn err(&self, what: &'static str) -> JsonError {
        JsonError::Unexpected { pos: self.i, what }
    }

    fn value(&mut self) -> Result<Json, JsonError> {
        self.ws();
        match self.peek() {
            None => Err(self.err("a value, not the end of input")),
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::Str),
            Some(b't') => self.lit(b"true", Json::Bool(true)),
            Some(b'f') => self.lit(b"false", Json::Bool(false)),
            Some(b'n') => self.lit(b"null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("a value")),
        }
    }

    fn lit(&mut self, word: &[u8], v: Json) -> Result<Json, JsonError> {
        for (k, expected) in word.iter().enumerate() {
            if self.b.get(self.i + k) != Some(expected) {
                let pos = (self.i + k).min(self.b.len());
                return Err(JsonError::Unexpected {
                    pos,
                    what: "a valid literal",
                });
            }
        }
        self.i += word.len();
        Ok(v)
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        let start = self.i;
        let bad = |pos: usize| JsonError::Number { pos };
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.i += 1;
                }
            }
            _ => return Err(bad(self.i)),
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(bad(self.i));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(bad(self.i));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.i += 1;
            }
        }
        let text = std::str::from_utf8(&self.b[start..self.i])
            .map_err(|_| JsonError::Number { pos: start })?;
        let v: f64 = text.parse().map_err(|_| JsonError::Number { pos: start })?;
        if !v.is_finite() {
            return Err(JsonError::Number { pos: start });
        }
        Ok(Json::Num(v))
    }

    fn hex4(&mut self) -> Result<u32, JsonError> {
        let at = self.i;
        let mut v: u32 = 0;
        for _ in 0..4 {
            let d = match self.peek() {
                Some(c @ b'0'..=b'9') => u32::from(c - b'0'),
                Some(c @ b'a'..=b'f') => u32::from(c - b'a' + 10),
                Some(c @ b'A'..=b'F') => u32::from(c - b'A' + 10),
                _ => return Err(JsonError::Escape { pos: self.i }),
            };
            v = v * 16 + d;
            self.i += 1;
        }
        let _ = at;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, JsonError> {
        // self.b[self.i] is the opening quote.
        self.i += 1;
        let mut out = String::new();
        let mut run_start = self.i;
        loop {
            let c = match self.peek() {
                Some(c) => c,
                None => return Err(self.err("a closing quote, not the end of input")),
            };
            match c {
                b'"' => {
                    self.push_run(&mut out, run_start)?;
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.push_run(&mut out, run_start)?;
                    let esc_at = self.i;
                    self.i += 1;
                    let e = match self.peek() {
                        Some(e) => e,
                        None => return Err(self.err("an escape character")),
                    };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let ch = if (0xD800..0xDC00).contains(&hi) {
                                if self.b.get(self.i) == Some(&b'\\')
                                    && self.b.get(self.i + 1) == Some(&b'u')
                                {
                                    self.i += 2;
                                } else {
                                    return Err(JsonError::Escape { pos: esc_at });
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err(JsonError::Escape { pos: esc_at });
                                }
                                let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                char::from_u32(cp).ok_or(JsonError::Escape { pos: esc_at })?
                            } else if (0xDC00..0xE000).contains(&hi) {
                                return Err(JsonError::Escape { pos: esc_at });
                            } else {
                                char::from_u32(hi).ok_or(JsonError::Escape { pos: esc_at })?
                            };
                            out.push(ch);
                        }
                        _ => return Err(JsonError::Escape { pos: esc_at }),
                    }
                    run_start = self.i;
                }
                0x00..=0x1f => return Err(self.err("no raw control character in a string")),
                _ => self.i += 1,
            }
        }
    }

    fn push_run(&self, out: &mut String, start: usize) -> Result<(), JsonError> {
        if self.i > start {
            // The input is a &str, and runs end on ASCII bytes, so every run is valid UTF-8.
            out.push_str(
                std::str::from_utf8(&self.b[start..self.i]).map_err(|_| self.err("utf-8"))?,
            );
        }
        Ok(())
    }

    fn object(&mut self) -> Result<Json, JsonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(JsonError::Depth { pos: self.i });
        }
        // Depth is nesting, not a count of every container ever entered:
        // it goes down again on every way out, including errors.
        let r = self.object_body();
        self.depth -= 1;
        r
    }

    fn object_body(&mut self) -> Result<Json, JsonError> {
        self.i += 1;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Json::Obj(out));
        }
        loop {
            self.ws();
            let key_at = self.i;
            if self.peek() != Some(b'"') {
                return Err(self.err("an object key"));
            }
            let key = self.string()?;
            if out.iter().any(|(k, _)| *k == key) {
                return Err(JsonError::DuplicateKey { pos: key_at, key });
            }
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.err("':' after an object key"));
            }
            self.i += 1;
            let v = self.value()?;
            out.push((key, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Json::Obj(out));
                }
                _ => return Err(self.err("',' or '}'")),
            }
        }
    }

    fn array(&mut self) -> Result<Json, JsonError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(JsonError::Depth { pos: self.i });
        }
        let r = self.array_body();
        self.depth -= 1;
        r
    }

    fn array_body(&mut self) -> Result<Json, JsonError> {
        self.i += 1;
        let mut out = Vec::new();
        self.ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Json::Arr(out));
        }
        loop {
            out.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Json::Arr(out));
                }
                _ => return Err(self.err("',' or ']'")),
            }
        }
    }
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}

fn write_num(n: f64, out: &mut String) {
    if !n.is_finite() {
        out.push_str("null");
    } else if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_992.0 {
        let i = n as i64;
        if i == 0 {
            out.push('0');
        } else {
            out.push_str(&i.to_string());
        }
    } else {
        out.push_str(&n.to_string());
    }
}

impl Json {
    /// An object from key/value pairs, in the given order.
    pub fn obj(pairs: Vec<(&str, Json)>) -> Json {
        Json::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    /// An array.
    pub fn arr(items: Vec<Json>) -> Json {
        Json::Arr(items)
    }

    /// A string value.
    pub fn s(v: impl Into<String>) -> Json {
        Json::Str(v.into())
    }

    /// A number; non-finite values become `null` rather than invalid JSON.
    pub fn n(v: f64) -> Json {
        if v.is_finite() {
            Json::Num(v)
        } else {
            Json::Null
        }
    }

    /// An integer value.
    pub fn i(v: i64) -> Json {
        Json::Num(v as f64)
    }

    /// Parse a complete document.
    pub fn parse(text: &str) -> Result<Json, JsonError> {
        let mut p = P {
            b: text.as_bytes(),
            i: 0,
            depth: 0,
        };
        let v = p.value()?;
        p.ws();
        if p.i != p.b.len() {
            return Err(JsonError::Trailing { pos: p.i });
        }
        Ok(v)
    }

    /// `self[key]`.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// `self[index]`.
    pub fn at(&self, index: usize) -> Option<&Json> {
        match self {
            Json::Arr(items) => items.get(index),
            _ => None,
        }
    }

    /// The string, if this is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// The number, if this is one.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// The number as an integer, only if it is exactly integral.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Num(n) if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_992.0 => {
                Some(*n as i64)
            }
            _ => None,
        }
    }

    /// The number as a `u32`, only if it is exactly integral and in range.
    pub fn as_u32(&self) -> Option<u32> {
        self.as_i64().and_then(|v| u32::try_from(v).ok())
    }

    /// The boolean, if this is one.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// The array, if this is one.
    pub fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// The object's pairs, mutably, if this is one.
    pub fn as_obj_mut(&mut self) -> Option<&mut Vec<(String, Json)>> {
        match self {
            Json::Obj(pairs) => Some(pairs),
            _ => None,
        }
    }

    /// The array, mutably, if this is one.
    pub fn as_arr_mut(&mut self) -> Option<&mut Vec<Json>> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }

    /// The object's pairs, if this is one.
    pub fn as_obj(&self) -> Option<&[(String, Json)]> {
        match self {
            Json::Obj(pairs) => Some(pairs.as_slice()),
            _ => None,
        }
    }

    /// Whether this is `null` (or holds a non-finite number).
    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    /// `self[key].as_str()`.
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Json::as_str)
    }

    /// `self[key].as_f64()`.
    pub fn num(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Json::as_f64)
    }

    /// `self[key].as_i64()`.
    pub fn int(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Json::as_i64)
    }

    /// `self[key].as_u32()`.
    pub fn uint(&self, key: &str) -> Option<u32> {
        self.get(key).and_then(Json::as_u32)
    }

    /// `self[key].as_bool()`.
    pub fn bool(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(Json::as_bool)
    }

    /// `self[key].as_arr()`.
    pub fn list(&self, key: &str) -> Option<&[Json]> {
        self.get(key).and_then(Json::as_arr)
    }

    /// `self[key].as_obj()`.
    pub fn obj_pairs(&self, key: &str) -> Option<&[(String, Json)]> {
        self.get(key).and_then(Json::as_obj)
    }

    /// Builder: set a key on an object (replacing an existing one). Panics if
    /// this is not an object.
    pub fn set(mut self, key: &str, v: Json) -> Json {
        self.set_in_place(key, v);
        self
    }

    /// Builder in place: set a key on an object (replacing an existing one).
    /// Returns `false` if this is not an object.
    pub fn set_in_place(&mut self, key: &str, v: Json) -> bool {
        match self {
            Json::Obj(pairs) => {
                match pairs.iter_mut().find(|(k, _)| k == key) {
                    Some(slot) => slot.1 = v,
                    None => pairs.push((key.to_string(), v)),
                }
                true
            }
            _ => false,
        }
    }

    /// The two-space-indented serialization.
    pub fn pretty(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, Some(2), 0);
        out
    }

    fn write(&self, out: &mut String, indent: Option<usize>, level: usize) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => write_num(*n, out),
            Json::Str(s) => {
                out.push('"');
                escape(s, out);
                out.push('"');
            }
            Json::Arr(items) => {
                out.push('[');
                for (k, item) in items.iter().enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    self.gap(out, indent, level + 1);
                    item.write(out, indent, level + 1);
                }
                if !items.is_empty() {
                    self.gap(out, indent, level);
                }
                out.push(']');
            }
            Json::Obj(pairs) => {
                out.push('{');
                for (k, (key, v)) in pairs.iter().enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    self.gap(out, indent, level + 1);
                    out.push('"');
                    escape(key, out);
                    out.push_str(if indent.is_some() { "\": " } else { "\":" });
                    v.write(out, indent, level + 1);
                }
                if !pairs.is_empty() {
                    self.gap(out, indent, level);
                }
                out.push('}');
            }
        }
    }

    fn gap(&self, out: &mut String, indent: Option<usize>, level: usize) {
        if let Some(n) = indent {
            out.push('\n');
            out.extend(std::iter::repeat(' ').take(n * level));
        }
    }
}

impl std::fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        self.write(&mut out, None, 0);
        f.write_str(&out)
    }
}

impl std::ops::Index<&str> for Json {
    type Output = Json;
    /// `v["key"]`; panics if this is not an object or lacks the key.
    fn index(&self, key: &str) -> &Json {
        self.get(key).expect("no such key")
    }
}

impl std::ops::Index<usize> for Json {
    type Output = Json;
    /// `v[i]`; panics if this is not an array or `i` is out of range.
    fn index(&self, i: usize) -> &Json {
        self.at(i).expect("index out of range")
    }
}

impl std::ops::IndexMut<&str> for Json {
    fn index_mut(&mut self, key: &str) -> &mut Json {
        match self {
            Json::Obj(pairs) => {
                &mut pairs
                    .iter_mut()
                    .find(|(k, _)| k == key)
                    .expect("no such key")
                    .1
            }
            _ => panic!("not an object"),
        }
    }
}

impl std::ops::IndexMut<usize> for Json {
    fn index_mut(&mut self, i: usize) -> &mut Json {
        match self {
            Json::Arr(items) => items.get_mut(i).expect("index out of range"),
            _ => panic!("not an array"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn depth_is_nesting_not_a_count_of_containers() {
        // 300 sibling objects on one level are not deep.
        let many = format!(
            "[{}]",
            (0..300)
                .map(|i| format!("{{\"k\":{i}}}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(Json::parse(&many).is_ok(), "breadth is not depth");
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(Json::parse(&deep(MAX_DEPTH)).is_ok());
        assert!(matches!(
            Json::parse(&deep(MAX_DEPTH + 1)),
            Err(JsonError::Depth { .. })
        ));
        // A refusal leaves the reader no deeper than it was: the next parse is judged afresh.
        for _ in 0..3 {
            assert!(Json::parse(&deep(MAX_DEPTH + 1)).is_err());
            assert!(Json::parse("[[[[1]]]]").is_ok());
        }
        // Strings that mention brackets are just strings.
        let doc = format!(
            "{{\"doc\":\"args: {{id, approve}} [x] {}\",\"v\":[1,2]}}",
            deep(200)
        );
        let v = Json::parse(&doc).unwrap();
        assert_eq!(v.uint("v"), None);
        assert_eq!(v.get("v").unwrap().at(1), Some(&Json::i(2)));
        assert!(v.str("doc").unwrap().contains("[x]"));
        // The real shape that caught this: a snapshot with dozens of sibling records.
        let action = |n: i64| Json::obj(vec![("n", Json::i(n)), ("ui", Json::arr(vec![]))]);
        let record = |i: i64| {
            Json::obj(vec![(
                "actions",
                Json::arr((0..3).map(|k| action(i * 10 + k)).collect()),
            )])
        };
        let snapshot = Json::parse(&Json::arr((0..80).map(record).collect()).to_string()).unwrap();
        assert_eq!(snapshot.at(79).unwrap().list("actions").unwrap().len(), 3);
        assert_eq!(
            snapshot.at(79).unwrap().list("actions").unwrap()[2].int("n"),
            Some(792)
        );
    }

    #[test]
    fn indexes() {
        let mut v = Json::parse(r#"{"a":[1,{"b":2}]}"#).unwrap();
        assert_eq!(v["a"][1]["b"], Json::i(2));
        v["a"][1]["b"] = Json::s("x");
        assert_eq!(v.to_string(), r#"{"a":[1,{"b":"x"}]}"#);
        assert!(v.as_arr_mut().is_none() && v.as_obj_mut().is_some());
    }

    #[test]
    fn parses_the_grammar() {
        let doc = r#" {"a": [1, -2.5, 1e3, 0.25, -0], "b": {"c": true, "d": false, "e": null}, "f": "héllo \ud83d\ude00 \"q\" \\ \/ \b\f\n\r\t"} "#;
        let v = Json::parse(doc).unwrap();
        assert_eq!(v.uint("a"), None);
        assert_eq!(v.get("a").unwrap().at(0), Some(&Json::i(1)));
        assert_eq!(v.get("a").unwrap().at(1), Some(&Json::n(-2.5)));
        assert_eq!(v.get("a").unwrap().at(2), Some(&Json::n(1000.0)));
        assert_eq!(
            v.str("f").unwrap(),
            "héllo \u{1F600} \"q\" \\ / \u{8}\u{c}\n\r\t"
        );
        assert!(v.get("b").unwrap().get("e").unwrap().is_null());
        assert!(v.bool("b").is_none());
        assert_eq!(v.get("b").unwrap().bool("c"), Some(true));
    }

    #[test]
    fn refuses_malformed_documents() {
        for bad in [
            "",
            " ",
            "{",
            "}",
            "[1,]",
            "{\"a\":1,}",
            "{\"a\" 1}",
            "{'a':1}",
            "tru",
            "nul",
            "01",
            "-",
            "1.",
            ".5",
            "1e",
            "1e+",
            "1e999",
            "+1",
            "NaN",
            "\"\n\"",
            "\"abc",
            "\"\\x\"",
            "\"\\u00\"",
            "\"\\uD800\"",
            "\"\\uD800\\u0041\"",
            "\"\\uDC00\"",
            "{\"a\":1,\"a\":2}",
            "[1] 2",
            "{\"a\":1}x",
            "{\"a\":01}",
        ] {
            assert!(Json::parse(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn depth_is_bounded() {
        let ok = "[".repeat(MAX_DEPTH) + &"]".repeat(MAX_DEPTH);
        assert!(Json::parse(&ok).is_ok());
        let too_deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert_eq!(
            Json::parse(&too_deep),
            Err(JsonError::Depth { pos: MAX_DEPTH })
        );
    }

    #[test]
    fn a_million_brackets_cannot_overflow_a_small_stack() {
        // A hostile document on the smallest stack a thread may have. The
        // depth check comes *before* the recursion, so this is refused at
        // depth 65 and the stack never grows past it. (A core dump of this
        // test binary — SIGABRT, cause never established — was found in the
        // package directory after development; this pins the one property
        // such a dump would most likely have broken.)
        let hostile = "[".repeat(1_000_000);
        let parse = move || Json::parse(&hostile);
        let small = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(parse)
            .unwrap()
            .join();
        assert!(
            matches!(small, Ok(Err(JsonError::Depth { .. }))),
            "refused, not overflowed: {small:?}"
        );
    }

    #[test]
    fn writes_one_canonical_form() {
        let v = Json::obj(vec![
            ("z", Json::n(1.0)),
            (
                "y",
                Json::arr(vec![
                    Json::i(-3),
                    Json::n(0.5),
                    Json::n(2.5e-7),
                    Json::Bool(true),
                    Json::Null,
                ]),
            ),
            ("x", Json::s("a\"b\\c\n\u{7}")),
        ]);
        assert_eq!(
            v.to_string(),
            r#"{"z":1,"y":[-3,0.5,0.00000025,true,null],"x":"a\"b\\c\n\u0007"}"#
        );
        let back = Json::parse(&v.to_string()).unwrap();
        assert_eq!(back, v);
        // Non-finite values never reach the wire as invalid numbers.
        assert_eq!(Json::n(f64::NAN).to_string(), "null");
        assert_eq!(Json::n(f64::INFINITY).to_string(), "null");
        assert_eq!(Json::n(-0.0).to_string(), "0");
    }

    #[test]
    fn numbers_round_trip_exactly() {
        for n in [
            0.1,
            1.0 / 3.0,
            1e-300,
            1.7976931348623157e308,
            5e-324,
            -987654321.123456,
            9007199254740993.0,
        ] {
            let s = Json::n(n).to_string();
            let back = Json::parse(&s).unwrap().as_f64().unwrap();
            assert_eq!(back.to_bits(), n.to_bits(), "{n} -> {s}");
        }
    }

    #[test]
    fn pretty_prints() {
        let v = Json::obj(vec![
            ("a", Json::arr(vec![Json::i(1), Json::i(2)])),
            ("b", Json::obj(vec![])),
        ]);
        assert_eq!(
            v.pretty(),
            "{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {}\n}"
        );
    }

    #[test]
    fn builder_replaces_or_appends() {
        let mut v = Json::obj(vec![("a", Json::i(1))]);
        v.set_in_place("a", Json::i(2));
        v.set_in_place("b", Json::Null);
        assert_eq!(v.to_string(), r#"{"a":2,"b":null}"#);
        let mut not_obj = Json::i(3);
        assert!(!not_obj.set_in_place("a", Json::Null));
    }
}
