//! Editing an open file: its caret and selection, undo, the keys that change it, and saving.
//!
//! An edit patches lines, colours and marks (`marks.rs`) in place. A short file is then coloured afresh at once, a
//! longer one on another thread; telling the servers waits for a pause. The caret doesn't blink: at rest, nothing is drawn.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rune::{Drag, Ime, Key, KeyEvent, Phase, TextStyle, Tx};
use rune_kit::syntax::Syntax;
use unicode_segmentation::UnicodeSegmentation;

use crate::app::{App, Msg};
use crate::doc::{self, Doc, Loaded};
use crate::marks::{self, Hunk, Old};
use crate::nav::Ask;
use crate::save::{self, Disk, SaveError, SaveResult};
use crate::settings::keymap::Action;
use crate::workspace::Workspace;

const MAX_UNDO: usize = 2000;
const MAX_UNDO_BYTES: usize = 16 << 20;
/// How long typing pauses before servers are told, and a very long file is coloured.
const PAUSE: f64 = 0.15;
/// Files to here are coloured within the key press: about a millisecond at most.
const COLOUR_IN_PLACE: usize = 64 << 10;
/// Files to here are coloured at each key press, on another thread.
const COLOUR_AT_ONCE: usize = 1 << 20;

struct Change {
    at: usize,
    old: String,
    new: String,
    /// The anchor and head before it.
    before: (usize, usize),
}

/// Places are bytes in the file's text.
#[derive(Default)]
pub struct Edit {
    pub anchor: usize,
    pub head: usize,
    /// The column that going up and down keeps to.
    goal: Option<usize>,
    undo: Vec<Change>,
    redo: Vec<Change>,
    /// What the disk has, while that isn't the text.
    pub disk: Option<Arc<String>>,
    /// What the marks compare with, its lines found once.
    old: Option<Old>,
    /// The disk's changed since, and saving again overwrites it.
    pub conflict: bool,
    /// Saving over it was refused once.
    warned: Option<Disk>,
    /// The next change is an undo step of its own.
    broken: bool,
    /// Changes with the text.
    pub version: u64,
    /// When to colour again.
    due: Option<f64>,
    /// Changed since it was last coloured, which is under way if `colouring`.
    stale: bool,
    colouring: bool,
    pub saving: bool,
    /// What a drag started by selecting: a word or a line.
    origin: Range<usize>,
    pub preedit: String,
    /// Where the brackets are that were added to close typed ones, all on one line.
    closers: Vec<usize>,
}

impl Edit {
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn dirty(&self) -> bool {
        self.disk.is_some()
    }

    fn put(&mut self, anchor: usize, head: usize) {
        (self.anchor, self.head, self.goal, self.broken) = (anchor, head, None, true);
    }
}

impl Loaded {
    pub fn editable(&self) -> bool {
        self.note.is_none() && !self.lossy
    }

    /// The line a place is on, and the byte in it.
    pub fn place(&self, at: usize) -> (usize, usize) {
        let i = self.lines.partition_point(|l| l.start <= at).saturating_sub(1);
        let l = self.lines.get(i).unwrap_or(0..0);
        (i, at.clamp(l.start, l.end) - l.start)
    }

    /// The other way; clamped to the line.
    pub fn at(&self, line: usize, byte: usize) -> usize {
        let Some(l) = self.lines.get(line.min(self.lines.len().saturating_sub(1))) else { return 0 };
        l.start + self.text[l.clone()].floor_char_boundary(byte.min(l.len()))
    }

    /// Whole-file text with `range` replaced, and everything that is by place moved along.
    fn replace(&mut self, range: Range<usize>, new: &str) -> (usize, isize) {
        let (a, b) = (range.start, range.end);
        let (first, last) = (self.place(a).0, self.place(b).0);
        let by = new.len() as isize - range.len() as isize;
        let moved = |n: usize| n.wrapping_add_signed(by);
        let from = self.lines.at(first).start;
        let to = moved(self.lines.at(last).end);
        let text = Arc::make_mut(&mut self.text);
        text.replace_range(range, new);
        let lines: Vec<Range<usize>> = doc::split(&text[from..to]).into_iter().map(|l| l.start + from..l.end + from).collect();
        let grown = lines.len() as isize - (last - first + 1) as isize;
        self.widest = lines.iter().map(|l| doc::columns(&text[l.clone()]).min(doc::MAX_COLUMNS)).fold(self.widest, usize::max);
        self.lines.replace(first..last + 1, lines, by);
        let left = self.tokens.partition_point(|(r, _)| r.end as usize <= a);
        let right = self.tokens.partition_point(|(r, _)| (r.start as usize) < b);
        let touched = (left..right).filter_map(|i| {
            let (r, kind) = self.tokens.at(i);
            let (s, e) = (r.start as usize, r.end as usize);
            let start = if s < a { s } else { a + new.len() };
            let end = if e > b { moved(e) } else { a };
            (start < end).then_some((start as u32..end as u32, kind))
        }).collect();
        self.tokens.replace(left..right, touched, by);
        (last, grown)
    }
}

impl Doc {
    fn apply(&mut self, range: Range<usize>, new: &str) -> String {
        let Some(c) = &mut self.content else { return String::new() };
        let range_at = range.clone();
        self.edit.disk.get_or_insert_with(|| c.text.clone());
        let old = c.text[range.clone()].to_owned();
        // Looked up while the text is still what the disk has.
        let before = match &c.base {
            Some(b) => b.old(),
            // Saved but not read back, the file still differs from the commit.
            None => self.edit.old.as_ref().map(|o| o.text.clone()).or_else(|| self.edit.disk.clone()),
        };
        match before {
            Some(t) if self.edit.old.as_ref().is_some_and(|o| Arc::ptr_eq(&o.text, &t)) => {}
            t => self.edit.old = t.map(Old::new),
        }
        let first = c.place(range.start).0;
        let (last, grown) = c.replace(range, new);
        if let (Some(old), Some(hunks)) = (&self.edit.old, &mut c.hunks) {
            let (text, lines) = (&c.text, &c.lines);
            if !marks::edited(hunks, &mut c.marks, old, |i| lines.get(i).map_or("", |r| &text[r]), lines.len(), first, last, grown) {
                c.hunks = None;
            }
        } else {
            for m in c.marks.iter_mut().filter(|m| m.0 > last) {
                m.0 = m.0.wrapping_add_signed(grown);
            }
            let n = c.lines.len();
            c.marks.retain(|m| m.0 < n);
            c.marks.dedup_by_key(|m| m.0);
        }
        self.edit.version += 1;
        let (a, b, n) = (range_at.start, range_at.end, new.len());
        self.edit.closers.retain_mut(|p| {
            if *p >= b {
                *p = *p - (b - a) + n;
                return true;
            }
            *p < a
        });
        self.diagnostics.retain_mut(|d| {
            if (first..=last).contains(&d.line) {
                return false;
            }
            if d.line > last {
                d.line = d.line.wrapping_add_signed(grown);
            }
            true
        });
        (self.diff, self.blame, self.marked, self.preview) = (None, None, None, false);
        old
    }

    /// Replaces `range` with `new` and leaves the selection as given. `typed` joins the step before.
    fn change(&mut self, range: Range<usize>, new: &str, anchor: usize, head: usize, typed: bool) {
        if range.is_empty() && new.is_empty() || !self.content.as_ref().is_some_and(Loaded::editable) {
            return;
        }
        let before = (self.edit.anchor, self.edit.head);
        let at = range.start;
        let old = self.apply(range, new);
        let e = &mut self.edit;
        e.redo.clear();
        let joins = typed && !e.broken && old.is_empty() && e.undo.last().is_some_and(|c| c.old.is_empty() && c.at + c.new.len() == at);
        match e.undo.last_mut().filter(|_| joins) {
            Some(c) => c.new.push_str(new),
            None => e.undo.push(Change { at, old, new: new.to_owned(), before }),
        }
        let mut size: usize = e.undo.iter().map(|c| c.old.len() + c.new.len()).sum();
        while e.undo.len() > 1 && (e.undo.len() > MAX_UNDO || size > MAX_UNDO_BYTES) {
            let gone = e.undo.remove(0);
            size -= gone.old.len() + gone.new.len();
        }
        e.put(anchor, head);
        e.broken = !typed;
        self.settle();
    }

    /// Text that is the disk's again has nothing to save, however it came to be.
    fn settle(&mut self) {
        let e = &mut self.edit;
        if e.saving {
            return;
        }
        // Lengths differ after nearly every key, and then nothing is compared.
        let Some(c) = &mut self.content else { return };
        if let Some(disk) = e.disk.take_if(|d| **d == *c.text) {
            c.text = disk;
            (e.conflict, e.warned) = (false, None);
        }
    }

    /// Colours a change at once if that is quick, else leaves it to [`App::poll_edit`].
    fn recolour(&mut self) {
        let Some(c) = &mut self.content else { return };
        self.edit.stale = c.text.len() > COLOUR_IN_PLACE;
        if !self.edit.stale {
            c.tokens = doc::tokens(&self.rel, &c.text).into();
        }
    }

    fn undo(&mut self, forward: bool) -> bool {
        let from = if forward { &mut self.edit.redo } else { &mut self.edit.undo };
        let Some(c) = from.pop() else { return false };
        let (out, back) = if forward { (c.old.len(), c.new.clone()) } else { (c.new.len(), c.old.clone()) };
        self.apply(c.at..c.at + out, &back);
        if forward {
            let end = c.at + c.new.len();
            self.edit.put(end, end);
            self.edit.undo.push(c);
        } else {
            self.edit.put(c.before.0, c.before.1);
            self.edit.redo.push(c);
        }
        self.settle();
        true
    }

    /// Takes what was read from disk. False if what was typed stays instead.
    pub fn take(&mut self, l: Loaded) -> bool {
        let text = self.content.as_ref().map(|c| c.text.clone());
        if self.edit.dirty() && (!l.editable() || text.as_deref() != Some(&*l.text)) {
            if self.edit.disk.as_deref() != Some(&*l.text) || l.note.is_some() {
                self.edit.conflict = true;
            }
            if let Some(c) = &mut self.content {
                (c.base, c.hunks) = (l.base, None);
                self.edit.old = None;
            }
            self.diff = None;
            self.edit.due = Some(0.0);
            return false;
        }
        let was = self.content.as_ref().map(|c| (c.place(self.edit.anchor), c.place(self.edit.head)));
        if text.as_deref() != Some(&*l.text) {
            let places = was.map(|(a, h)| (l.at(a.0, a.1), l.at(h.0, h.1)));
            // A file not shown before keeps the caret it was given.
            let (anchor, head) = places.unwrap_or_else(|| (l.at(0, self.edit.anchor), l.at(0, self.edit.head)));
            self.diagnostics.clear();
            self.edit = Edit { anchor, head, version: self.edit.version + 1, ..Edit::default() };
        } else {
            (self.edit.disk, self.edit.old, self.edit.conflict) = (None, None, false);
            self.edit.warned = None;
        }
        self.set(l);
        true
    }

    /// `at`, a character or word on, or back.
    fn step(&self, at: usize, forward: bool, word: bool) -> usize {
        let Some(c) = &self.content else { return at };
        let (i, byte) = c.place(at);
        let line = c.line(i);
        if forward && byte >= line.len() {
            return c.lines.get(i + 1).map_or(at, |l| l.start);
        }
        if !forward && byte == 0 {
            return if i == 0 { 0 } else { c.lines.at(i - 1).end };
        }
        let start = c.lines.at(i).start;
        let part = |ch: char| ch.is_alphanumeric() || ch == '_';
        start + match (forward, word) {
            (true, false) => byte + line[byte..].graphemes(true).next().map_or(0, str::len),
            (false, false) => byte - line[..byte].graphemes(true).next_back().map_or(0, str::len),
            (true, true) => {
                let rest = line[byte..].trim_start_matches(|ch| !part(ch));
                line.len() - rest.trim_start_matches(part).len()
            }
            (false, true) => line[..byte].trim_end_matches(|ch| !part(ch)).trim_end_matches(part).len(),
        }
    }

    fn vertical(&mut self, by: isize, limit: usize) -> usize {
        let Some(c) = &self.content else { return 0 };
        let (i, byte) = c.place(self.edit.head);
        let diff = self.editable_diff();
        let logical = if diff { self.diff_rows.iter().position(|r| r.new == Some(i)).unwrap_or(i) } else { i };
        let wraps = self.wraps(limit);
        let visual = wraps.visual(logical, byte);
        let start = wraps.segment(visual).2.start;
        let goal = self.edit.goal.unwrap_or_else(|| doc::columns(&c.line(i)[start..byte]));
        self.edit.goal = Some(goal);
        let count = wraps.count(if diff { self.diff_rows.len() } else { c.lines.len() });
        let mut dest = visual as isize + by;
        let (to, part) = loop {
            if dest < 0 { return 0; }
            if dest as usize >= count { return c.text.len(); }
            let (row, _, part) = wraps.segment(dest as usize);
            let target = if diff { self.diff_rows[row].new } else { Some(row) };
            if let Some(line) = target.filter(|_| part.start != usize::MAX) { break (line, part); }
            dest += by.signum();
        };
        let raw = c.line(to);
        let line = &raw[part.start..part.end.min(raw.len())];
        let mut column = 0;
        let byte = line.char_indices().find_map(|(byte, ch)| {
            column = doc::advance_column(column, ch);
            (column > goal).then_some(byte)
        }).unwrap_or(line.len());
        c.at(to, part.start + byte)
    }

    fn unit(&self) -> String {
        match &self.content {
            Some(c) if c.lines.from(0).take(1000).any(|l| c.text[l.clone()].starts_with('\t')) => "\t".into(),
            Some(c) if c.indent > 0 => " ".repeat(c.indent),
            _ => "    ".into(),
        }
    }

    fn eol(&self) -> &'static str {
        let crlf = self.content.as_ref().is_some_and(|c| c.lines.get(0).is_some_and(|l| c.text[l.end..].starts_with("\r\n")));
        if crlf { "\r\n" } else { "\n" }
    }

    pub fn insert(&mut self, s: &str, typed: bool) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', self.eol());
        let r = self.edit.range();
        let end = r.start + s.len();
        self.change(r, &s, end, end, typed);
    }

    /// Types `s`. With `close`, an opening bracket brings its closing one, which typing then goes over.
    fn type_text(&mut self, s: &str, close: bool) {
        let ([b], true, Some(c)) = (s.as_bytes(), close, &self.content) else { return self.insert(s, true) };
        let r = self.edit.range();
        if r.is_empty() && matches!(b, b')' | b']' | b'}') {
            // Those the caret has left are like any others.
            let end = c.lines.at(c.place(r.start).0).end;
            self.edit.closers.retain(|p| (r.start..end).contains(p));
            if c.text.as_bytes().get(r.start) == Some(b) && self.edit.closers.contains(&r.start) {
                self.edit.closers.retain(|p| *p != r.start);
                return self.edit.put(r.start + 1, r.start + 1);
            }
        }
        let Some(closing) = closing(*b) else { return self.insert(s, true) };
        if !r.is_empty() {
            let (a, h) = (self.edit.anchor + 1, self.edit.head + 1);
            let text = format!("{s}{}{closing}", &c.text[r.clone()]);
            return self.change(r, &text, a, h, false);
        }
        // Not before what it would seem to take in.
        let room = c.text.as_bytes().get(r.start).is_none_or(|n| n.is_ascii_whitespace() || b";:.,=}])>".contains(n));
        if !room || !c.editable() {
            return self.insert(s, true);
        }
        let at = r.start + 1;
        self.change(r, &format!("{s}{closing}"), at, at, true);
        // What is typed inside is not the same step, or redoing would put it after.
        self.edit.broken = true;
        let end = self.content.as_ref().map_or(at, |c| c.lines.at(c.place(at).0).end);
        self.edit.closers.retain(|p| (at..end).contains(p));
        self.edit.closers.push(at);
    }

    /// The pair around the caret, while its closing bracket was added and nothing is between.
    fn empty_pair(&self) -> Option<Range<usize>> {
        let (b, at) = (self.content.as_ref()?.text.as_bytes(), self.edit.head);
        let open = *b.get(at.checked_sub(1)?)?;
        (self.edit.range().is_empty() && self.edit.closers.contains(&at) && closing(open).map(|c| c as u8) == b.get(at).copied()).then_some(at - 1..at + 1)
    }

    fn enter(&mut self) {
        let Some(c) = &self.content else { return };
        let (i, byte) = c.place(self.edit.range().start);
        let before = &c.line(i)[..byte];
        let mut s = format!("\n{}", &before[..before.len() - before.trim_start_matches([' ', '\t']).len()]);
        if before.trim_end().ends_with(['{', '(', '[']) {
            let closer = s.clone();
            s += &self.unit();
            if self.empty_pair().is_some() {
                let at = self.edit.head + s.len() + self.eol().len() - 1;
                self.insert(&(s + &closer), false);
                return self.edit.put(at, at);
            }
        }
        self.insert(&s, false);
    }

    /// Moves every selected line in or out by a level.
    fn shift(&mut self, out: bool) {
        let Some(c) = &self.content else { return };
        let r = self.edit.range();
        let unit = self.unit();
        let (first, mut last) = (c.place(r.start).0, c.place(r.end).0);
        if last > first && c.lines.at(last).start == r.end {
            last -= 1;
        }
        let whole = c.lines.at(first).start..c.lines.at(last).end;
        let (mut text, mut from) = (String::new(), whole.start);
        let map = |at: usize, moves: &[(usize, isize)]| (at as isize + moves.iter().filter(|m| m.0 < at).map(|m| if m.1 < 0 { m.1.max(m.0 as isize - at as isize) } else { m.1 }).sum::<isize>()) as usize;
        let mut moves = Vec::new();
        for i in first..=last {
            let l = c.lines.at(i);
            text.push_str(&c.text[from..l.start]);
            let line = &c.text[l.clone()];
            from = l.start;
            if !out {
                if !line.is_empty() {
                    text.push_str(&unit);
                    moves.push((l.start, unit.len() as isize));
                }
            } else {
                let n = if line.starts_with('\t') { 1 } else { line.bytes().take(if unit == "\t" { 4 } else { unit.len() }).take_while(|b| *b == b' ').count() };
                from += n;
                moves.push((l.start, -(n as isize)));
            }
        }
        text.push_str(&c.text[from..whole.end]);
        let (a, h) = (map(self.edit.anchor, &moves), map(self.edit.head, &moves));
        if text != c.text[whole.clone()] {
            self.change(whole, &text, a, h, false);
        }
    }

    pub fn selected(&self) -> Option<&str> {
        let r = self.edit.range();
        self.content.as_ref()?.text.get(r).filter(|s| !s.is_empty())
    }

    /// The selection, or with none the caret's whole line.
    fn to_copy(&self) -> Option<(Range<usize>, String)> {
        if let Some(s) = self.selected() {
            return Some((self.edit.range(), s.to_owned()));
        }
        let c = self.content.as_ref()?;
        let (i, _) = c.place(self.edit.head);
        let r = c.lines.at(i).start..c.lines.get(i + 1).map_or(c.text.len(), |l| l.start);
        Some((r.clone(), c.text[r].to_owned()))
    }

    /// The word or line around a place.
    fn around(&self, at: usize, clicks: u32) -> Range<usize> {
        let Some(c) = &self.content else { return at..at };
        let (i, byte) = c.place(at);
        let l = c.lines.at(i).clone();
        if clicks >= 3 {
            return l.start..c.lines.get(i + 1).map_or(l.end, |n| n.start);
        }
        let line = c.line(i);
        let part = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
        let a = line[..byte].trim_end_matches(part).len();
        let b = line.len() - line[byte..].trim_start_matches(part).len();
        if a < b { l.start + a..l.start + b } else { at..self.step(at, true, false).min(l.end) }
    }

    /// Takes a key; None when it isn't one for text, else whether the caret should come in sight.
    fn key(&mut self, ev: &KeyEvent, page: usize, close: bool, limit: usize) -> Option<()> {
        let m = ev.mods;
        let r = self.edit.range();
        let head = self.edit.head;
        let c = self.content.as_ref()?;
        let (i, byte) = c.place(head);
        let l = c.lines.get(i)?.clone();
        let mut goal = false;
        let to = match &ev.key {
            Key::Left | Key::Right if m.ctrl => return None,
            Key::Left if m.cmd => {
                let text = c.line(i);
                let indent = text.len() - text.trim_start().len();
                l.start + if byte == indent { 0 } else { indent }
            }
            Key::Right if m.cmd => l.end,
            Key::Left if !m.shift && !m.alt && !r.is_empty() => r.start,
            Key::Right if !m.shift && !m.alt && !r.is_empty() => r.end,
            Key::Left => self.step(head, false, m.alt),
            Key::Right => self.step(head, true, m.alt),
            Key::Up if m.cmd => 0,
            Key::Down if m.cmd => c.text.len(),
            Key::Up | Key::Down | Key::PageUp | Key::PageDown if !m.ctrl && !m.cmd => {
                goal = true;
                let by = if matches!(ev.key, Key::PageUp | Key::PageDown) { page as isize } else { 1 };
                self.vertical(if matches!(ev.key, Key::Up | Key::PageUp) { -by } else { by }, limit)
            }
            Key::Home => l.start,
            Key::End => l.end,
            Key::Escape if !r.is_empty() => {
                self.edit.put(head, head);
                return Some(());
            }
            Key::Backspace | Key::Delete if !m.ctrl => {
                let forward = ev.key == Key::Delete;
                let pair = self.empty_pair().filter(|_| !forward && !m.cmd && !m.alt);
                let r = if let Some(pair) = pair { pair } else if !r.is_empty() { r } else if m.cmd && !forward && head > l.start { l.start..head } else if m.cmd && forward { head..l.end } else {
                    let to = self.step(head, forward, m.alt);
                    to.min(head)..to.max(head)
                };
                let at = r.start;
                self.change(r, "", at, at, false);
                return Some(());
            }
            Key::Enter if !m.cmd && !m.ctrl => {
                self.enter();
                return Some(());
            }
            Key::Tab if !m.ctrl && !m.cmd => {
                if m.shift || c.place(r.start).0 != c.place(r.end).0 {
                    self.shift(m.shift);
                } else {
                    let unit = self.unit();
                    let n = if unit == "\t" { 1 } else { unit.len() - doc::columns(&c.line(i)[..byte]) % unit.len() };
                    self.insert(&unit[..n.min(unit.len())], false);
                }
                return Some(());
            }
            Key::Text(t) if !m.cmd && !m.ctrl && !t.chars().any(char::is_control) => {
                self.type_text(t, close);
                return Some(());
            }
            _ => return None,
        };
        let kept = self.edit.goal;
        self.edit.put(if m.shift { self.edit.anchor } else { to }, to);
        self.edit.goal = kept.filter(|_| goal);
        Some(())
    }
}

fn closing(b: u8) -> Option<char> {
    match b {
        b'(' => Some(')'),
        b'[' => Some(']'),
        b'{' => Some('}'),
        _ => None,
    }
}

/// How far into a line byte `byte` is, as drawn.
pub fn x_of(line: &str, byte: usize, adv: f32, font: TextStyle) -> f32 {
    let before = &line[..line.floor_char_boundary(byte.min(line.len()))];
    // What is drawn ends there, and measuring more would take long.
    let before = before.char_indices().nth(doc::MAX_COLUMNS).map_or(before, |(b, _)| &before[..b]);
    if before.is_ascii() { doc::columns(before) as f32 * adv } else { rune::text::advance(before, font) }
}

/// The byte nearest to `x`.
fn nearest(line: &str, x: f32, adv: f32, font: TextStyle) -> usize {
    let visible_end = line.char_indices().nth(doc::MAX_COLUMNS).map_or(line.len(), |(b, _)| b);
    let mut ends: Vec<usize> = line.grapheme_indices(true).map(|g| g.0).take_while(|&b| b <= visible_end).collect();
    if visible_end == line.len() { ends.push(visible_end); }
    let i = ends.partition_point(|&b| x_of(line, b, adv, font) < x);
    let Some(&after) = ends.get(i) else { return ends.last().copied().unwrap_or(0) };
    let Some(&before) = i.checked_sub(1).and_then(|i| ends.get(i)) else { return after };
    if x - x_of(line, before, adv, font) < x_of(line, after, adv, font) - x { before } else { after }
}

pub fn key_of(d: &Doc) -> String {
    format!("code:{}", d.rel)
}

impl App {
    /// The open file, if it shows as code rather than as a diff or as it reads.
    pub fn shown_code(&self) -> Option<&Doc> {
        self.doc().filter(|d| !(d.show_diff && d.has_diff() && !d.editable_diff())
            && !(!d.show_diff && d.rendered && d.markdown() && self.find.is_none()) && d.content.as_ref().is_some_and(|c| c.note.is_none()))
    }

    pub fn in_code(&self, tx: &Tx) -> bool {
        self.shown_code().is_some_and(|d| tx.focused() == Some(&*key_of(d)))
    }

    /// Does `f` to the file on screen, then whatever a change or a moved caret asks for.
    fn edit(&mut self, tx: &mut Tx, f: impl FnOnce(&mut Doc)) {
        if self.shown_code().is_none() {
            return;
        }
        tx.instant();
        (self.hover, self.link) = (None, None);
        let due = tx.clock() + PAUSE;
        let Some(d) = self.ws_mut().and_then(Workspace::current_mut) else { return };
        let mode = d.diff.as_ref().map(|diff| diff.mode());
        let (was, kept, conflict) = (d.edit.version, d.preview, d.edit.conflict);
        f(d);
        // The disk has something else, and nothing typed is in its way now.
        let reload = (conflict && !d.edit.dirty()).then(|| d.rel.clone());
        let changed = d.edit.version != was;
        if changed {
            d.edit.due = Some(due);
            d.recolour();
            if let Some(mode) = mode { d.prepare_diff(mode); }
            tx.wake_after(Duration::from_secs_f64(PAUSE + 0.005));
        }
        if changed && kept {
            self.keep_open();
        }
        if let Some(rel) = reload {
            self.load(rel);
        }
        self.follow_caret(tx);
    }

    fn metrics(&self) -> Option<(TextStyle, f32, f32)> {
        let c = self.doc()?.content.as_ref()?;
        let font = crate::view::code_font(self);
        let adv = rune::text::advance("MMMMMMMMMM", font) / 10.0;
        Some((font, adv, crate::view::gutter(self, c, adv)))
    }

    /// Scrolls just far enough to show the caret.
    fn follow_caret(&mut self, tx: &mut Tx) {
        let (Some(d), Some((font, adv, gutter))) = (self.doc(), self.metrics()) else { return };
        let Some(c) = &d.content else { return };
        let (i, byte) = c.place(d.edit.head);
        let lh = font.line_height;
        let ([x, y], h, w) = (d.scroll.get(), d.height.get(), d.width.get());
        let row = if d.editable_diff() { d.diff_rows.iter().position(|r| r.new == Some(i)).unwrap_or(i) } else { i };
        let wraps = d.wraps(self.cfg.wrap_column);
        let row = wraps.visual(row, byte);
        let offset = wraps.segment(row).2.start;
        let left = if self.split && d.editable_diff() { crate::view::diff_half(d) } else { 0.0 };
        let (cx, cy) = (left + x_of(&c.line(i)[offset..], byte - offset, adv, font), row as f32 * lh);
        let ny = if cy < y { cy } else if cy + lh > y + h { cy + lh - h } else { y };
        let room = (w - gutter - 4.0 * adv).max(adv);
        let nx = if w < 1.0 { x } else if cx < x { (cx - 4.0 * adv).max(0.0) } else if cx > x + room { cx - room } else { x };
        if (nx, ny) != (x, y) {
            tx.scroll_to_instant(key_of(d), nx, ny.max(0.0));
        }
    }

    pub fn code_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.recording() || self.hover.is_some() && ev.key == Key::Escape && self.doc().is_some_and(|d| d.selected().is_none()) {
            return false;
        }
        // What the input method is composing is its own until it commits. Passed on, Tab would
        // take the keyboard out of the file.
        if self.doc().is_some_and(|d| !d.edit.preedit.is_empty()) {
            return ev.key == Key::Tab;
        }
        // Shortcuts come first, so that rebinding one to a key here works.
        if !matches!(ev.key, Key::Text(_)) && self.keys.find(ev, tx, &[crate::settings::keymap::When::Editor, crate::settings::keymap::When::Anywhere]).is_some() {
            return false;
        }
        let page = self.doc().map_or(20, |d| ((d.height.get() / self.line_height()) as usize).saturating_sub(2).max(1));
        let (mut took, close) = (false, self.cfg.auto_close_brackets);
        let limit = self.cfg.wrap_column;
        self.edit(tx, |d| took = d.key(ev, page, close, limit).is_some());
        took
    }

    /// A press or drag in the code, at a place in its pane.
    pub fn code_drag(&mut self, g: &mut Drag, tx: &mut Tx) {
        let Some((font, adv, gutter)) = self.metrics() else { return };
        let Some((d, c)) = self.shown_code().and_then(|d| Some((d, d.content.as_ref()?))) else { return };
        let [sx, sy] = d.scroll.get();
        let row = ((g.y + sy) / font.line_height).max(0.0) as usize;
        let wraps = d.wraps(self.cfg.wrap_column);
        let count = wraps.count(if d.editable_diff() { d.diff_rows.len() } else { c.lines.len() });
        let beyond = row >= count;
        let (row, _, part) = wraps.segment(row.min(count.saturating_sub(1)));
        let mut local = g.x + sx;
        let mut i = row.min(c.lines.len().saturating_sub(1));
        if d.editable_diff() {
            if self.split {
                local -= crate::view::diff_half(d);
                if local < 0.0 {
                    if g.phase == Phase::Down { tx.blur(); }
                    return;
                }
            }
            let Some(n) = d.diff_rows.get(row).or_else(|| d.diff_rows.last()).and_then(|r| r.new) else {
                if g.phase == Phase::Down { tx.blur(); }
                return;
            };
            i = n;
        }
        let x = local - gutter;
        let raw = c.line(i);
        if part.start == usize::MAX { return; }
        let line = &raw[part.start..part.end.min(raw.len())];
        let mut at = c.at(i, part.start + nearest(line, x, adv, font));
        if g.phase == Phase::Move && beyond {
            at = c.text.len();
        }
        let key = key_of(d);
        tx.instant();
        if tx.mods().cmd {
            // ⌘-click is for whichever plugin takes it.
            if g.phase == Phase::Up && g.dx.hypot(g.dy) < 4.0 && g.x >= gutter
                && let Some(b) = doc::byte_at(line, x / adv)
            {
                self.ask(Ask::Definition, i, part.start + b);
            }
            return;
        }
        let (shift, clicks) = (tx.mods().shift, g.clicks);
        match g.phase {
            Phase::Down => {
                tx.focus(key, false);
                self.take_caret = false;
                self.edit(tx, |d| {
                    d.edit.preedit.clear();
                    let r = if clicks > 1 { d.around(at, clicks) } else { at..at };
                    let anchor = if shift && clicks < 2 { d.edit.anchor } else { r.start };
                    d.edit.put(anchor, r.end);
                    d.edit.origin = if shift { anchor..anchor } else { r };
                });
            }
            Phase::Move if g.dx.hypot(g.dy) > 3.0 => self.edit(tx, |d| {
                let r = if clicks > 1 { d.around(at, clicks) } else { at..at };
                let o = d.edit.origin.clone();
                if r.start < o.start { d.edit.put(o.end, r.start) } else { d.edit.put(o.start, r.end.max(o.end)) }
            }),
            _ => {}
        }
    }

    pub fn code_ime(&mut self, i: &Ime, tx: &mut Tx) -> bool {
        match i {
            Ime::Preedit(t, ..) => {
                let Some(d) = self.ws_mut().and_then(Workspace::current_mut) else { return false };
                let changed = d.edit.preedit != *t;
                d.edit.preedit.clone_from(t);
                changed
            }
            Ime::Commit(t) if !t.is_empty() => {
                let close = self.cfg.auto_close_brackets;
                self.edit(tx, |d| {
                    d.edit.preedit.clear();
                    d.type_text(t, close);
                });
                true
            }
            Ime::Disabled => {
                if let Some(d) = self.ws_mut().and_then(Workspace::current_mut) {
                    d.edit.preedit.clear();
                }
                false
            }
            _ => false,
        }
    }

    pub fn paste_code(&mut self, s: &str, tx: &mut Tx) {
        self.edit(tx, |d| d.insert(s, false));
    }

    /// Runs an editing shortcut.
    pub fn perform_edit(&mut self, action: Action, tx: &mut Tx) -> bool {
        match action {
            Action::EditCopy | Action::EditCut => {
                let Some((r, s)) = self.shown_code().and_then(Doc::to_copy) else { return false };
                tx.copy(s);
                if action == Action::EditCut {
                    self.edit(tx, |d| d.change(r.clone(), "", r.start, r.start, false));
                }
            }
            Action::EditPaste => {
                let Some(path) = self.shown_code().map(|d| d.path.clone()) else { return false };
                tx.read_clipboard(move |a: &mut App, c, tx| {
                    // Another file may have come up since.
                    if a.shown_code().is_some_and(|d| d.path == path) {
                        a.paste_code(c.text(), tx);
                    }
                });
            }
            Action::EditSelectAll => self.edit(tx, |d| {
                let n = d.content.as_ref().map_or(0, |c| c.text.len());
                d.edit.put(0, n);
            }),
            Action::Undo => self.edit(tx, |d| { d.undo(false); }),
            Action::Redo => self.edit(tx, |d| { d.undo(true); }),
            _ => return false,
        }
        true
    }

    pub fn save_doc(&mut self) {
        let Some(d) = self.ws_mut().and_then(Workspace::current_mut) else { return };
        if !d.edit.dirty() || d.edit.saving {
            return;
        }
        let Some(text) = d.content.as_ref().filter(|c| c.editable()).map(|c| c.text.clone()) else { return };
        let Some(was) = d.edit.disk.clone() else { return };
        let confirmed = d.edit.warned.take();
        d.edit.saving = true;
        d.edit.broken = true;
        let path = d.path.clone();
        self.task(move || {
            let result = save::write(&path, &text, &was, confirmed);
            Msg::Saved { path, text, result }
        });
    }

    pub fn saved_doc(&mut self, path: &Path, text: Arc<String>, result: SaveResult) {
        // A read begun before the write has the old text.
        if result.is_ok() {
            self.forget_load(path);
        }
        let Some(d) = self.spaces.iter_mut().flat_map(|w| &mut w.docs).find(|d| d.path == path) else { return };
        d.edit.saving = false;
        match result {
            Ok(recovered) => {
                let same = d.content.as_ref().is_some_and(|c| c.text == text);
                (d.edit.conflict, d.edit.warned) = (false, None);
                d.edit.disk = (!same).then_some(text);
                if let Some(path) = recovered {
                    self.say(format!("Saved. A simultaneous external change was kept at {}", path.display()));
                }
            }
            Err(SaveError::Conflict(disk)) => {
                d.edit.conflict = true;
                d.edit.warned = Some(disk);
                self.say(if disk == Disk::Missing {
                    "This file was deleted. Save again to recreate it"
                } else {
                    "This file changed on disk. Save again to replace it with this text"
                });
            }
            Err(SaveError::Io(e)) => {
                d.settle();
                self.say(format!("Not saved: {e}"));
            }
        }
    }

    /// Colours what was edited, and tells the servers, once typing pauses.
    pub fn poll_edit(&mut self, clock: f64, tx: &mut Tx) {
        let Some(d) = self.ws_mut().and_then(Workspace::current_mut) else { return };
        let paused = d.edit.due.is_some_and(|due| clock >= due);
        match d.edit.due.filter(|_| !paused) {
            Some(due) => tx.wake_after(Duration::from_secs_f64(due - clock + 0.005)),
            None => d.edit.due = None,
        }
        // A pause colours even what was coloured as it was typed: that skips the widest line.
        d.edit.stale |= paused;
        if let Some(c) = d.content.as_ref().filter(|c| d.edit.stale && !d.edit.colouring && (paused || c.text.len() <= COLOUR_AT_ONCE)) {
            (d.edit.stale, d.edit.colouring) = (false, true);
            let (path, rel, text, version) = (d.path.clone(), d.rel.clone(), c.text.clone(), d.edit.version);
            // The marks are right already, unless there was too much to match.
            let old = match &c.base {
                _ if c.hunks.is_some() => None,
                Some(b) => b.old(),
                None => d.edit.old.as_ref().map(|o| o.text.clone()).or_else(|| d.edit.disk.clone()),
            };
            self.task(move || {
                let (tokens, hunks, widest) = doc::colour(&rel, &text, old.as_deref().map(String::as_str));
                Msg::Coloured { path, version, tokens, hunks, widest }
            });
        }
        if paused {
            self.sync_lsp();
        }
    }

    pub fn coloured(&mut self, path: &Path, version: u64, tokens: Vec<(Range<u32>, Syntax)>, hunks: Option<Vec<Hunk>>, widest: usize) -> bool {
        let Some(d) = self.spaces.iter_mut().flat_map(|w| &mut w.docs).find(|d| d.path == path) else { return false };
        d.edit.colouring = false;
        if d.edit.version != version {
            // Typed in meanwhile; a file too long to colour at each key waits for the pause.
            d.edit.stale = true;
            if d.content.as_ref().is_some_and(|c| c.text.len() > COLOUR_AT_ONCE) && d.edit.due.is_none() {
                d.edit.due = Some(0.0);
            }
            return false;
        }
        let Some(c) = &mut d.content else { return false };
        (c.tokens, c.widest) = (tokens.into(), widest);
        if let Some(h) = hunks {
            c.marks = marks::marks(&h, c.lines.len());
            c.hunks = Some(h);
        }
        true
    }

    pub fn unsaved(&self) -> Vec<PathBuf> {
        self.spaces.iter().flat_map(|w| &w.docs).filter(|d| d.edit.dirty()).map(|d| d.path.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::Mods;

    fn doc(text: &str) -> Doc {
        let mut d = Doc::new(Path::new("/x"), "a.rs", false);
        let mut l = doc::plain("");
        (l.note, l.text, l.lines, l.indent) = (None, Arc::new(text.to_owned()), doc::split(text).into(), 4);
        d.take(l);
        d
    }

    fn text(d: &Doc) -> String {
        let c = d.content.as_ref().unwrap();
        assert_eq!(c.lines.from(0).collect::<Vec<_>>(), doc::split(&c.text), "{:?}", c.text);
        c.text.to_string()
    }

    fn press(d: &mut Doc, key: Key, f: impl Fn(&mut Mods)) {
        let mut mods = Mods::default();
        f(&mut mods);
        d.key(&KeyEvent { key, mods }, 10, true, 0);
    }

    #[test]
    fn typing_joins_and_undoes_to_clean() {
        let mut d = doc("a\nb\n");
        for c in ["x", "é", "y"] {
            press(&mut d, Key::Text(c.into()), |_| ());
        }
        assert_eq!(text(&d), "xéya\nb\n");
        assert!(d.edit.dirty());
        press(&mut d, Key::Backspace, |_| ());
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(text(&d), "xa\nb\n");
        while d.undo(false) {}
        assert!(text(&d) == "a\nb\n" && !d.edit.dirty());
        d.undo(true);
        assert_eq!(text(&d), "xéya\nb\n");
        assert!(d.edit.dirty());
    }

    #[test]
    fn moving_selecting_and_indenting() {
        let mut d = doc("fn a() {\n    foo_bar baz\n}\n");
        press(&mut d, Key::Right, |m| m.cmd = true);
        press(&mut d, Key::Enter, |_| ());
        press(&mut d, Key::Text("q".into()), |_| ());
        assert_eq!(text(&d), "fn a() {\n    q\n    foo_bar baz\n}\n");
        press(&mut d, Key::Down, |_| ());
        press(&mut d, Key::Right, |m| m.alt = true);
        press(&mut d, Key::Left, |m| (m.alt, m.shift) = (true, true));
        assert_eq!(d.selected(), Some("foo_bar"));
        press(&mut d, Key::Tab, |m| m.shift = true);
        assert!(text(&d).contains("\nfoo_bar baz\n") && d.selected() == Some("foo_bar"));
        press(&mut d, Key::Up, |m| m.cmd = true);
        press(&mut d, Key::Down, |m| (m.cmd, m.shift) = (true, true));
        press(&mut d, Key::Tab, |_| ());
        assert_eq!(text(&d), "    fn a() {\n        q\n    foo_bar baz\n    }\n");
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(text(&d), "");
        press(&mut d, Key::Text("z".into()), |_| ());
        assert_eq!(text(&d), "z");
    }

    fn typed(d: &mut Doc, s: &str) {
        for c in s.chars() {
            press(d, Key::Text(c.into()), |_| ());
        }
    }

    #[test]
    fn text_put_back_by_hand_is_clean() {
        let mut d = doc("ab\n");
        typed(&mut d, "x");
        assert!(d.edit.dirty());
        press(&mut d, Key::Backspace, |_| ());
        assert!(!d.edit.dirty());
        // The same length isn't the same text.
        press(&mut d, Key::Delete, |_| ());
        typed(&mut d, "z");
        assert!(text(&d) == "zb\n" && d.edit.dirty());
        press(&mut d, Key::Backspace, |_| ());
        typed(&mut d, "a");
        assert!(text(&d) == "ab\n" && !d.edit.dirty());
        // Steps stay both ways, and leaving the disk's text counts again.
        assert!(d.undo(false) && d.edit.dirty());
        while d.undo(false) {}
        assert!(text(&d) == "ab\n" && !d.edit.dirty());
        while d.undo(true) {}
        assert!(text(&d) == "ab\n" && !d.edit.dirty());
        // Not while it is being written: the disk is about to have something else.
        typed(&mut d, "q");
        d.edit.saving = true;
        press(&mut d, Key::Backspace, |_| ());
        assert!(d.edit.dirty());
    }

    #[test]
    fn brackets_close() {
        let mut d = doc("");
        typed(&mut d, "f(a[0");
        assert!(text(&d) == "f(a[0])" && d.edit.head == 5);
        typed(&mut d, "])");
        assert!(text(&d) == "f(a[0])" && d.edit.head == 7);
        // Only an added one is gone over, and only once.
        typed(&mut d, ")");
        assert_eq!(text(&d), "f(a[0]))");
        press(&mut d, Key::Left, |_| ());
        typed(&mut d, ")");
        assert_eq!(text(&d), "f(a[0])))");
        while d.undo(false) {}
        assert_eq!(text(&d), "");
        while d.undo(true) {}
        assert_eq!(text(&d), "f(a[0])))");
        // Backspace takes an empty pair, if it was added.
        let mut d = doc("()");
        typed(&mut d, "{");
        assert_eq!(text(&d), "{()", "not before something");
        let mut d = doc("");
        typed(&mut d, "([");
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(text(&d), "()");
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(text(&d), "");
        let mut d = doc("()");
        press(&mut d, Key::Right, |_| ());
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(text(&d), ")");
        // Enter opens one up, with the file's own line ends.
        let mut d = doc("  x\r\n");
        press(&mut d, Key::Right, |m| m.cmd = true);
        typed(&mut d, "{");
        press(&mut d, Key::Enter, |_| ());
        typed(&mut d, "y");
        assert_eq!(text(&d), "  x{\r\n      y\r\n  }\r\n");
        // What is selected goes inside, and stays selected.
        let mut d = doc("añb c");
        press(&mut d, Key::Right, |m| (m.alt, m.shift) = (true, true));
        typed(&mut d, "(");
        assert!(text(&d) == "(añb) c" && d.selected() == Some("añb"));
        // Pasting and a setting that is off add nothing.
        let mut d = doc("");
        d.insert("(", false);
        d.type_text("[", false);
        assert_eq!(text(&d), "([");
    }

    #[test]
    fn line_ends_are_kept() {
        let mut d = doc("a\r\nb\r\n");
        press(&mut d, Key::Right, |m| m.cmd = true);
        d.insert("1\n2", false);
        assert_eq!(text(&d), "a1\r\n2\r\nb\r\n");
        press(&mut d, Key::Right, |_| ());
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(text(&d), "a1\r\n2b\r\n");
    }

    #[test]
    fn vertical_motion_keeps_visual_columns_on_long_lines() {
        let prefix = "x".repeat(100_000);
        let mut d = doc(&format!("{prefix}abc\n{prefix}é\tz"));
        d.edit.head = prefix.len() + 3;
        let second = prefix.len() + 4;
        // The goal is inside the tab, following a two-column character.
        assert_eq!(d.vertical(1, 0), second + prefix.len() + "é".len());
    }

    #[test]
    fn clicking_past_truncated_text_stops_at_the_visible_end() {
        let line = "x".repeat(doc::MAX_COLUMNS + 500);
        let font = TextStyle::new(13.0, 400.0);
        assert_eq!(nearest(&line, f32::MAX, 8.0, font), doc::MAX_COLUMNS);
    }

    #[test]
    fn wrapping_preserves_graphemes_and_maps_continuations_to_file_bytes() {
        let mut d = doc("ae\u{301}界z\nnext");
        let wraps = d.wraps(2);
        assert_eq!(wraps.count(2), 4);
        assert_eq!(wraps.segment(1).2.start, "ae\u{301}".len());
        d.edit.head = 1;
        let at = d.vertical(1, 2);
        assert!(at >= "ae\u{301}".len() && at < "ae\u{301}界z".len());
        assert_eq!(wraps.visual(0, at), 1);
        assert_eq!(d.wraps(0).count(2), 2);
    }

    #[test]
    fn colours_follow_an_edit() {
        let mut d = doc("let a = 1;");
        let c = d.content.as_mut().unwrap();
        c.tokens = vec![(0..3, Syntax::Keyword), (4..5, Syntax::Variable), (8..9, Syntax::Number)].into();
        c.replace(4..5, "long");
        assert_eq!(c.tokens.from(0).map(|t| t.0.clone()).collect::<Vec<_>>(), [0..3, 11..12]);
        c.replace(1..1, "xx");
        assert_eq!(c.tokens.from(0).map(|t| t.0.clone()).collect::<Vec<_>>(), [0..5, 13..14]);
    }

    #[test]
    fn colours_are_right_as_soon_as_typed() {
        let mut d = doc("let a = 1;\nlet b = 2;\n");
        let fresh = |d: &Doc| doc::tokens("a.rs", &d.content.as_ref().unwrap().text);
        let has = |d: &Doc| d.content.as_ref().unwrap().tokens.from(0).collect::<Vec<_>>();
        for s in ["/", "*", " x ", "*", "/", "\"", "\n"] {
            d.insert(s, true);
            d.recolour();
            assert!(has(&d) == fresh(&d) && !d.edit.stale, "after {s:?}");
        }
        d.insert(&"// long\n".repeat(10_000), false);
        d.recolour();
        assert!(d.edit.stale, "a long file is left to another thread");
    }

    #[test]
    fn random_edits_keep_lines_right_and_undo() {
        let mut d = doc("one\r\ntwo\n\nthrée\n\tfour");
        let start = text(&d);
        let mut seed = 7u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n.max(1)
        };
        for _ in 0..2000 {
            let n = text(&d).len();
            let c = d.content.as_ref().unwrap();
            let (a, b) = (c.place(next(n + 1)), c.place(next(n + 1)));
            let (a, b) = (c.at(a.0, a.1), c.at(b.0, b.1));
            d.edit.put(a, b);
            d.insert(["", "x", "\n", "é\nq\n", "\t"][next(5)], false);
        }
        text(&d);
        while d.undo(false) {}
        assert_eq!(text(&d), start);
        assert!(!d.edit.dirty());
    }

    #[test]
    fn editing_invalidates_diagnostic_byte_ranges() {
        let mut d = doc("abc\ndef\nxyz");
        d.diagnostics = (0..3).map(|line| crate::lsp::Diagnostic {
            line, start: 1, end: 2, error: true, message: String::new(), server: "test",
        }).collect();
        d.edit.put(0, 1);
        d.insert("é", false);
        assert_eq!(d.diagnostics.iter().map(|x| x.line).collect::<Vec<_>>(), [1, 2]);
        d.edit.put(2, 6);
        d.insert("", false);
        assert_eq!(d.diagnostics.iter().map(|x| x.line).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn an_empty_edited_buffer_survives_external_deletion() {
        let mut d = doc("a");
        d.edit.put(0, 1);
        d.insert("", false);
        assert!(!d.take(doc::plain("File not found")));
        assert!(d.edit.dirty() && d.edit.conflict && d.content.as_ref().unwrap().editable());
    }

    #[test]
    fn the_disk_is_never_lost_unasked() {
        let dir = std::env::temp_dir().join(format!("ina-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (f, link) = (dir.join("f"), dir.join("link"));
        std::fs::write(&f, "a").unwrap();
        std::fs::remove_file(&link).ok();
        std::os::unix::fs::symlink(&f, &link).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(save::write(&link, "b", "a", None).unwrap(), None);
        assert!(link.is_symlink() && std::fs::read_to_string(&f).unwrap() == "b");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(matches!(save::write(&f, "c", "a", None), Err(SaveError::Conflict(_))));
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "b");
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(matches!(save::write(&f, "c", "b", None), Err(SaveError::Io(e)) if e.to_string().contains("read-only")));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "nothing is left behind");
        std::fs::remove_dir_all(dir).unwrap();
        // What an agent wrote meanwhile doesn't replace what was typed.
        let mut d = doc("a\n");
        d.insert("mine ", true);
        let other = doc("theirs\n").content.unwrap();
        assert!(!d.take(other) && d.edit.conflict && text(&d) == "mine a\n");
    }
}
