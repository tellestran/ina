//! A language server client: diagnostics and hover.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Sender};

use serde_json::{Value, json};

use ina_plugin::Launch;

use crate::nav::Ask;
use crate::palette::Symbol;

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    /// Zero-based line, and byte columns in it.
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub error: bool,
    pub message: String,
    /// The server that said it.
    pub server: &'static str,
}

#[derive(Debug)]
pub enum Event {
    Message(Value),
    Exited,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Starting,
    Ready,
    Exited,
}

/// What the app should know after [`Client::handle`].
#[derive(Debug)]
pub enum Outcome {
    Nothing,
    Changed,
    Diagnostics { path: PathBuf, items: Vec<RawDiagnostic> },
    Hover { id: u64, text: String },
    Located { id: u64, places: Vec<(PathBuf, usize, usize)> },
    Symbols { path: PathBuf, symbols: Vec<Symbol> },
}

/// A diagnostic in the server's own columns, until the file's text is at hand.
#[derive(Clone, Debug, PartialEq)]
pub struct RawDiagnostic {
    pub start: (usize, usize),
    pub end: (usize, usize),
    pub error: bool,
    pub message: String,
}

enum Asked {
    Initialize,
    Hover,
    Diagnostics(PathBuf),
    Locate,
    Symbols(PathBuf),
}

struct Doc {
    version: i64,
    language: &'static str,
    text: std::sync::Arc<String>,
}

pub struct Client {
    child: Child,
    out: Sender<String>,
    pub state: State,
    pub utf8: bool,
    pull: bool,
    next: u64,
    asked: HashMap<u64, Asked>,
    docs: HashMap<PathBuf, Doc>,
}

pub fn uri(path: &Path) -> String {
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

fn from_uri(uri: &str) -> Option<PathBuf> {
    let b = uri.strip_prefix("file://")?.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let code = (b[i] == b'%').then(|| std::str::from_utf8(b.get(i + 1..i + 3)?).ok()).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).ok().map(PathBuf::from)
}

/// A server's column in `line` as a byte offset, and back.
pub fn to_byte(line: &str, col: usize, utf8: bool) -> usize {
    if utf8 {
        return (0..=col.min(line.len())).rev().find(|&i| line.is_char_boundary(i)).unwrap_or(0);
    }
    let mut units = 0;
    for (i, c) in line.char_indices() {
        if units >= col {
            return i;
        }
        units += c.len_utf16();
    }
    line.len()
}

pub fn from_byte(line: &str, byte: usize, utf8: bool) -> usize {
    if utf8 { byte } else { line[..byte].encode_utf16().count() }
}

fn read_message(r: &mut impl BufRead) -> Option<Value> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; len.filter(|&n| n <= 64 << 20)?];
    r.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice(&body).unwrap_or(Value::Null))
}

impl Client {
    pub fn start(launch: &Launch, path: &OsStr, root: &Path, send: impl Fn(Event) + Send + 'static) -> Result<Client, String> {
        let Launch { program, args, .. } = launch;
        let mut child = Command::new(program).args(args).current_dir(root).env("PATH", path)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().map_err(|e| format!("{}: {e}", program.display()))?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return Err("no pipes".into()) };
        let (out, rx) = mpsc::channel::<String>();
        let write = move |stdin: &mut ChildStdin, m: String| write!(stdin, "Content-Length: {}\r\n\r\n{m}", m.len()).and_then(|()| stdin.flush());
        std::thread::Builder::new().name("lsp-write".into())
            .spawn(move || while let Ok(m) = rx.recv() { if write(&mut stdin, m).is_err() { break } })
            .map_err(|e| e.to_string())?;
        std::thread::Builder::new().name("lsp-read".into()).spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Some(m) = read_message(&mut r) {
                send(Event::Message(m));
            }
            send(Event::Exited);
        }).map_err(|e| e.to_string())?;
        let mut c = Client { child, out, state: State::Starting, utf8: false, pull: false, next: 1, asked: HashMap::new(), docs: HashMap::new() };
        c.request(Asked::Initialize, "initialize", json!({
            "processId": std::process::id(), "rootUri": uri(root), "clientInfo": {"name": "ina"},
            "workspaceFolders": [{"uri": uri(root), "name": root.file_name().unwrap_or_default().to_string_lossy()}],
            "capabilities": {
                "general": {"positionEncodings": ["utf-8", "utf-16"]},
                "workspace": {"configuration": true, "didChangeWatchedFiles": {"dynamicRegistration": true}, "diagnostics": {"refreshSupport": true}},
                "textDocument": {
                    "definition": {"linkSupport": true}, "references": {}, "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "publishDiagnostics": {}, "diagnostic": {"dynamicRegistration": false},
                    "synchronization": {},
                },
            },
        }));
        Ok(c)
    }

    fn send(&self, v: Value) {
        self.out.send(v.to_string()).ok();
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    fn request(&mut self, what: Asked, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        self.asked.insert(id, what);
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn pull(&mut self, path: &Path) {
        if self.pull && self.state == State::Ready {
            self.request(Asked::Diagnostics(path.to_owned()), "textDocument/diagnostic", json!({"textDocument": {"uri": uri(path)}}));
        }
    }

    fn pull_all(&mut self) {
        for p in self.docs.keys().cloned().collect::<Vec<_>>() {
            self.pull(&p);
        }
    }

    fn did_open(&mut self, path: &Path) {
        let Some(d) = self.docs.get(path) else { return };
        self.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri(path), "languageId": d.language, "version": d.version, "text": &*d.text}}));
        self.pull(path);
    }

    /// The file is open with this text: opens it, or tells the server it changed.
    pub fn sync(&mut self, path: &Path, language: &'static str, text: std::sync::Arc<String>) {
        let ready = self.state == State::Ready;
        if let Some(d) = self.docs.get_mut(path) {
            if d.text == text {
                return;
            }
            d.version += 1;
            d.text = text;
            if ready {
                let params = json!({"textDocument": {"uri": uri(path), "version": d.version}, "contentChanges": [{"text": &*d.text}]});
                self.notify("textDocument/didChange", params);
                self.pull(path);
            }
        } else {
            self.docs.insert(path.to_owned(), Doc { version: 1, language, text });
            if ready {
                self.did_open(path);
            }
        }
    }

    pub fn close(&mut self, path: &Path) {
        if self.docs.remove(path).is_some() && self.state == State::Ready {
            self.notify("textDocument/didClose", json!({"textDocument": {"uri": uri(path)}}));
        }
    }

    /// Files changed on disk (an agent's edits, a checkout).
    pub fn files_changed(&mut self, paths: &[PathBuf]) {
        if self.state != State::Ready || paths.is_empty() {
            return;
        }
        let list: Vec<Value> = paths.iter().map(|p| json!({"uri": uri(p), "type": if p.exists() { 2 } else { 3 }})).collect();
        self.notify("workspace/didChangeWatchedFiles", json!({"changes": list}));
        self.pull_all();
    }

    /// Asks for what's at a position; the answer comes as [`Outcome::Hover`] with this id.
    pub fn hover(&mut self, path: &Path, line: usize, col: usize) -> Option<u64> {
        (self.state == State::Ready && self.docs.contains_key(path)).then(|| {
            self.request(Asked::Hover, "textDocument/hover", json!({"textDocument": {"uri": uri(path)}, "position": {"line": line, "character": col}}))
        })
    }

    /// Asks where a symbol is defined or used; answered by [`Outcome::Located`] with this id.
    pub fn locate(&mut self, what: Ask, path: &Path, line: usize, col: usize) -> Option<u64> {
        if self.state != State::Ready || !self.docs.contains_key(path) {
            return None;
        }
        let method = if what == Ask::Definition { "textDocument/definition" } else { "textDocument/references" };
        Some(self.request(Asked::Locate, method, json!({
            "textDocument": {"uri": uri(path)}, "position": {"line": line, "character": col}, "context": {"includeDeclaration": true},
        })))
    }

    pub fn symbols(&mut self, path: &Path) {
        if self.state == State::Ready && self.docs.contains_key(path) {
            self.request(Asked::Symbols(path.to_owned()), "textDocument/documentSymbol", json!({"textDocument": {"uri": uri(path)}}));
        }
    }

    pub fn handle(&mut self, e: Event) -> Outcome {
        let m = match e {
            Event::Message(m) => m,
            Event::Exited => {
                self.state = State::Exited;
                return Outcome::Changed;
            }
        };
        if let Some(method) = m["method"].as_str() {
            if !m["id"].is_null() {
                let result = match method {
                    "workspace/configuration" => json!(vec![Value::Null; m["params"]["items"].as_array().map_or(0, Vec::len)]),
                    _ => Value::Null,
                };
                self.send(json!({"jsonrpc": "2.0", "id": m["id"], "result": result}));
                if method == "workspace/diagnostic/refresh" {
                    self.pull_all();
                }
                return Outcome::Nothing;
            }
            if method == "textDocument/publishDiagnostics"
                && !self.pull
                && let Some(path) = m["params"]["uri"].as_str().and_then(from_uri)
            {
                return Outcome::Diagnostics { path, items: diagnostics(&m["params"]["diagnostics"]) };
            }
            return Outcome::Nothing;
        }
        let Some(id) = m["id"].as_u64() else { return Outcome::Nothing };
        match self.asked.remove(&id) {
            Some(Asked::Initialize) => {
                let caps = &m["result"]["capabilities"];
                if caps.is_null() {
                    self.state = State::Exited;
                    return Outcome::Changed;
                }
                self.utf8 = caps["positionEncoding"] == "utf-8";
                self.pull = !caps["diagnosticProvider"].is_null();
                self.state = State::Ready;
                self.notify("initialized", json!({}));
                for p in self.docs.keys().cloned().collect::<Vec<_>>() {
                    self.did_open(&p);
                }
                Outcome::Changed
            }
            Some(Asked::Hover) => Outcome::Hover { id, text: hover_text(&m["result"]["contents"]) },
            Some(Asked::Locate) => Outcome::Located { id, places: places(&m["result"]) },
            Some(Asked::Symbols(path)) => {
                let mut symbols = Vec::new();
                gather(&m["result"], 0, &mut symbols);
                Outcome::Symbols { path, symbols }
            }
            Some(Asked::Diagnostics(path)) if m["result"]["kind"] == "full" => {
                Outcome::Diagnostics { path, items: diagnostics(&m["result"]["items"]) }
            }
            _ => Outcome::Nothing,
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

fn hover_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_owned(),
        Value::Array(a) => a.iter().map(hover_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"),
        Value::Object(o) => {
            let value = o.get("value").and_then(Value::as_str).unwrap_or("").trim();
            match o.get("language").and_then(Value::as_str) {
                Some(l) => format!("```{l}\n{value}\n```"),
                None => value.to_owned(),
            }
        }
        _ => String::new(),
    }
}

fn diagnostics(v: &Value) -> Vec<RawDiagnostic> {
    let at = |p: &Value| (p["line"].as_u64().unwrap_or(0) as usize, p["character"].as_u64().unwrap_or(0) as usize);
    v.as_array().into_iter().flatten()
        // Hints (unused code and the like) aren't problems.
        .filter(|d| d["severity"].as_u64().unwrap_or(1) <= 2)
        .map(|d| RawDiagnostic {
            start: at(&d["range"]["start"]),
            end: at(&d["range"]["end"]),
            error: d["severity"].as_u64().unwrap_or(1) == 1,
            message: d["message"].as_str().unwrap_or("").to_owned(),
        })
        .collect()
}

/// A location, several, or links to them.
fn places(v: &Value) -> Vec<(PathBuf, usize, usize)> {
    let one = std::slice::from_ref(v);
    let list = v.as_array().map_or(if v.is_object() { one } else { &[] }, Vec::as_slice);
    list.iter().filter_map(|l| {
        let path = l["uri"].as_str().or(l["targetUri"].as_str()).and_then(from_uri)?;
        let range = if l["range"].is_object() { &l["range"] } else { &l["targetSelectionRange"] };
        Some((path, range["start"]["line"].as_u64()? as usize, range["start"]["character"].as_u64()? as usize))
    }).collect()
}

/// A tree of symbols or a flat list of them, in order.
fn gather(v: &Value, depth: usize, out: &mut Vec<Symbol>) {
    if depth > 16 {
        return;
    }
    for s in v.as_array().into_iter().flatten().take(5000) {
        let range = if s["selectionRange"].is_object() { &s["selectionRange"] } else { &s["location"]["range"] };
        let kind = match s["kind"].as_u64().unwrap_or(0) {
            2..=4 => "module",
            5 => "class",
            6 => "method",
            7 | 8 => "field",
            9 => "constructor",
            10 => "enum",
            11 => "interface",
            12 => "function",
            13 => "variable",
            14 => "constant",
            22 => "case",
            23 => "struct",
            26 => "type",
            _ => "symbol",
        };
        if let (Some(name), Some(line)) = (s["name"].as_str(), range["start"]["line"].as_u64()) {
            out.push(Symbol { name: name.to_owned(), kind, line: line as usize, depth });
        }
        gather(&s["children"], depth + 1, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let p = Path::new("/a b/[id]/é#.ts");
        assert_eq!(from_uri(&uri(p)).as_deref(), Some(p));
    }

    #[test]
    fn columns_convert_both_ways() {
        let line = "é😀x";
        assert_eq!(to_byte(line, 3, false), 6);
        assert_eq!(from_byte(line, 6, false), 3);
        assert_eq!(to_byte(line, 1, true), 0, "not inside a character");
        assert_eq!(to_byte(line, 99, false), line.len());
    }
}
