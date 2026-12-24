//! JSON, one object to a line.
/// The version of the form that all lines have. New fields do not change it, anything else
/// does.
pub const SCHEMA: u64 = 2;

/// A text as a JSON string.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    push_quoted(&mut out, text);
    out
}
pub(crate) fn push_quoted(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"')
}
/// Any bytes: text as a string, and all else as an object with its base64.
pub(crate) fn push_bytes(out: &mut String, bytes: &[u8]) {
    match std::str::from_utf8(bytes) {
        Ok(text) => push_quoted(out, text),
        Err(_) => {
            out.push_str("{\"base64\":\"");
            const DIGITS: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            for three in bytes.chunks(3) {
                let byte = |n: usize| u32::from(three.get(n).copied().unwrap_or(0));
                let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
                for n in 0..4 {
                    out.push(match n <= three.len() {
                        true => DIGITS[(bits >> (18 - 6 * n) & 63) as usize].into(),
                        false => '=',
                    })
                }
            }
            out.push_str("\"}")
        }
    }
}
pub(crate) fn bytes(bytes: &[u8]) -> String {
    let mut out = String::new();
    push_bytes(&mut out, bytes);
    out
}
/// A list of values that are JSON already.
pub fn list(all: impl IntoIterator<Item = String>) -> String {
    let mut out = String::from("[");
    for (n, one) in all.into_iter().enumerate() {
        if n != 0 {
            out.push(',')
        }
        out.push_str(&one)
    }
    out.push(']');
    out
}
/// One line. Its fields keep the order in which they are given.
pub struct Object(String);
impl Object {
    pub fn new(kind: &str) -> Self {
        Self(format!("{{\"type\":{}", quote(kind)))
    }
    /// A field whose value is JSON already.
    pub fn raw(&mut self, name: &str, value: &str) -> &mut Self {
        self.0.push_str(&format!(",\"{name}\":{value}"));
        self
    }
    pub fn text(&mut self, name: &str, value: &str) -> &mut Self {
        let value = quote(value);
        self.raw(name, &value)
    }
    pub fn number(&mut self, name: &str, value: u64) -> &mut Self {
        self.raw(name, &value.to_string())
    }
    pub fn flag(&mut self, name: &str, value: bool) -> &mut Self {
        self.raw(name, if value { "true" } else { "false" })
    }
    /// A text that may be missing.
    pub(crate) fn maybe(&mut self, name: &str, value: Option<&str>) -> &mut Self {
        match value {
            Some(text) => self.text(name, text),
            None => self.raw(name, "null"),
        }
    }
    /// The line without its line break.
    pub fn line(&self) -> String {
        format!("{}}}", self.0)
    }
}
/// The last line of every answer. Without it, the answer is not complete.
pub fn end() -> Object {
    let mut end = Object::new("end");
    end.number("schema", SCHEMA);
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_byte_can_be_written() {
        assert_eq!(bytes("é\"\\\n\u{1}".as_bytes()), "\"é\\\"\\\\\\n\\u0001\"");
        for (raw, told) in [
            (&b"\xff"[..], "/w=="),
            (b"\xff\xfe", "//4="),
            (b"\xff\xfe\0", "//4A"),
            (b"\xe9t\xe9s", "6XTpcw=="),
        ] {
            assert_eq!(bytes(raw), format!("{{\"base64\":\"{told}\"}}"));
        }
        let mut line = Object::new("x");
        line.text("a", "b").number("n", 3).flag("f", false);
        assert_eq!(line.line(), r#"{"type":"x","a":"b","n":3,"f":false}"#);
    }
}
