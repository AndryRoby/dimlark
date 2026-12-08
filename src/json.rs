// Small JSON reader and writer without crates. Nesting depth is limited when reading.
#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

static NULL_VALUE: J = J::Null;

impl J {
    pub fn get(&self, k: &str) -> &J {
        match self {
            J::Obj(v) => v.iter().find(|(a, _)| a == k).map(|(_, b)| b).unwrap_or(&NULL_VALUE),
            _ => &NULL_VALUE,
        }
    }
    pub fn s(&self) -> Option<&str> {
        match self {
            J::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn arr(&self) -> &[J] {
        match self {
            J::Arr(v) => v,
            _ => &[],
        }
    }
    pub fn as_bool(&self) -> bool {
        matches!(self, J::Bool(true))
    }
    pub fn n(&self) -> Option<f64> {
        match self {
            J::Num(n) => Some(*n),
            _ => None,
        }
    }
}

pub fn parse(t: &str) -> Option<J> {
    let mut p = Parser { b: t.as_bytes(), i: 0, depth: 0 };
    let v = p.value()?;
    p.skip_ws();
    (p.i == p.b.len()).then_some(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    depth: u32,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Option<J> {
        self.skip_ws();
        let c = *self.b.get(self.i)?;
        match c {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(J::Str),
            b't' => self.word(b"true", J::Bool(true)),
            b'f' => self.word(b"false", J::Bool(false)),
            b'n' => self.word(b"null", J::Null),
            _ => self.number(),
        }
    }

    fn word(&mut self, s: &[u8], v: J) -> Option<J> {
        if self.b[self.i..].starts_with(s) {
            self.i += s.len();
            Some(v)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<J> {
        let z = self.i;
        while self.i < self.b.len() && matches!(self.b[self.i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
            self.i += 1;
        }
        std::str::from_utf8(&self.b[z..self.i]).ok()?.parse().ok().map(J::Num)
    }

    fn object(&mut self) -> Option<J> {
        self.depth += 1;
        if self.depth > 128 {
            return None;
        }
        self.i += 1;
        let mut v = Vec::new();
        self.skip_ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            self.depth -= 1;
            return Some(J::Obj(v));
        }
        loop {
            self.skip_ws();
            if self.b.get(self.i) != Some(&b'"') {
                return None;
            }
            let k = self.string()?;
            self.skip_ws();
            if self.b.get(self.i) != Some(&b':') {
                return None;
            }
            self.i += 1;
            let h = self.value()?;
            v.push((k, h));
            self.skip_ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    self.depth -= 1;
                    return Some(J::Obj(v));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self) -> Option<J> {
        self.depth += 1;
        if self.depth > 128 {
            return None;
        }
        self.i += 1;
        let mut v = Vec::new();
        self.skip_ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            self.depth -= 1;
            return Some(J::Arr(v));
        }
        loop {
            v.push(self.value()?);
            self.skip_ws();
            match self.b.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    self.depth -= 1;
                    return Some(J::Arr(v));
                }
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let s = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
        self.i += 4;
        u32::from_str_radix(s, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.i += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let z = self.i;
            while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                self.i += 1;
            }
            out.extend_from_slice(&self.b[z..self.i]);
            match self.b.get(self.i)? {
                b'"' => {
                    self.i += 1;
                    return String::from_utf8(out).ok();
                }
                _ => {
                    self.i += 1;
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let a = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&a) && self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                let b = self.hex4()?;
                                if (0xDC00..0xE000).contains(&b) {
                                    0x10000 + ((a - 0xD800) << 10) + (b - 0xDC00)
                                } else {
                                    0xFFFD
                                }
                            } else {
                                a
                            };
                            char::from_u32(code).unwrap_or('\u{FFFD}')
                        }
                        _ => return None,
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
    }
}

/// JSON string with escaping (quotes, backslashes, control characters).
pub fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn number(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else if n.is_finite() {
        format!("{n}")
    } else {
        "null".into()
    }
}

/// Value as indented JSON text (two spaces, LF line ends, final newline).
pub fn write(v: &J) -> String {
    let mut o = String::new();
    write_into(&mut o, v, 0);
    o.push('\n');
    o
}

fn write_into(o: &mut String, v: &J, depth: usize) {
    let pad = |o: &mut String, d: usize| o.push_str(&"  ".repeat(d));
    match v {
        J::Null => o.push_str("null"),
        J::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
        J::Num(n) => o.push_str(&number(*n)),
        J::Str(s) => o.push_str(&quote(s)),
        J::Arr(a) if a.is_empty() => o.push_str("[]"),
        J::Obj(m) if m.is_empty() => o.push_str("{}"),
        J::Arr(a) => {
            o.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                pad(o, depth + 1);
                write_into(o, x, depth + 1);
                o.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            pad(o, depth);
            o.push(']');
        }
        J::Obj(m) => {
            o.push_str("{\n");
            for (i, (k, x)) in m.iter().enumerate() {
                pad(o, depth + 1);
                o.push_str(&quote(k));
                o.push_str(": ");
                write_into(o, x, depth + 1);
                o.push_str(if i + 1 < m.len() { ",\n" } else { "\n" });
            }
            pad(o, depth);
            o.push('}');
        }
    }
}

/// Merges `new` into `old`: keys of `old` keep their order, known keys get the new value (objects recursively),
/// unknown keys of `old` stay, keys only in `new` are appended. Anything other than two objects gives `new`.
pub fn merge(old: &J, new: &J) -> J {
    match (old, new) {
        (J::Obj(a), J::Obj(b)) => {
            let mut out: Vec<(String, J)> = a
                .iter()
                .map(|(k, v)| match b.iter().find(|(kb, _)| kb == k) {
                    Some((_, vb)) => (k.clone(), merge(v, vb)),
                    None => (k.clone(), v.clone()),
                })
                .collect();
            for (k, v) in b {
                if !a.iter().any(|(ka, _)| ka == k) {
                    out.push((k.clone(), v.clone()));
                }
            }
            J::Obj(out)
        }
        _ => new.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_and_merge() {
        let v = parse(r#"{"a":[1,2.5,{"x":"q\"\n"}],"b":{},"c":[],"d":null,"e":false,"f":-40}"#).unwrap();
        let t = write(&v);
        assert!(!t.contains('\r'));
        assert_eq!(parse(&t), Some(v));
        let old = parse(r#"{"z":1,"keep":{"u":[1]},"n":{"a":1,"mine":"x"}}"#).unwrap();
        let new = parse(r#"{"n":{"a":2},"z":3,"added":true}"#).unwrap();
        let m = merge(&old, &new);
        let J::Obj(keys) = &m else { panic!() };
        assert_eq!(keys.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["z", "keep", "n", "added"]);
        assert_eq!(m.get("z").n(), Some(3.0));
        assert_eq!(m.get("n").get("a").n(), Some(2.0));
        assert_eq!(m.get("n").get("mine").s(), Some("x"));
        assert_eq!(m.get("keep").get("u").arr().len(), 1);
    }

    #[test]
    fn basic() {
        let v = parse(r#"{"a":[1,2.5,-3e2],"b":{"c":"x\"y\\zü😀"},"d":true,"e":null}"#).unwrap();
        assert_eq!(v.get("a").arr().len(), 3);
        assert_eq!(v.get("b").get("c").s(), Some("x\"y\\zü😀"));
        assert!(v.get("d").as_bool());
        assert_eq!(v.get("missing"), &J::Null);
        assert!(parse(r#"{"a":1"#).is_none(), "an incomplete line is refused");
        assert!(parse("[1,2] x").is_none());
        let deep = "[".repeat(500) + &"]".repeat(500);
        assert!(parse(&deep).is_none(), "too deep nesting does not crash");
    }
}
