//! Getting around: opening a place, going back, finding in the file and the project, and what a
//! language server knows of a symbol.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{PopupItem, PopupMenu, PointerPress, TextEdit, Tx};

use crate::app::{App, EditorTab, Msg, SidebarTab};
use crate::files;
use crate::lsp;
use crate::palette::Naming;
use crate::paths::Shown;
use crate::search::{self, Find, Found, Hit, Running};
use crate::workspace::{Server, Workspace};

const HISTORY: usize = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    root: PathBuf,
    pub rel: String,
    line: usize,
}

/// Where you were, and where Back left from.
#[derive(Default)]
pub struct History {
    back: Vec<Place>,
    forward: Vec<Place>,
}

/// A search of the worktree, or the references to a symbol.
#[derive(Default)]
pub struct Search {
    pub edit: TextEdit,
    /// What `results` are: a query, or "references to x".
    pub title: String,
    pub results: Vec<Found>,
    pub more: bool,
    pub busy: bool,
    running: Running,
    seq: u64,
    due: Option<f64>,
    /// The query as last looked at.
    seen: String,
    /// The results' rows.
    pub shown: Shown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Definition,
    References,
}

impl App {
    /// Opens `rel`, at a line, remembering where this was.
    pub fn go(&mut self, rel: &str, line: Option<usize>, preview: bool) {
        if let Some(p) = self.here() {
            let same = p.rel == rel && line.is_none_or(|l| l == p.line);
            if !same && self.history.back.last() != Some(&p) {
                self.history.back.push(p);
                if self.history.back.len() > HISTORY {
                    self.history.back.remove(0);
                }
            }
            self.history.forward.clear();
        }
        self.place(rel, line, preview);
    }

    fn place(&mut self, rel: &str, line: Option<usize>, preview: bool) {
        self.open(rel, preview, false);
        if let Some(d) = self.ws_mut().and_then(Workspace::current_mut).filter(|d| d.rel == rel) {
            d.reveal = line;
            let rel = rel.to_owned();
            self.follow = Some(rel);
            let Some(d) = self.ws_mut().and_then(Workspace::current_mut) else { return };
            d.restore &= line.is_none();
        }
    }

    /// Opens what a word in the terminal names, if it is an address or a file here.
    pub fn open_link(&mut self, word: &str, tx: &mut Tx) {
        if word.starts_with("https://") || word.starts_with("http://") {
            if let Err(e) = tx.open_url(word) {
                self.say(format!("{word}: {e:?}"));
            }
            return;
        }
        let word = word.strip_prefix("file://").unwrap_or(word);
        let (path, line) = crate::terminal::place(word);
        let Some(root) = self.ws().map(|w| w.root().clone()) else { return };
        // git writes a/ and b/ before its paths.
        let bare = path.strip_prefix("a/").or(path.strip_prefix("b/")).unwrap_or(path);
        let found = [path, bare].iter().map(|p| root.join(p.strip_prefix("./").unwrap_or(p))).find(|p| p.is_file());
        if let Some(p) = found {
            let rel = p.strip_prefix(&root).unwrap_or(&p).to_string_lossy().into_owned();
            self.go(&rel, line.map(|l| l - 1), false);
        }
    }

    fn here(&self) -> Option<Place> {
        let (w, d) = self.ws().zip(self.doc())?;
        let top = (d.scroll.get()[1] / self.line_height()).round() as usize;
        // A line gone to is the place while it's still in sight.
        let seen = top..top + (d.height.get() / self.line_height()) as usize + 1;
        let line = d.marked.filter(|l| seen.contains(l)).unwrap_or(top);
        Some(Place { root: w.root().clone(), rel: d.rel.clone(), line })
    }

    pub fn line_height(&self) -> f32 {
        (self.code_size() * 1.55).round()
    }

    pub fn back(&mut self, forward: bool) {
        let here = self.here();
        let from = if forward { &mut self.history.forward } else { &mut self.history.back };
        let Some(p) = from.pop() else { return };
        let Some(i) = self.spaces.iter().position(|w| *w.root() == p.root) else { return };
        if let Some(h) = here {
            if forward { self.history.back.push(h) } else { self.history.forward.push(h) }
        }
        if i != self.active {
            self.activate(i);
        }
        self.place(&p.rel, Some(p.line), false);
    }

    /// The files you were in last, latest first.
    pub fn recent_files(&self) -> Vec<String> {
        let Some(w) = self.ws() else { return Vec::new() };
        let mut out: Vec<String> = Vec::new();
        let past = self.history.back.iter().rev().filter(|p| p.root == *w.root()).map(|p| &p.rel);
        for rel in past.chain(w.docs.iter().map(|d| &d.rel)) {
            if !out.contains(rel) && w.current().is_none_or(|d| d.rel != *rel) {
                out.push(rel.clone());
            }
        }
        out
    }

    /// Scrolls to a line that was asked for, once its file is there.
    pub fn reveal(&mut self, tx: &mut Tx) -> bool {
        if self.editor_tab != EditorTab::File { return false; }
        let lh = self.line_height();
        let limit = self.cfg.wrap_column;
        let Some(d) = self.ws_mut().and_then(Workspace::current_mut) else { return false };
        let Some(c) = &d.content else { return false };
        let Some(line) = d.reveal.take() else { return false };
        if c.note.is_some() {
            return false;
        }
        let line = line.min(c.lines.len().saturating_sub(1));
        d.marked = Some(line);
        d.show_diff = false;
        let y = (d.wraps(limit).visual(line, 0) as f32 * lh - d.height.get() * 0.35).max(0.0);
        let at = c.at(line, 0);
        d.edit.put(at, at);
        tx.scroll_to_instant(crate::edit::key_of(d), 0.0, y);
        true
    }

    /// Gives the keyboard to the file that shows, when it was just opened or nothing has it.
    pub fn give_caret(&mut self, tx: &mut Tx) {
        if self.palette.is_some() || !(self.take_caret || tx.focused().is_none()) {
            return;
        }
        let Some((path, key)) = self.shown_code().map(|d| (d.path.clone(), crate::edit::key_of(d))) else { return };
        if self.careted.as_ref() != Some(&path) {
            (self.careted, self.take_caret) = (Some(path), false);
            tx.focus_when_shown(key, false);
        }
    }

    // Find in the file.

    pub fn open_find(&mut self, tx: &mut Tx) {
        if self.doc().is_none() { return; }
        let picked = self.picked(tx).filter(|t| !t.is_empty() && !t.contains('\n') && t.len() < 200);
        if let Some(d) = self.ws_mut().and_then(Workspace::current_mut) {
            d.show_diff = false;
        }
        let f = self.find.get_or_insert_default();
        if let Some(t) = picked {
            f.edit = TextEdit::new(t);
        }
        f.edit.set_selection(0, f.edit.text.len());
        tx.focus_when_shown("find-input", false);
    }

    /// Find, with what to replace matches with.
    pub fn open_replace(&mut self, tx: &mut Tx) {
        let had = self.find.is_some();
        self.open_find(tx);
        let Some(f) = &mut self.find else { return };
        let r = f.replace.get_or_insert_with(|| TextEdit::new(""));
        // With a query already there, the keyboard goes to what replaces it.
        if had && !f.edit.text.is_empty() {
            r.set_selection(0, r.text.len());
            tx.focus_when_shown("replace-input", false);
        }
    }

    /// Replaces the match that is shown, and shows the next.
    pub fn replace_one(&mut self, tx: &mut Tx) {
        self.update_find();
        let Some((hit, with)) = self.find.as_ref().and_then(|f| Some((f.hits.get(f.at)?.clone(), f.replace.as_ref()?.text.clone()))) else { return };
        self.edit_doc(tx, |d| {
            let Some(c) = &d.content else { return };
            let at = c.lines.at(hit.line).start;
            d.replace_range(at + hit.start..at + hit.end, &with);
        });
        self.update_find();
        self.show_hit();
    }

    /// Replaces every match, as one step.
    pub fn replace_all(&mut self, tx: &mut Tx) {
        let Some((query, with)) = self.find.as_ref().and_then(|f| Some((f.edit.text.clone(), f.replace.as_ref()?.text.clone()))) else { return };
        let mut n = 0;
        self.edit_doc(tx, |d| n = d.replace_all(&query, &with));
        self.say(match n { 0 => "Nothing to replace".to_owned(), 1 => "Replaced 1".to_owned(), n => format!("Replaced {n}") });
    }

    pub fn close_find(&mut self, tx: &mut Tx) {
        self.find = None;
        self.careted = None;
        tx.blur();
    }

    pub fn find_step(&mut self, forward: bool) {
        if self.editor_tab != EditorTab::File { return; }
        let Some(f) = self.find.as_mut().filter(|f| !f.hits.is_empty()) else { return };
        let n = f.hits.len();
        f.at = (f.at + if forward { 1 } else { n - 1 }) % n;
        self.show_hit();
    }

    pub fn show_hit(&mut self) {
        let Some(line) = self.find.as_ref().and_then(|f| f.hits.get(f.at)).map(|h| h.line) else { return };
        if let Some(d) = self.ws_mut().and_then(Workspace::current_mut) {
            d.reveal = Some(line);
        }
    }

    /// Finds again when the text or the query changed. Called before each view.
    pub fn update_find(&mut self) -> bool {
        if self.editor_tab != EditorTab::File { return false; }
        let top = self.here().map_or(0, |p| p.line);
        let Some(w) = self.spaces.get(self.active) else { return false };
        let (Some(f), Some(c)) = (&mut self.find, w.current().and_then(|d| d.content.as_ref())) else { return false };
        let was = f.query().to_owned();
        if !f.update(c) {
            return false;
        }
        if was != f.edit.text {
            // The first from here on.
            f.at = f.hits.iter().position(|h| h.line >= top).unwrap_or(0);
            self.show_hit();
        }
        true
    }

    // Find in the project.

    pub fn open_search(&mut self, tx: &mut Tx) {
        let picked = self.picked(tx).filter(|t| !t.is_empty() && !t.contains('\n') && t.len() < 200);
        self.show(SidebarTab::Search);
        if let Some(t) = picked {
            self.search.edit = TextEdit::new(t);
        }
        self.search.edit.set_selection(0, self.search.edit.text.len());
        tx.focus_when_shown("search-input", false);
    }

    /// What's being looked for changed: look once the typing pauses.
    fn search_soon(&mut self, tx: &mut Tx) {
        self.search.due = Some(tx.clock() + 0.18);
        tx.wake_after(Duration::from_millis(185));
    }

    pub fn search_now(&mut self) {
        self.search.due = None;
        self.search.seen.clone_from(&self.search.edit.text);
        self.search.running.stop();
        self.search.running = Running::default();
        self.next += 1;
        let (seq, running, query) = (self.next, self.search.running.clone(), self.search.edit.text.clone());
        self.search.seq = seq;
        let Some(root) = self.ws().map(|w| w.root().clone()).filter(|_| !query.trim().is_empty()) else {
            self.search.clear();
            return;
        };
        self.search.busy = true;
        self.task(move || {
            let (results, more) = search::project(&root, &query, &running);
            Msg::Searched { seq, title: query, results, more }
        });
    }

    pub fn poll_search(&mut self, clock: f64, tx: &mut Tx) -> bool {
        // However the text changed: typed, pasted, dictated.
        if self.search.seen != self.search.edit.text {
            self.search.seen.clone_from(&self.search.edit.text);
            if self.search.title != self.search.seen {
                self.search_soon(tx);
            }
        }
        let due = self.search.due.is_some_and(|d| clock >= d);
        if due {
            self.search_now();
        }
        due
    }

    pub fn searched(&mut self, seq: u64, title: String, results: Vec<Found>, more: bool) -> bool {
        if self.search.seq != seq {
            return false;
        }
        let s = &mut self.search;
        (s.busy, s.title, s.results, s.more) = (false, title, results, more);
        s.show(self.cfg.search_tree);
        true
    }

    // Symbols.

    /// The word at a place in the open file.
    fn word_at(&self, line: usize, byte: usize) -> Option<String> {
        let t = self.doc()?.content.as_ref()?.line(line);
        let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let start = t.get(..byte)?.trim_end_matches(part).len();
        let rest = &t[start..];
        let end = rest.find(|c| !part(c)).unwrap_or(rest.len());
        (end > 0).then(|| rest[..end].to_owned())
    }

    /// Asks the file's server where the symbol at a place is defined, or used.
    pub fn ask(&mut self, what: Ask, line: usize, byte: usize) {
        let Some(word) = self.word_at(line, byte) else { return };
        let Some(w) = self.spaces.get_mut(self.active) else { return };
        let Some(d) = w.docs.get(w.doc) else { return };
        let Some(c) = &d.content else { return };
        let (path, text) = (d.path.clone(), c.line(line));
        let asked = w.servers.iter_mut().filter(|s| s.kind.language(&path).is_some()).find_map(|s| {
            let generation = s.generation;
            let l = s.client()?;
            let col = lsp::from_byte(text, byte, l.utf8);
            Some((generation, l.locate(what, &path, line, col)?, l.utf8))
        });
        match asked {
            Some((generation, id, utf8)) => self.asked = Some((generation, id, what, word, utf8)),
            // Without one, the text itself is the best there is.
            None if what == Ask::References => {
                self.search.edit = TextEdit::new(word);
                self.show(SidebarTab::Search);
                self.search_now();
            }
            // What no plugin does isn't there, so nothing is said of it.
            None => {}
        }
    }

    /// Whether a plugin that is on serves the open file. What only a server can do shows only then.
    pub fn served(&self) -> bool {
        self.ws().zip(self.doc()).is_some_and(|(w, d)| w.servers_of(&d.path).next().is_some())
    }

    /// What is selected: in the code, or in other text.
    fn picked(&self, tx: &Tx) -> Option<String> {
        self.shown_code().and_then(|d| d.selected()).map(str::to_owned).or_else(|| tx.text_selection().map(|s| s.text().to_owned()))
    }

    /// Asks at the pointer, or else the caret, for the keyboard's shortcuts.
    pub fn ask_at_pointer(&mut self, what: Ask) {
        if what == Ask::Definition && !self.served() {
            return;
        }
        match self.pointer.or_else(|| self.shown_code().and_then(|d| Some(d.content.as_ref()?.place(d.edit.head)))) {
            Some((line, byte)) => self.ask(what, line, byte),
            None => self.say("Point at a symbol first"),
        }
    }

    pub fn located(&mut self, generation: u64, id: u64, places: Vec<(PathBuf, usize, usize)>) -> bool {
        let Some((_, _, what, word, utf8)) = self.asked.take_if(|a| (a.0, a.1) == (generation, id)) else { return false };
        let Some(root) = self.ws().map(|w| w.root().clone()) else { return false };
        let rel = |p: &Path| p.strip_prefix(&root).unwrap_or(p).to_string_lossy().into_owned();
        match (what, &places[..]) {
            (_, []) => self.say(format!("Nothing found for {word}")),
            (Ask::Definition, [(path, line, _)]) => self.go(&rel(path), Some(*line), false),
            _ => {
                // Reading the lines they are on is for another thread.
                self.search.running.stop();
                self.next += 1;
                let seq = self.next;
                self.search.seq = seq;
                self.search.busy = true;
                self.show(SidebarTab::Search);
                let title = format!("{} {word}", if what == Ask::References { "References to" } else { "Definitions of" });
                let places: Vec<(PathBuf, String, usize, usize)> = places.into_iter().take(search::MAX_IN_PROJECT).map(|(p, l, c)| (p.clone(), rel(&p), l, c)).collect();
                self.task(move || {
                    let mut last: (PathBuf, Vec<String>) = Default::default();
                    let results = places.into_iter().map(|(path, rel, line, col)| {
                        if last.0 != path {
                            let text = std::fs::read_to_string(&path).unwrap_or_default();
                            last = (path, text.lines().map(str::to_owned).collect());
                        }
                        let text = last.1.get(line).map_or("", String::as_str);
                        let start = lsp::to_byte(text, col, utf8);
                        let end = (start + word.len()).min(text.len());
                        let end = if text.is_char_boundary(end) { end } else { start };
                        let (text, at) = search::window(text, start, end);
                        Found { path: rel, hit: Hit { line, start, end }, text, at }
                    }).collect();
                    Msg::Searched { seq, title, results, more: false }
                });
            }
        }
        true
    }

    pub fn ask_symbols(&mut self) {
        let Some(w) = self.spaces.get_mut(self.active) else { return };
        let Some(path) = w.docs.get(w.doc).map(|d| d.path.clone()) else { return };
        for c in w.servers.iter_mut().filter(|s| s.kind.language(&path).is_some()).filter_map(Server::client) {
            c.symbols(&path);
        }
    }

    /// The menu for a place in the code.
    pub fn code_menu(&mut self, line: usize, byte: Option<usize>, at: PointerPress, tx: &mut Tx) {
        let picked = self.picked(tx).filter(|t| !t.is_empty());
        let on = byte.is_some_and(|b| self.word_at(line, b).is_some());
        let mut menu = PopupMenu::new();
        if self.served() {
            menu = menu.item(PopupItem::new("definition", "Go to Definition").enabled(on));
        }
        let menu = menu
            .item(PopupItem::new("references", "Find References").enabled(on))
            .separator()
            .item(PopupItem::new("copy", "Copy").enabled(picked.is_some()))
            .item(PopupItem::new("line", "Copy Path and Line"));
        tx.popup_menu(menu, at, move |a: &mut App, id, tx| match (id, byte) {
            (Some("definition"), Some(b)) => a.ask(Ask::Definition, line, b),
            (Some("references"), Some(b)) => a.ask(Ask::References, line, b),
            (Some("copy"), _) => tx.copy(picked.clone().unwrap_or_default()),
            (Some("line"), _) => {
                if let Some(d) = a.doc() {
                    tx.copy(format!("{}:{}", d.rel, line + 1));
                }
            }
            _ => {}
        });
    }

    /// The menu for a file or folder.
    pub fn path_menu(&mut self, rel: &str, at: PointerPress, tx: &mut Tx) {
        let Some(w) = self.ws() else { return };
        let (path, rel) = (w.root().join(rel), rel.to_owned());
        let file = path.is_file();
        let menu = PopupMenu::new()
            .item(PopupItem::new("open", "Open").enabled(file))
            .item(PopupItem::new("diff", "Show Diff").enabled(w.status(&rel, false).is_some()))
            .separator()
            .item(PopupItem::new("path", "Copy Path"))
            .item(PopupItem::new("rel", "Copy Relative Path"))
            .separator()
            .item(PopupItem::new("new-file", "New File…"))
            .item(PopupItem::new("new-folder", "New Folder…"))
            .item(PopupItem::new("rename", "Rename…"))
            .item(PopupItem::new("trash", "Move to Trash"))
            .separator()
            .item(PopupItem::new("finder", "Reveal in Finder"))
            .item(PopupItem::new("app", "Open in Default App").enabled(file));
        // What is new goes in the folder, or beside the file.
        let dir = if file { rel.rsplit_once('/').map_or(String::new(), |d| format!("{}/", d.0)) } else { format!("{rel}/") };
        tx.popup_menu(menu, at, move |a: &mut App, id, tx| {
            let run = |args: &[&std::ffi::OsStr]| std::process::Command::new("/usr/bin/open").args(args).spawn().map(|mut c| {
                std::thread::spawn(move || c.wait());
            });
            let done = match id {
                Some("open") => { a.go(&rel, None, false); Ok(()) }
                Some("diff") => { a.open(&rel, false, true); Ok(()) }
                Some("path") => { tx.copy(path.to_string_lossy()); Ok(()) }
                Some("rel") => { tx.copy(rel.clone()); Ok(()) }
                Some("new-file") => { a.open_naming(Naming::File, &dir, tx); Ok(()) }
                Some("new-folder") => { a.open_naming(Naming::Folder, &dir, tx); Ok(()) }
                Some("rename") => { a.open_naming(Naming::Rename(rel.clone()), &rel, tx); Ok(()) }
                Some("trash") => { a.trash_path(&rel); Ok(()) }
                Some("finder") => run(&["-R".as_ref(), path.as_os_str()]),
                Some("app") => run(&[path.as_os_str()]),
                _ => Ok(()),
            };
            if let Err(e) = done {
                a.say(e.to_string());
            }
        });
    }
}

// Files and folders.
impl App {
    /// Asks for a new file's or folder's name, beside the open file.
    pub fn ask_new(&mut self, file: bool, tx: &mut Tx) {
        if self.ws().is_none() { return; }
        let dir = self.doc().and_then(|d| d.rel.rsplit_once('/')).map_or(String::new(), |d| format!("{}/", d.0));
        self.open_naming(if file { Naming::File } else { Naming::Folder }, &dir, tx);
    }

    /// Does what a name was typed for, off the UI thread.
    pub fn name_path(&mut self, naming: Naming, typed: &str) {
        let rel = match files::checked(typed) {
            Ok(rel) => rel,
            Err(e) => return self.say(e),
        };
        let Some(root) = self.ws().map(|w| w.root().clone()) else { return };
        if matches!(&naming, Naming::Rename(from) if *from == rel) {
            return;
        }
        self.task(move || {
            let result = match &naming {
                Naming::File => files::make(&root, &rel, true),
                Naming::Folder => files::make(&root, &rel, false),
                Naming::Rename(from) => files::rename(&root, from, &rel),
            };
            Msg::Fs { root, result }
        });
    }

    pub fn trash_path(&mut self, rel: &str) {
        let Some(root) = self.ws().map(|w| w.root().clone()) else { return };
        let rel = rel.to_owned();
        self.task(move || Msg::Fs { result: files::trash(&root, &rel), root });
    }

    /// Follows up on what was done to the files.
    pub fn fs_done(&mut self, root: &Path, result: Result<files::Done, String>) {
        let done = match result {
            Ok(d) => d,
            Err(e) => return self.say(e),
        };
        let Some(i) = self.spaces.iter().position(|w| w.root() == root) else { return };
        match done {
            files::Done::Made { rel, file } => {
                if file && i == self.active {
                    self.open(&rel, false, false);
                }
            }
            // Open files keep what was typed in them, under their new names.
            files::Done::Renamed { from, to } => {
                let w = &mut self.spaces[i];
                let mut moved = Vec::new();
                for d in w.docs.iter_mut().filter(|d| files::within(&d.rel, &from)) {
                    let old = std::mem::replace(&mut d.path, root.join(format!("{to}{}", &d.rel[from.len()..])));
                    d.rel = format!("{to}{}", &d.rel[from.len()..]);
                    moved.push((old, d.rel.clone()));
                }
                for (old, rel) in moved {
                    self.spaces[i].forget(&old);
                    if i == self.active {
                        self.load(rel);
                    }
                }
                self.say(format!("Renamed {from} to {to}"));
            }
            // What was open from there and has nothing unsaved closes.
            files::Done::Trashed(rel) => {
                if i == self.active {
                    while let Some(n) = self.ws().and_then(|w| w.docs.iter().rposition(|d| files::within(&d.rel, &rel) && !d.edit.dirty())) {
                        self.close_doc(n);
                    }
                }
                self.say(format!("Moved {rel} to the Trash"));
            }
        }
        self.scan(i);
        self.sync_lsp();
    }
}

impl Search {
    pub fn clear(&mut self) {
        self.running.stop();
        (self.results, self.title, self.more, self.busy, self.due) = (Vec::new(), String::new(), false, false, None);
        self.shown.set([], false);
    }

    /// Lays out the results again, as a list or in their folders.
    pub fn show(&mut self, tree: bool) {
        let mut files: Vec<(&str, std::ops::Range<usize>)> = Vec::new();
        for (i, f) in self.results.iter().enumerate() {
            match files.last_mut() {
                Some((p, r)) if *p == f.path => r.end = i + 1,
                _ => files.push((&f.path, i..i + 1)),
            }
        }
        self.shown.set(files, tree);
    }
}

impl Find {
    fn query(&self) -> &str {
        self.looked_for()
    }
}
