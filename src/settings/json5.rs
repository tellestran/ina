//! JSON5: reading it, and changing one value while keeping everything else as the user wrote it.
//! VS Code's JSON with comments is JSON5 too.

use std::ops::Range;

use serde_json::{Map, Number, Value};

/// A value and where it is. An object's members are in `members`, in order, duplicates and all.
#[derive(Debug)]
pub struct Node {
    pub value: Value,
    pub span: Range<usize>,
    pub members: Vec<Member>,
}

#[derive(Debug)]
pub struct Member {
    pub key: String,
    start: usize,
    pub node: Node,
}

impl Node {
    /// The last of several members of one name is the one that counts.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.members.iter().rev().find(|m| m.key == key).map(|m| &m.node)
    }
}

const MAX_DEPTH: usize = 64;

struct Parser<'a> {
    s: &'a str,
    at: usize,
    depth: usize,
}

/// The file's value; None when it holds nothing but space and comments.
pub fn parse(s: &str) -> Result<Option<Node>, String> {
    let mut p = Parser { s, at: 0, depth: 0 };
    let parsed = p.skip().and_then(|()| {
        if p.at == s.len() {
            return Ok(None);
        }
        let n = p.value()?;
        p.skip()?;
        if p.at < s.len() { p.fail("unexpected text after the end") } else { Ok(Some(n)) }
    });
    parsed.map_err(|(at, what)| {
        let before = &s[..at];
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        format!("line {}, column {column}: {what}", before.matches('\n').count() + 1)
    })
}

pub fn value(s: &str) -> Result<Value, String> {
    Ok(parse(s)?.map_or(Value::Null, |n| n.value))
}

type Res<T> = Result<T, (usize, String)>;

fn id_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn id_part(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '\u{200c}' | '\u{200d}')
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s[self.at..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, what: &str) -> bool {
        let yes = self.s[self.at..].starts_with(what);
        if yes {
            self.at += what.len();
        }
        yes
    }

    fn fail<T>(&self, what: &str) -> Res<T> {
        Err((self.at, what.to_owned()))
    }

    fn expected<T>(&self, what: &str) -> Res<T> {
        match self.peek() {
            Some(c) => self.fail(&format!("expected {what}, not “{c}”")),
            None => self.fail(&format!("expected {what}, but the file ends")),
        }
    }

    /// Past space and comments.
    fn skip(&mut self) -> Res<()> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() || c == '\u{feff}' => self.at += c.len_utf8(),
                Some('/') if self.s[self.at..].starts_with("//") => {
                    self.at += self.s[self.at..].find(['\n', '\r', '\u{2028}', '\u{2029}']).unwrap_or(self.s.len() - self.at);
                }
                Some('/') if self.s[self.at..].starts_with("/*") => match self.s[self.at + 2..].find("*/") {
                    Some(n) => self.at += n + 4,
                    None => return self.fail("this comment never ends"),
                },
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self) -> Res<Node> {
        let start = self.at;
        let mut members = Vec::new();
        let value = match self.peek() {
            Some('{') => {
                self.enter()?;
                members = self.object()?;
                self.depth -= 1;
                Value::Object(members.iter().map(|m: &Member| (m.key.clone(), m.node.value.clone())).collect::<Map<_, _>>())
            }
            Some('[') => {
                self.enter()?;
                let v = self.array()?;
                self.depth -= 1;
                v
            }
            Some('"' | '\'') => Value::String(self.string()?),
            Some(c) if c.is_ascii_digit() || matches!(c, '+' | '-' | '.') => self.number()?,
            Some(c) if id_start(c) => {
                let word = self.word();
                match &*word {
                    "true" => Value::Bool(true),
                    "false" => Value::Bool(false),
                    "null" => Value::Null,
                    "Infinity" | "NaN" => Value::String(word),
                    _ => {
                        self.at = start;
                        return self.fail(&format!("“{word}” needs quotes"));
                    }
                }
            }
            _ => return self.expected("a value"),
        };
        Ok(Node { value, span: start..self.at, members })
    }

    fn enter(&mut self) -> Res<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { self.fail("nested too deeply") } else { Ok(()) }
    }

    fn object(&mut self) -> Res<Vec<Member>> {
        self.at += 1;
        let mut out = Vec::new();
        loop {
            self.skip()?;
            if self.eat("}") {
                return Ok(out);
            }
            let start = self.at;
            let key = match self.peek() {
                Some('"' | '\'') => self.string()?,
                Some(c) if id_start(c) => self.word(),
                _ => return self.expected("a name or “}”"),
            };
            self.skip()?;
            if !self.eat(":") {
                return self.expected("“:”");
            }
            self.skip()?;
            let node = self.value()?;
            out.push(Member { key, start, node });
            self.skip()?;
            if !self.eat(",") && self.peek() != Some('}') {
                return self.expected("“,” or “}”");
            }
        }
    }

    fn array(&mut self) -> Res<Value> {
        self.at += 1;
        let mut out = Vec::new();
        loop {
            self.skip()?;
            if self.eat("]") {
                return Ok(Value::Array(out));
            }
            out.push(self.value()?.value);
            self.skip()?;
            if !self.eat(",") && self.peek() != Some(']') {
                return self.expected("“,” or “]”");
            }
        }
    }

    fn word(&mut self) -> String {
        let rest = &self.s[self.at..];
        let n = rest.find(|c| !id_part(c)).unwrap_or(rest.len());
        self.at += n;
        rest[..n].to_owned()
    }

    fn string(&mut self) -> Res<String> {
        let start = self.at;
        let quote = self.next();
        let mut out = String::new();
        loop {
            match self.next() {
                c if c == quote => return Ok(out),
                None | Some('\n' | '\r') => {
                    self.at = start;
                    return self.fail("this text never ends");
                }
                Some('\\') => match self.next() {
                    Some('b') => out.push('\u{8}'),
                    Some('f') => out.push('\u{c}'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('v') => out.push('\u{b}'),
                    Some('0') if !self.peek().is_some_and(|c| c.is_ascii_digit()) => out.push('\0'),
                    Some('x') => {
                        let n = self.hex(2)?;
                        out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                    }
                    Some('u') => {
                        let mut n = self.hex(4)?;
                        if (0xd800..0xdc00).contains(&n) && self.eat("\\u") {
                            let low = self.hex(4)?;
                            n = if (0xdc00..0xe000).contains(&low) { 0x10000 + ((n - 0xd800) << 10) + (low - 0xdc00) } else { 0xfffd };
                        }
                        out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                    }
                    // A line's end after a backslash carries the text on.
                    Some('\r') => {
                        self.eat("\n");
                    }
                    Some('\n' | '\u{2028}' | '\u{2029}') => {}
                    Some(c) if !c.is_ascii_digit() => out.push(c),
                    _ => {
                        self.at = start;
                        return self.fail("this text has a “\\” that means nothing");
                    }
                },
                Some(c) => out.push(c),
            }
        }
    }

    fn hex(&mut self, n: usize) -> Res<u32> {
        match self.s.get(self.at..self.at + n).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|h| u32::from_str_radix(h, 16).ok()) {
            Some(v) => {
                self.at += n;
                Ok(v)
            }
            None => self.fail("expected hexadecimal digits"),
        }
    }

    fn number(&mut self) -> Res<Value> {
        let start = self.at;
        let rest = &self.s[start..];
        let mut end = 0;
        for (i, c) in rest.char_indices() {
            let sign = matches!(c, '+' | '-') && (i == 0 || (rest[..i].ends_with(['e', 'E']) && !rest[..i].contains(['x', 'X'])));
            if !(sign || c.is_ascii_alphanumeric() || c == '.') {
                break;
            }
            end = i + 1;
        }
        let text = &rest[..end];
        let digits = text.trim_start_matches(['+', '-']);
        let negative = text.starts_with('-');
        let bad = |p: &Self| p.fail(&format!("“{text}” isn't a number"));
        let value = if digits == "Infinity" || digits == "NaN" {
            Value::String(text.to_owned())
        } else if let Some(h) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
            match i64::from_str_radix(h, 16) {
                Ok(n) if h.bytes().all(|b| b.is_ascii_hexdigit()) => Value::from(if negative { -n } else { n }),
                _ => return bad(self),
            }
        } else {
            let mantissa = digits.split(['e', 'E']).next().unwrap_or("");
            let whole = mantissa.split('.').next().unwrap_or("");
            let shaped = digits.bytes().all(|b| b.is_ascii_digit() || b".eE+-".contains(&b)) && mantissa.bytes().any(|b| b.is_ascii_digit())
                && (whole.len() < 2 || !whole.starts_with('0'));
            let plain = text.trim_start_matches('+');
            match plain.parse::<i64>() {
                Ok(n) if shaped => Value::from(n),
                _ => match plain.parse::<f64>().ok().filter(|_| shaped).and_then(Number::from_f64) {
                    Some(n) => Value::Number(n),
                    None => return bad(self),
                },
            }
        };
        self.at += end;
        Ok(value)
    }
}

/// A name as it is written: bare when it can be.
pub fn name(key: &str) -> String {
    let mut c = key.chars();
    let bare = c.next().is_some_and(id_start) && c.all(id_part);
    if bare { key.to_owned() } else { Value::from(key).to_string() }
}

/// The comma right after `at`, past space and comments.
fn comma_after(s: &str, at: usize) -> Option<usize> {
    let mut p = Parser { s, at, depth: 0 };
    p.skip().ok()?;
    (p.peek() == Some(',')).then_some(p.at)
}

/// Adds `key: value` at the end of the object at `span`, whose members are given.
fn add(s: &mut String, span: &Range<usize>, members: &[Member], key: &str, value: &str, indent: &str) {
    let close = span.end - 1;
    let line = s[..close].rfind('\n').map_or(0, |n| n + 1);
    let entry = format!("{indent}{}: {value},\n", name(key));
    if line > span.start && s[line..close].trim().is_empty() {
        s.insert_str(line, &entry);
    } else {
        let outer = &indent[..indent.len().saturating_sub(2)];
        s.insert_str(close, &format!("\n{entry}{outer}"));
    }
    if let Some(last) = members.last().map(|m| m.node.span.end)
        && comma_after(s, last) .is_none_or(|c| c > close)
    {
        s.insert(last, ',');
    }
}

fn root(s: &str) -> Result<Option<Node>, String> {
    match parse(s)? {
        Some(n) if !n.value.is_object() => Err("the file must be an object: { … }".into()),
        n => Ok(n),
    }
}

/// `s` with `section.key` set. Fails when `s` doesn't parse or the section isn't an object.
pub fn set(s: &str, section: &str, key: &str, value: &Value) -> Result<String, String> {
    let mut out = s.to_owned();
    let value = value.to_string();
    let Some(root) = root(s)? else {
        out += &format!("{{\n  {}: {{\n    {}: {value},\n  }},\n}}\n", name(section), name(key));
        return Ok(out);
    };
    match root.get(section) {
        None => add(&mut out, &root.span, &root.members, section, &format!("{{\n    {}: {value},\n  }}", name(key)), "  "),
        Some(sec) if !sec.value.is_object() => out.replace_range(sec.span.clone(), &format!("{{\n    {}: {value},\n  }}", name(key))),
        Some(sec) => match sec.get(key) {
            Some(n) => out.replace_range(n.span.clone(), &value),
            None => add(&mut out, &sec.span, &sec.members, key, &value, "    "),
        },
    }
    Ok(out)
}

fn cut(s: &mut String, m: &Member) {
    let mut cut = m.start..m.node.span.end;
    if let Some(c) = comma_after(s, cut.end) {
        // A comment between the value and its comma stays.
        if s[cut.end..c].trim().is_empty() { cut.end = c + 1 } else { s.replace_range(c..c + 1, " ") }
    }
    let start = s[..cut.start].rfind('\n').map_or(0, |n| n + 1);
    let end = s[cut.end..].find('\n').map_or(s.len(), |n| cut.end + n + 1);
    if start > 0 && s[start..cut.start].trim().is_empty() && s[cut.end..end].trim().is_empty() {
        cut = start..end;
    }
    s.replace_range(cut, "");
}

/// `s` without `section.key`, or without the whole section, every time it is there.
pub fn remove(s: &str, section: &str, key: Option<&str>) -> Result<String, String> {
    let mut out = s.to_owned();
    let Some(root) = root(s)? else { return Ok(out) };
    // From the end, so what is before stays where it was read.
    for sec in root.members.iter().rev().filter(|m| m.key == section) {
        match key {
            None => cut(&mut out, sec),
            Some(k) => sec.node.members.iter().rev().filter(|m| m.key == k).for_each(|m| cut(&mut out, m)),
        }
    }
    Ok(out)
}

/// `s` with a section's value replaced by `text`; unchanged when it has no such section.
pub fn replace_section(s: &str, section: &str, text: &str) -> Result<String, String> {
    let mut out = s.to_owned();
    if let Some(span) = root(s)?.and_then(|r| r.get(section).map(|n| n.span.clone())) {
        out.replace_range(span, text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn it_reads_json5() {
        let v = value("\u{feff}// c\n{ a: 1, $b_2: 'it\\'s', \"c d\": [.5, 5., +1, -2, 0xFF, 1e3, 'x\\\n y',], /* , */ é: null, t: true, e: \"\\u00e9\\ud83d\\ude00\\x41\", }").unwrap();
        assert_eq!(v, json!({"a": 1, "$b_2": "it's", "c d": [0.5, 5.0, 1, -2, 255, 1000.0, "x y"], "é": null, "t": true, "e": "é😀A"}));
        assert_eq!(value(" // nothing\n").unwrap(), Value::Null);
        // And VS Code's themes.
        assert_eq!(value("{ // a\n \"u\": \"http://x, }\\\"//\", /* b\n */ \"l\": [1, 2, // c\n ], }").unwrap(), json!({"u": "http://x, }\"//", "l": [1, 2]}));
    }

    #[test]
    fn what_is_wrong_says_where() {
        for (src, at, what) in [
            ("{\n  a: 1\n  b: 2\n}", "line 3, column 3", "“,”"), ("{ a: dark }", "line 1, column 6", "needs quotes"), ("{ a: 1", "line 1", "ends"),
            ("{ /* x", "line 1, column 3", "never ends"), ("{ a: 'x\n' }", "line 1, column 6", "never ends"), ("{,}", "line 1", "name"), ("[1,,2]", "line 1", "value"),
            ("{} x", "line 1, column 4", "after the end"), ("{ a: 010 }", "line 1", "number"), ("{ a: 1x }", "line 1", "number"), ("{ a.b: 1 }", "line 1, column 4", "“:”"),
            ("{ a: - }", "line 1", "number"), ("{ a: 0x }", "line 1", "number"), ("{ a: '\\u12' }", "line 1", "hexadecimal"), ("{ a: 1e999 }", "line 1", "number"),
        ] {
            let e = parse(src).expect_err(src);
            assert!(e.starts_with(at) && e.contains(what), "{src}: {e}");
        }
        assert!(parse(&"[".repeat(100_000)).unwrap_err().contains("deeply"));
    }

    #[test]
    fn nothing_makes_it_panic() {
        // Every prefix of a file that has everything, and every byte of it knocked out.
        let src = "\u{feff}{ a: [1, 0xF, -.5e+2, 'q\\x41\\u00e9\\ud83d\\ude00'], /* é */ \"k\": { n: null, }, // end\n s: {}, }";
        for (i, c) in src.char_indices() {
            parse(&src[..i]).ok();
            let without = format!("{}{}", &src[..i], &src[i + c.len_utf8()..]);
            for s in [without.clone(), without.replace(' ', "\\")] {
                if set(&s, "s", "x", &json!(1)).is_ok() {
                    remove(&s, "k", Some("n")).unwrap();
                    remove(&s, "a", None).unwrap();
                }
            }
        }
    }

    #[test]
    fn a_change_keeps_comments_and_order() {
        let src = "{\n  // keys\n  keymap: {\n    a: ['x', {y: '}'}], // after a\n    b: 2 // after b\n    // end\n  },\n  other: {} // last\n}\n";
        assert_eq!(set(src, "keymap", "a", &json!("new")).unwrap(), src.replace("['x', {y: '}'}]", "\"new\""));
        let s = set(src, "keymap", "c", &json!(null)).unwrap();
        assert_eq!(s, src.replace("2 // after b\n    // end\n", "2, // after b\n    // end\n    c: null,\n"));
        assert_eq!(remove(&s, "keymap", Some("c")).unwrap(), src.replace("2 //", "2, //"));
        let s = set(src, "new", "k", &json!(1)).unwrap();
        assert_eq!(s, src.replace("{} // last\n", "{}, // last\n  new: {\n    k: 1,\n  },\n"));
        let s = remove(src, "keymap", None).unwrap();
        assert!(s.contains("// keys") && s.contains("// last") && value(&s).unwrap() == json!({"other": {}}), "{s}");
        assert_eq!(replace_section(src, "other", "{ z: 1 }").unwrap(), src.replace("{} //", "{ z: 1 } //"));
    }

    #[test]
    fn every_shape_of_file_can_be_changed_and_changed_back() {
        for src in ["", "// c\n", "{}", "{\n}", "{s:{}}", "{s:{a:1}}", "{s:{a:1,},}", "{ s: { a: 1 /* , */ , } }", "// c\n{\ns:{'a':true}\n}\n// d", "{s: {a: 1, a: 2}}",
            "{s: 5}", "{s: {a: 1}, t: {b: 2}}", "{\r\n  s: {\r\n    a: '\\\\',\r\n  },\r\n}\r\n", "{s:{a:1}, // x\n}", "{s:{a:{b:1}} /* } */}"] {
            let before = value(src).unwrap();
            let s = set(src, "s", "k\"é", &json!(["x", "é"])).unwrap_or_else(|e| panic!("{src}: {e}"));
            let got = value(&s).unwrap_or_else(|e| panic!("{src} -> {s}: {e}"));
            assert_eq!(got["s"]["k\"é"], json!(["x", "é"]), "{src} -> {s}");
            assert_eq!(got["t"], before.get("t").cloned().unwrap_or_default());
            let again = set(&s, "s", "k\"é", &json!(1)).unwrap();
            let undone = value(&remove(&again, "s", Some("k\"é")).unwrap()).unwrap();
            assert_eq!(undone["s"].as_object().map_or(0, Map::len), before.get("s").and_then(Value::as_object).map_or(0, Map::len), "{src}");
            assert!(value(&remove(&s, "s", Some("a")).unwrap()).unwrap()["s"].get("a").is_none(), "{src}");
        }
        assert!(set("[]", "s", "k", &json!(1)).is_err() && set("{", "s", "k", &json!(1)).is_err());
    }
}
