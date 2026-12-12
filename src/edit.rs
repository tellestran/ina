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

/// Edits with more carets than this are kept as one stretch: each piece would move the rest of the text.
const PIECES: usize = 32;
/// The most carets: each is drawn and edited at.
pub const MAX_CARETS: usize = 10_000;

/// A stretch of the text replaced; `at` is where it starts in the text before.
struct Piece {
    at: usize,
    old: String,
    new: String,
}

/// One undo step: its pieces in order and apart.
struct Change {
    pieces: Vec<Piece>,
    /// The anchor and head before it, and the other carets.
    before: (usize, usize, Vec<Caret>),
}

impl Change {
    fn size(&self) -> usize {
        self.pieces.iter().map(|p| p.old.len() + p.new.len()).sum()
    }
}

/// A caret other than the main one, with what it selects.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Caret {
    pub anchor: usize,
    pub head: usize,
    goal: Option<usize>,
}

impl Caret {
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn at(at: usize) -> Caret {
        Caret { anchor: at, head: at, goal: None }
    }
}

/// Places are bytes in the file's text.
#[derive(Default)]
pub struct Edit {
    pub anchor: usize,
    pub head: usize,
    /// The column that going up and down keeps to.
    goal: Option<usize>,
    /// The other carets, in order and apart from each other and this one. Empty with one caret.
    pub more: Vec<Caret>,
    /// While each caret is being edited at: what each asked to change, and whether it was typed.
    batch: Option<Vec<(Range<usize>, String, bool)>>,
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
    /// When to save it by itself, with auto save on.
    pub autosave: Option<f64>,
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

    /// One caret, here: the others go.
    pub fn put(&mut self, anchor: usize, head: usize) {
        (self.anchor, self.head, self.goal, self.broken) = (anchor, head, None, true);
        self.more.clear();
    }

    /// The carets on part of `start..=end`, the main one marked.
    pub fn within(&self, start: usize, end: usize) -> impl Iterator<Item = (Caret, bool)> + '_ {
        let from = self.more.partition_point(|c| c.range().end < start);
        let more = self.more[from..].iter().take_while(move |c| c.range().start <= end).map(|c| (*c, false));
        std::iter::once((self.main(), true)).filter(move |(c, _)| c.range().start <= end && c.range().end >= start).chain(more)
    }

    /// Another caret, which becomes the main one.
    fn add(&mut self, anchor: usize, head: usize) {
        let (mut all, _) = self.carets();
        if all.len() >= MAX_CARETS {
            return;
        }
        all.push(Caret { anchor, head, goal: None });
        let main = all.len() - 1;
        self.set_carets(all, main);
        self.broken = true;
    }

    fn main(&self) -> Caret {
        Caret { anchor: self.anchor, head: self.head, goal: self.goal }
    }

    /// Every caret in order, and which is the main one.
    pub fn carets(&self) -> (Vec<Caret>, usize) {
        let main = self.main();
        let at = self.more.partition_point(|c| c.range().start < main.range().start);
        let mut all = Vec::with_capacity(self.more.len() + 1);
        all.extend_from_slice(&self.more[..at]);
        all.push(main);
        all.extend_from_slice(&self.more[at..]);
        (all, at)
    }

    /// Puts carets back, those that overlap or meet made one.
    fn set_carets(&mut self, all: Vec<Caret>, main: usize) {
        let mut tagged: Vec<(Caret, bool)> = all.into_iter().enumerate().map(|(i, c)| (c, i == main)).collect();
        tagged.sort_by_key(|(c, _)| (c.range().start, c.range().end));
        let mut out: Vec<(Caret, bool)> = Vec::with_capacity(tagged.len());
        for (c, m) in tagged {
            match out.last_mut() {
                Some((p, pm)) if c.range().start <= p.range().end && (c.range().start < p.range().end || c.range().is_empty() || p.range().is_empty()) => {
                    let r = p.range().start..p.range().end.max(c.range().end);
                    let back = if m { c.head < c.anchor } else { p.head < p.anchor };
                    *p = if back { Caret { anchor: r.end, head: r.start, goal: None } } else { Caret { anchor: r.start, head: r.end, goal: if m { c.goal } else { p.goal } } };
                    *pm |= m;
                }
                _ => out.push((c, m)),
            }
        }
        out.truncate(MAX_CARETS);
        let at = out.iter().position(|c| c.1).unwrap_or(out.len() - 1);
        let main = out.remove(at).0;
        (self.anchor, self.head, self.goal) = (main.anchor, main.head, main.goal);
        self.more = out.into_iter().map(|c| c.0).collect();
    }
}

/// How far `pieces`, in order and apart, move what is after each: a search, not a walk, for many carets.
struct Shifts<'a> {
    pieces: &'a [(Range<usize>, String)],
    /// How far all those before each move the text.
    before: Vec<isize>,
}

impl<'a> Shifts<'a> {
    fn new(pieces: &'a [(Range<usize>, String)]) -> Shifts<'a> {
        let mut by = 0;
        let before = pieces.iter().map(|(r, new)| {
            let was = by;
            by += new.len() as isize - r.len() as isize;
            was
        }).collect();
        Shifts { pieces, before }
    }

    /// Where `at` goes: into a replaced range, to its start.
    fn at(&self, at: usize) -> usize {
        // Those that end by `at` are wholly before it.
        let n = self.pieces.partition_point(|p| p.0.end <= at);
        let by = match n.checked_sub(1) {
            Some(i) => self.before[i] + self.pieces[i].1.len() as isize - self.pieces[i].0.len() as isize,
            None => 0,
        };
        match self.pieces.get(n) {
            Some((r, _)) if r.start < at => (r.start as isize + by) as usize,
            _ => (at as isize + by) as usize,
        }
    }
}


/// Pieces in order, without any that overlap one before.
fn apart(mut pieces: Vec<(Range<usize>, String)>) -> Vec<(Range<usize>, String)> {
    pieces.retain(|p| !(p.0.is_empty() && p.1.is_empty()));
    pieces.sort_by_key(|p| p.0.start);
    pieces.dedup_by(|b, a| b.0.start < a.0.end);
    pieces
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
        // Each caret's is taken in turn, and all made at once.
        if let Some(b) = &mut self.edit.batch {
            b.push((range, new.to_owned(), typed));
            return self.edit.put(anchor, head);
        }
        if self.commit(vec![(range, new.to_owned())], typed) {
            self.edit.put(anchor, head);
            self.edit.broken = !typed;
        }
    }

    /// Makes `pieces`, in order and apart, one step. The carets are the caller's to place.
    fn commit(&mut self, pieces: Vec<(Range<usize>, String)>, typed: bool) -> bool {
        let pieces = apart(pieces);
        let Some(c) = self.content.as_ref().filter(|c| c.editable() && !pieces.is_empty()) else { return false };
        // Many become one stretch: each would move all the text after it.
        let pieces = if pieces.len() > PIECES {
            let span = pieces[0].0.start..pieces[pieces.len() - 1].0.end;
            let mut new = String::with_capacity(span.len());
            let mut from = span.start;
            for (r, s) in &pieces {
                new.push_str(&c.text[from..r.start]);
                new.push_str(s);
                from = r.end;
            }
            vec![(span, new)]
        } else {
            pieces
        };
        let before = (self.edit.anchor, self.edit.head, self.edit.more.clone());
        let mut made: Vec<Piece> = pieces.into_iter().rev().map(|(r, new)| {
            let at = r.start;
            let old = self.apply(r, &new);
            Piece { at, old, new }
        }).collect();
        made.reverse();
        let e = &mut self.edit;
        e.redo.clear();
        // Typing at each caret again goes on from where each piece ends.
        let joins = typed && !e.broken && made.iter().all(|p| p.old.is_empty()) && e.undo.last().is_some_and(|c| {
            let mut by = 0;
            c.pieces.len() == made.len() && c.pieces.iter().zip(&made).all(|(p, n)| {
                by += p.new.len();
                p.old.is_empty() && p.at + by == n.at
            })
        });
        match e.undo.last_mut().filter(|_| joins) {
            Some(c) => c.pieces.iter_mut().zip(made).for_each(|(p, n)| p.new.push_str(&n.new)),
            None => e.undo.push(Change { pieces: made, before }),
        }
        let mut size: usize = e.undo.iter().map(Change::size).sum();
        while e.undo.len() > 1 && (e.undo.len() > MAX_UNDO || size > MAX_UNDO_BYTES) {
            size -= e.undo.remove(0).size();
        }
        e.broken = !typed;
        self.settle();
        true
    }

    /// Does `f` at each caret, as one change, and keeps where each ends up. True if any took it.
    fn each(&mut self, mut f: impl FnMut(&mut Doc) -> bool) -> bool {
        if self.edit.more.is_empty() {
            return f(self);
        }
        let (all, main) = self.edit.carets();
        // What closes a bracket is told by its place, which every caret would move.
        self.edit.closers.clear();
        self.edit.batch = Some(Vec::new());
        let broken = self.edit.broken;
        let mut took = false;
        let mut out = Vec::with_capacity(all.len());
        for c in &all {
            (self.edit.anchor, self.edit.head, self.edit.goal) = (c.anchor, c.head, c.goal);
            let n = self.edit.batch.as_ref().map_or(0, Vec::len);
            took |= f(self);
            let piece = self.edit.batch.as_ref().filter(|b| b.len() > n).map(|b| b.len() - 1);
            out.push((self.edit.main(), piece));
        }
        let batch = self.edit.batch.take().unwrap_or_default();
        if !took {
            self.edit.set_carets(all, main);
            return false;
        }
        let typed = batch.iter().all(|p| p.2);
        // In order, without any that overlap one before, and which each caret's became.
        let mut order: Vec<usize> = (0..batch.len()).filter(|&i| !(batch[i].0.is_empty() && batch[i].1.is_empty())).collect();
        order.sort_by_key(|&i| batch[i].0.start);
        let mut slot = vec![None; batch.len()];
        let mut pieces: Vec<(Range<usize>, String)> = Vec::with_capacity(order.len());
        let mut batch: Vec<Option<(Range<usize>, String, bool)>> = batch.into_iter().map(Some).collect();
        for i in order {
            let Some((r, new, _)) = batch[i].take() else { continue };
            if pieces.last().is_none_or(|p| r.start >= p.0.end) {
                slot[i] = Some(pieces.len());
                pieces.push((r, new));
            }
        }
        let shifts = Shifts::new(&pieces);
        // A caret that changed the text is where its change left it, moved by those before; the others are moved by all.
        let carets: Vec<Caret> = out.iter().zip(&all).map(|((c, piece), was)| match (piece.and_then(|i| slot[i]), piece) {
            (Some(k), _) => {
                let to = |at: usize| (at as isize + shifts.before[k]) as usize;
                Caret { anchor: to(c.anchor), head: to(c.head), goal: c.goal }
            }
            // Its change met another caret's, which was made instead.
            (None, Some(_)) => Caret { anchor: shifts.at(was.anchor), head: shifts.at(was.head), goal: None },
            (None, None) => Caret { anchor: shifts.at(c.anchor), head: shifts.at(c.head), goal: c.goal },
        }).collect();
        // Undo puts back the carets there were, and typing goes on in the same step.
        self.edit.set_carets(all, main);
        self.edit.broken = broken;
        let changed = self.commit(pieces, typed);
        self.edit.set_carets(carets, main);
        if !changed {
            self.edit.broken = true;
        }
        true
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
        // Where each piece is in the text after the change.
        let mut by = 0isize;
        let after: Vec<usize> = c.pieces.iter().map(|p| {
            let at = (p.at as isize + by) as usize;
            by += p.new.len() as isize - p.old.len() as isize;
            at
        }).collect();
        for (p, &at) in c.pieces.iter().zip(&after).rev() {
            if forward { self.apply(p.at..p.at + p.old.len(), &p.new) } else { self.apply(at..at + p.new.len(), &p.old) };
        }
        if forward {
            let ends: Vec<Caret> = c.pieces.iter().zip(&after).map(|(p, at)| Caret::at(at + p.new.len())).collect();
            let main = ends.len() - 1;
            self.edit.put(0, 0);
            self.edit.set_carets(ends, main);
            self.edit.undo.push(c);
        } else {
            self.edit.put(c.before.0, c.before.1);
            self.edit.more.clone_from(&c.before.2);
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

    /// What copying takes: with more than one caret, what each selects on a line of its own, or with
    /// nothing selected their lines.
    fn copied(&self) -> Option<String> {
        if self.edit.more.is_empty() {
            return self.to_copy().map(|c| c.1);
        }
        let c = self.content.as_ref()?;
        let (all, _) = self.edit.carets();
        if all.iter().any(|k| !k.range().is_empty()) {
            return Some(all.iter().filter(|k| !k.range().is_empty()).map(|k| &c.text[k.range()]).collect::<Vec<_>>().join("\n"));
        }
        let mut lines: Vec<usize> = all.iter().map(|k| c.place(k.head).0).collect();
        lines.dedup();
        Some(lines.into_iter().map(|i| &c.text[c.lines.at(i).start..c.lines.get(i + 1).map_or(c.text.len(), |l| l.start)]).collect())
    }

    /// Replaces `range` with `with`, the caret after it.
    pub fn replace_range(&mut self, range: Range<usize>, with: &str) {
        let end = range.start + with.len();
        self.change(range, with, end, end, false);
    }

    /// Replaces every match for `query`, as Find matches, in one go; how many.
    pub fn replace_all(&mut self, query: &str, with: &str) -> usize {
        let Some(c) = self.content.as_ref().filter(|_| !query.is_empty()) else { return 0 };
        let exact = crate::search::exact(query);
        let (head, anchor) = (self.edit.head, self.edit.anchor);
        let (mut out, mut from, mut first, mut n) = (String::new(), 0, None, 0);
        // How far the carets move, by the matches before them.
        let (mut by_head, mut by_anchor) = (0isize, 0isize);
        // One inside a match goes to the end of what replaces it.
        let (mut in_head, mut in_anchor) = (None, None);
        for l in c.lines.from(0) {
            let line = &c.text[l.clone()];
            let mut at = 0;
            while let Some((s, e)) = crate::search::next(line, query, exact, at) {
                let (s, e) = (l.start + s, l.start + e);
                first.get_or_insert(s);
                out.push_str(&c.text[from.max(first.unwrap_or(0))..s]);
                out.push_str(with);
                let grow = with.len() as isize - (e - s) as isize;
                let end = (s as isize + by_head) as usize + with.len();
                if e <= head { by_head += grow; } else if s < head { in_head.get_or_insert(end); }
                let end = (s as isize + by_anchor) as usize + with.len();
                if e <= anchor { by_anchor += grow; } else if s < anchor { in_anchor.get_or_insert(end); }
                (from, at, n) = (e, e - l.start, n + 1);
                if e == s { break; }
            }
        }
        let Some(first) = first else { return 0 };
        let h = in_head.unwrap_or((head as isize + by_head) as usize);
        let a = in_anchor.unwrap_or((anchor as isize + by_anchor) as usize);
        if self.commit(vec![(first..from, out)], false) {
            self.edit.put(a, h);
        }
        n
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

    /// Takes a key at every caret. Escape first leaves only the main one.
    fn keys(&mut self, ev: &KeyEvent, page: usize, close: bool, limit: usize) -> bool {
        if ev.key == Key::Escape && !self.edit.more.is_empty() {
            self.edit.more.clear();
            return true;
        }
        let close = close && self.edit.more.is_empty();
        self.each(|d| d.key(ev, page, close, limit).is_some())
    }

    /// Pastes `s`: with a line of it for each caret, one at each.
    fn paste(&mut self, s: &str) {
        let n = self.edit.more.len() + 1;
        let lines: Vec<&str> = s.trim_end_matches(['\r', '\n']).lines().collect();
        let mut at = 0;
        self.each(|d| {
            let one = if n > 1 && lines.len() == n { lines[at] } else { s };
            at += 1;
            d.insert(one, false);
            true
        });
    }

    /// The lines the carets are on, as runs: those that share a line, or with `touching` are next to each other, made one.
    fn blocks(&self, touching: bool) -> Vec<(usize, usize)> {
        let Some(c) = &self.content else { return Vec::new() };
        let mut out: Vec<(usize, usize)> = Vec::new();
        for k in self.edit.carets().0 {
            let r = k.range();
            let (first, mut last) = (c.place(r.start).0, c.place(r.end).0);
            if last > first && c.lines.at(last).start == r.end {
                last -= 1;
            }
            match out.last_mut() {
                Some(b) if first <= b.1 + usize::from(touching) => b.1 = b.1.max(last),
                _ => out.push((first, last)),
            }
        }
        out
    }

    /// Makes `pieces` and moves every caret along with them.
    fn change_all(&mut self, pieces: Vec<(Range<usize>, String)>) {
        let pieces = apart(pieces);
        let (all, main) = self.edit.carets();
        let shifts = Shifts::new(&pieces);
        let carets = all.iter().map(|k| Caret { anchor: shifts.at(k.anchor), head: shifts.at(k.head), goal: None }).collect();
        if self.commit(pieces, false) {
            self.edit.set_carets(carets, main);
        }
    }

    /// Comments out the carets' lines, or puts them back if they all are.
    fn toggle_comment(&mut self) {
        let (Some(c), Some(how)) = (&self.content, comment(&self.rel)) else { return };
        let blocks = self.blocks(false);
        let lines = || blocks.iter().flat_map(|&(a, b)| a..=b);
        let body = |i: usize| c.line(i).trim_start_matches([' ', '\t']);
        let mut pieces = Vec::new();
        match how {
            Comment::Line(token) => {
                let mut chosen: Vec<usize> = lines().filter(|&i| !body(i).is_empty()).collect();
                if chosen.is_empty() {
                    chosen = lines().collect();
                }
                if chosen.iter().all(|&i| body(i).starts_with(token)) {
                    for &i in &chosen {
                        let at = c.lines.at(i).start + c.line(i).len() - body(i).len();
                        let n = token.len() + usize::from(body(i)[token.len()..].starts_with(' '));
                        pieces.push((at..at + n, String::new()));
                    }
                } else {
                    let indent = chosen.iter().map(|&i| c.line(i).len() - body(i).len()).min().unwrap_or(0);
                    for &i in &chosen {
                        let at = c.lines.at(i).start + indent;
                        pieces.push((at..at, format!("{token} ")));
                    }
                }
            }
            Comment::Block(open, close) => {
                for &(a, b) in &blocks {
                    let whole = c.lines.at(a).start..c.lines.at(b).end;
                    let text = &c.text[whole.clone()];
                    let inner = text.trim();
                    if inner.is_empty() {
                        continue;
                    }
                    let start = whole.start + text.len() - text.trim_start().len();
                    let end = whole.start + text.trim_end().len();
                    if inner.len() >= open.len() + close.len() && inner.starts_with(open) && inner.ends_with(close) {
                        let o = open.len() + usize::from(inner[open.len()..].starts_with(' '));
                        let e = close.len() + usize::from(inner[..inner.len() - close.len()].ends_with(' '));
                        pieces.push((start..start + o, String::new()));
                        pieces.push((end - e..end, String::new()));
                    } else {
                        pieces.push((start..start, format!("{open} ")));
                        pieces.push((end..end, format!(" {close}")));
                    }
                }
            }
        }
        self.change_all(pieces);
    }

    /// Moves the carets' lines past the line above or below, if every run of them can.
    fn move_lines(&mut self, down: bool) {
        let Some(c) = &self.content else { return };
        let blocks = self.blocks(true);
        let n = c.lines.len();
        if blocks.iter().any(|&(a, b)| if down { b + 1 >= n } else { a == 0 }) {
            return;
        }
        let mut pieces = Vec::with_capacity(blocks.len());
        // How far the carets in each run go.
        let mut by = Vec::with_capacity(blocks.len());
        for &(a, b) in &blocks {
            let block = c.lines.at(a).start..c.lines.at(b).end;
            let (other, gap) = if down {
                (c.lines.at(b + 1), c.lines.at(b).end..c.lines.at(b + 1).start)
            } else {
                (c.lines.at(a - 1), c.lines.at(a - 1).end..c.lines.at(a).start)
            };
            let (o, g, t) = (&c.text[other.clone()], &c.text[gap], &c.text[block.clone()]);
            if down {
                pieces.push((block.start..other.end, format!("{o}{g}{t}")));
                by.push((block.clone(), (o.len() + g.len()) as isize));
            } else {
                pieces.push((other.start..block.end, format!("{t}{g}{o}")));
                by.push((block.clone(), -((o.len() + g.len()) as isize)));
            }
        }
        let (all, main) = self.edit.carets();
        let to = |at: usize| by.iter().find(|(r, _)| r.contains(&at) || r.end == at).map_or(at, |(_, d)| (at as isize + d) as usize);
        let carets = all.iter().map(|k| Caret { anchor: to(k.anchor), head: to(k.head), goal: k.goal }).collect();
        if self.commit(pieces, false) {
            self.edit.set_carets(carets, main);
        }
    }

    /// Copies the carets' lines above or below themselves; the carets go with the copy below.
    fn duplicate_lines(&mut self, down: bool) {
        let Some(c) = &self.content else { return };
        let eol = self.eol();
        let mut pieces = Vec::new();
        let mut runs = Vec::new();
        let mut total = 0isize;
        for (a, b) in self.blocks(false) {
            let block = c.lines.at(a).start..c.lines.at(b).end;
            let copy = format!("{eol}{}", &c.text[block.clone()]);
            let grow = copy.len() as isize;
            runs.push((block.clone(), total, if down { grow } else { 0 }));
            total += grow;
            pieces.push((block.end..block.end, copy));
        }
        let (all, main) = self.edit.carets();
        let to = |at: usize| {
            let (before, own) = runs.iter().find(|(r, ..)| r.contains(&at) || r.end == at).map_or((0, 0), |r| (r.1, r.2));
            (at as isize + before + own) as usize
        };
        let carets = all.iter().map(|k| Caret { anchor: to(k.anchor), head: to(k.head), goal: k.goal }).collect();
        if self.commit(pieces, false) {
            self.edit.set_carets(carets, main);
        }
    }

    /// A caret on the line above or below the main one, which becomes the main one.
    fn add_caret(&mut self, down: bool, limit: usize) {
        let Some(c) = &self.content else { return };
        let line = c.place(self.edit.head).0;
        let at = self.vertical(if down { 1 } else { -1 }, limit);
        let Some(c) = &self.content else { return };
        if c.place(at).0 == line || self.edit.more.len() + 1 >= MAX_CARETS {
            return;
        }
        let (mut all, _) = self.edit.carets();
        all.push(Caret { anchor: at, head: at, goal: self.edit.goal });
        let main = all.len() - 1;
        self.edit.set_carets(all, main);
    }

    /// What to look for again: the main selection, or the word at the caret, which then is selected.
    fn needle(&mut self) -> Option<String> {
        let r = self.edit.range();
        if r.is_empty() {
            let w = self.around(self.edit.head, 2);
            let c = self.content.as_ref()?;
            if !c.text[w.clone()].chars().any(|ch| ch.is_alphanumeric() || ch == '_') {
                return None;
            }
            (self.edit.anchor, self.edit.head) = (w.start, w.end);
            return None;
        }
        Some(self.content.as_ref()?.text[r].to_owned())
    }

    /// Selects the next place with what is selected too, after the main selection and round.
    fn select_next(&mut self) {
        let Some(needle) = self.needle() else { return };
        let Some(c) = &self.content else { return };
        let (all, _) = self.edit.carets();
        let from = self.edit.range().end;
        let taken = |at: usize| all.iter().any(|k| k.range().start == at);
        let found = c.text[from..].match_indices(&needle).map(|(i, _)| from + i)
            .chain(c.text[..from].match_indices(&needle).map(|(i, _)| i))
            .find(|&i| !taken(i));
        let (Some(at), true) = (found, all.len() < MAX_CARETS) else { return };
        let mut all = all;
        all.push(Caret { anchor: at, head: at + needle.len(), goal: None });
        let main = all.len() - 1;
        self.edit.set_carets(all, main);
    }

    /// Selects every place with what is selected.
    fn select_all_found(&mut self) {
        if self.edit.range().is_empty() {
            self.needle();
        }
        let Some(c) = self.content.as_ref().filter(|_| !self.edit.range().is_empty()) else { return };
        let needle = c.text[self.edit.range()].to_owned();
        let main_at = self.edit.range().start;
        let all: Vec<Caret> = c.text.match_indices(&needle).take(MAX_CARETS).map(|(i, _)| Caret { anchor: i, head: i + needle.len(), goal: None }).collect();
        let main = all.iter().position(|k| k.anchor == main_at).unwrap_or(0);
        if !all.is_empty() {
            self.edit.set_carets(all, main);
        }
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

/// How a language comments out a line, or a stretch where it has no such thing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Comment {
    Line(&'static str),
    Block(&'static str, &'static str),
}

fn comment(rel: &str) -> Option<Comment> {
    use Comment::{Block, Line};
    Some(match rune_kit::syntax::lang_for_path(rel)? {
        "angular-ts" | "c" | "cpp" | "csharp" | "dart" | "fsharp" | "gdshader" | "gleam" | "glsl" | "go" | "groovy" | "hlsl" | "java" | "javascript"
        | "json5" | "jsonc" | "jsx" | "kotlin" | "kts" | "less" | "objective-cpp" | "pascal" | "php" | "protobuf" | "rust" | "sass" | "scala"
        | "scss" | "solidity" | "swift" | "tsx" | "typescript" | "wgsl" | "zig" => Line("//"),
        "cmake" | "dockerfile" | "elixir" | "gdscript" | "git-commit" | "git-rebase" | "graphql" | "hcl" | "julia" | "makefile" | "nim" | "nix"
        | "perl" | "powershell" | "python" | "r" | "ruby" | "tf" | "tfvars" | "toml" | "yaml" | "yml" | "zsh" => Line("#"),
        "elm" | "haskell" | "lua" | "sql" => Line("--"),
        "asm" | "clojure" | "emacs-lisp" | "gdresource" | "lisp" | "scheme" => Line(";"),
        "erlang" | "matlab" | "tex" => Line("%"),
        "f03" | "f08" | "f77" | "fortran-fixed-form" | "fortran-free-form" => Line("!"),
        "cmd" => Line("REM"),
        "wasm" => Line(";;"),
        "css" => Block("/*", "*/"),
        "ocaml" => Block("(*", "*)"),
        "angular-html" | "astro" | "html" | "markdown" | "mdx" | "svelte" | "vue" | "xml" => Block("<!--", "-->"),
        _ => return None,
    })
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

    /// The same, from elsewhere.
    pub fn edit_doc(&mut self, tx: &mut Tx, f: impl FnOnce(&mut Doc)) {
        self.edit(tx, f);
    }

    /// Does `f` to the file on screen, then whatever a change or a moved caret asks for.
    fn edit(&mut self, tx: &mut Tx, f: impl FnOnce(&mut Doc)) {
        if self.shown_code().is_none() {
            return;
        }
        tx.instant();
        (self.hover, self.link) = (None, None);
        let due = tx.clock() + PAUSE;
        let autosave = self.cfg.auto_save.then_some(self.cfg.auto_save_delay);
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
            if let Some(delay) = autosave {
                d.edit.autosave = Some(tx.clock() + delay);
                tx.wake_after(Duration::from_secs_f64(delay + 0.005));
            }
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
        self.edit(tx, |d| took = d.keys(ev, page, close, limit));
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
        // ⌥ adds a caret, and a drag from it a selection.
        let (shift, clicks, alt) = (tx.mods().shift, g.clicks, tx.mods().alt);
        match g.phase {
            Phase::Down => {
                tx.focus(key, false);
                self.take_caret = false;
                self.edit(tx, |d| {
                    d.edit.preedit.clear();
                    let r = if clicks > 1 { d.around(at, clicks) } else { at..at };
                    if alt && !shift {
                        d.edit.origin = r.clone();
                        return d.edit.add(r.start, r.end);
                    }
                    let anchor = if shift && clicks < 2 { d.edit.anchor } else { r.start };
                    d.edit.put(anchor, r.end);
                    d.edit.origin = if shift { anchor..anchor } else { r };
                });
            }
            Phase::Move if g.dx.hypot(g.dy) > 3.0 => self.edit(tx, |d| {
                let r = if clicks > 1 { d.around(at, clicks) } else { at..at };
                let o = d.edit.origin.clone();
                let (anchor, head) = if r.start < o.start { (o.end, r.start) } else { (o.start, r.end.max(o.end)) };
                if alt && !d.edit.more.is_empty() {
                    let (mut all, main) = d.edit.carets();
                    all[main] = Caret { anchor, head, goal: None };
                    d.edit.set_carets(all, main);
                } else {
                    d.edit.put(anchor, head);
                }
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
                    let close = close && d.edit.more.is_empty();
                    d.each(|d| {
                        d.type_text(t, close);
                        true
                    });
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
        self.edit(tx, |d| d.paste(s));
    }

    /// Runs an editing shortcut.
    pub fn perform_edit(&mut self, action: Action, tx: &mut Tx) -> bool {
        match action {
            Action::EditCopy | Action::EditCut => {
                let Some(s) = self.shown_code().and_then(Doc::copied) else { return false };
                tx.copy(s);
                if action == Action::EditCut {
                    self.edit(tx, |d| {
                        d.each(|d| {
                            if let Some((r, _)) = d.to_copy() {
                                d.change(r.clone(), "", r.start, r.start, false);
                            }
                            true
                        });
                    });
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
            Action::ToggleComment => self.edit(tx, Doc::toggle_comment),
            Action::MoveLineUp | Action::MoveLineDown => self.edit(tx, |d| d.move_lines(action == Action::MoveLineDown)),
            Action::CopyLineUp | Action::CopyLineDown => self.edit(tx, |d| d.duplicate_lines(action == Action::CopyLineDown)),
            Action::AddCaretAbove | Action::AddCaretBelow => {
                let limit = self.cfg.wrap_column;
                self.edit(tx, |d| d.add_caret(action == Action::AddCaretBelow, limit));
            }
            Action::SelectNext => self.edit(tx, Doc::select_next),
            Action::SelectAllFound => self.edit(tx, Doc::select_all_found),
            _ => return false,
        }
        true
    }

    pub fn save_doc(&mut self) {
        if let Some(i) = self.ws().map(|w| w.doc) { self.save_tab(i, true); }
    }

    // Only a direct save can confirm overwriting a previous disk conflict.
    pub fn save_tab(&mut self, i: usize, direct: bool) -> bool {
        let Some(d) = self.ws_mut().and_then(|w| w.docs.get_mut(i)) else { return false };
        let (path, confirmed) = (d.path.clone(), if direct { d.edit.warned.take() } else { None });
        self.write_doc(&path, confirmed)
    }

    /// Saves, with auto save on, the open files that `which` picks. Never over a change on disk:
    /// that waits for a save by hand.
    pub fn auto_save(&mut self, which: impl Fn(&Doc) -> bool) {
        if !self.cfg.auto_save {
            return;
        }
        let paths: Vec<PathBuf> = self.spaces.iter().flat_map(|w| &w.docs)
            .filter(|d| d.edit.dirty() && !d.edit.conflict && d.edit.warned.is_none() && which(d))
            .map(|d| d.path.clone()).collect();
        for p in paths {
            self.write_doc(&p, None);
        }
    }

    /// Saves every file typed in, as the window loses focus.
    pub fn auto_save_all(&mut self) {
        self.auto_save(|_| true);
    }

    /// Saves the files whose pause in typing is over, and wakes for the next.
    fn poll_auto_save(&mut self, clock: f64, tx: &mut Tx) {
        let delay = self.cfg.auto_save_delay;
        let mut next: Option<f64> = None;
        let on = self.cfg.auto_save;
        for d in self.spaces.iter_mut().flat_map(|w| &mut w.docs) {
            match d.edit.autosave {
                _ if !on => d.edit.autosave = None,
                // Still being written: what was typed since goes once that's done.
                Some(due) if due <= clock && d.edit.saving => d.edit.autosave = Some(clock + delay),
                _ => {}
            }
        }
        self.auto_save(|d| d.edit.autosave.is_some_and(|due| due <= clock));
        for d in self.spaces.iter_mut().flat_map(|w| &mut w.docs) {
            // What wasn't written now, undone or changed on disk, waits for the next edit.
            d.edit.autosave = d.edit.autosave.filter(|&due| due > clock);
            if let Some(due) = d.edit.autosave {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        if let Some(due) = next {
            tx.wake_after(Duration::from_secs_f64(due - clock + 0.005));
        }
    }

    fn write_doc(&mut self, path: &Path, confirmed: Option<Disk>) -> bool {
        let Some(d) = self.spaces.iter_mut().flat_map(|w| &mut w.docs).find(|d| d.path == path) else { return false };
        if !d.edit.dirty() || d.edit.saving {
            return false;
        }
        d.edit.autosave = None;
        let Some(text) = d.content.as_ref().filter(|c| c.editable()).map(|c| c.text.clone()) else { return false };
        let Some(was) = d.edit.disk.clone() else { return false };
        d.edit.saving = true;
        d.edit.broken = true;
        let path = d.path.clone();
        self.task(move || {
            let result = save::write(&path, &text, &was, confirmed);
            Msg::Saved { path, text, result }
        });
        true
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
        self.poll_auto_save(clock, tx);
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
        d.keys(&KeyEvent { key, mods }, 10, true, 0);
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

    /// Carets at each `|`, the first the main one.
    fn carets(text: &str) -> Doc {
        let places: Vec<usize> = text.match_indices('|').enumerate().map(|(n, (i, _))| i - n).collect();
        let mut d = doc(&text.replace('|', ""));
        let all = places.iter().map(|&p| Caret::at(p)).collect();
        d.edit.set_carets(all, 0);
        d
    }

    /// The text with `|` at each caret, and `[`..`]` round what each selects.
    fn shown(d: &Doc) -> String {
        let mut t = text(d);
        let mut marks: Vec<(usize, &str)> = Vec::new();
        for k in d.edit.carets().0 {
            if k.range().is_empty() { marks.push((k.head, "|")) } else { marks.extend([(k.range().start, "["), (k.range().end, "]")]) }
        }
        marks.sort_by_key(|m| std::cmp::Reverse(m.0));
        for (at, m) in marks {
            t.insert_str(at, m);
        }
        t
    }

    #[test]
    fn many_carets_edit_as_one() {
        let mut d = carets("|ab\n|cd\n|é\n");
        typed(&mut d, "xy");
        assert_eq!(shown(&d), "xy|ab\nxy|cd\nxy|é\n");
        press(&mut d, Key::Right, |_| ());
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(shown(&d), "xy|b\nxy|d\nxy|\n");
        // Typed together is one step back.
        assert!(d.undo(false) && shown(&d) == "xya|b\nxyc|d\nxyé|\n");
        assert!(d.undo(false) && shown(&d) == "|ab\n|cd\n|é\n" && !d.edit.dirty());
        d.undo(true);
        assert_eq!(text(&d), "xyab\nxycd\nxyé\n");
        // Carets that meet become one; Escape leaves the main one.
        let mut d = carets("a|b|c");
        press(&mut d, Key::Backspace, |_| ());
        press(&mut d, Key::Backspace, |_| ());
        assert_eq!(shown(&d), "|c");
        let mut d = carets("|a\n|b");
        press(&mut d, Key::Escape, |_| ());
        assert_eq!(shown(&d), "|a\nb");
        // Many carets are one stretch, and still exact.
        let mut d = carets(&"|x\n".repeat(100));
        typed(&mut d, "(");
        assert_eq!(text(&d), "(x\n".repeat(100), "no closing bracket with many");
        assert!(d.undo(false) && text(&d) == "x\n".repeat(100) && d.edit.more.len() == 99);
    }

    #[test]
    fn copying_and_pasting_with_carets() {
        let mut d = carets("|one\n|two\n");
        press(&mut d, Key::Right, |m| (m.alt, m.shift) = (true, true));
        assert_eq!(d.copied().as_deref(), Some("one\ntwo"));
        press(&mut d, Key::Right, |_| ());
        d.paste("A\nB\n");
        assert_eq!(text(&d), "oneA\ntwoB\n");
        d.paste("z");
        assert_eq!(shown(&d), "oneAz|\ntwoBz|\n");
    }

    #[test]
    fn lines_comment_move_and_copy() {
        let mut d = doc("fn a() {\n    x;\n\n    y;\n}\n");
        d.edit.put(13, 22);
        d.toggle_comment();
        assert_eq!(text(&d), "fn a() {\n    // x;\n\n    // y;\n}\n");
        d.toggle_comment();
        assert_eq!(text(&d), "fn a() {\n    x;\n\n    y;\n}\n");
        let mut d = Doc::new(Path::new("/x"), "a.css", false);
        d.take(doc("a {}\n").content.unwrap());
        d.toggle_comment();
        assert_eq!(text(&d), "/* a {} */\n");
        d.toggle_comment();
        assert_eq!(text(&d), "a {}\n");

        let mut d = carets("a\nb|\nc\nd|");
        d.move_lines(false);
        assert_eq!(shown(&d), "b|\na\nd|\nc");
        d.move_lines(false);
        assert_eq!(text(&d), "b\na\nd\nc", "the first line goes no higher");
        d.move_lines(true);
        assert_eq!(shown(&d), "a\nb|\nc\nd|");
        d.duplicate_lines(true);
        assert_eq!(shown(&d), "a\nb\nb|\nc\nd\nd|");
        d.duplicate_lines(false);
        assert_eq!(text(&d), "a\nb\nb\nb\nc\nd\nd\nd");
        while d.undo(false) {}
        assert_eq!(text(&d), "a\nb\nc\nd");
    }

    #[test]
    fn selecting_what_is_selected_again() {
        let mut d = carets("|foo bar foo foo");
        d.select_next();
        assert_eq!(shown(&d), "[foo] bar foo foo");
        d.select_next();
        d.select_next();
        typed(&mut d, "x");
        assert_eq!(shown(&d), "x| bar x| x|");
        let mut d = carets("ab| ab ab");
        d.select_all_found();
        assert_eq!(shown(&d), "[ab] [ab] [ab]");
        let mut d = carets("|a\nb\nc");
        d.add_caret(true, 0);
        d.add_caret(true, 0);
        typed(&mut d, "-");
        assert_eq!(text(&d), "-a\n-b\n-c");
    }

    #[test]
    fn replacing_every_match() {
        let mut d = carets("Foo foo\nfoo|");
        assert_eq!(d.replace_all("foo", "bé"), 3);
        assert_eq!(shown(&d), "bé bé\nbé|");
        assert_eq!(d.replace_all("Bé", "x"), 0, "a capital is told apart");
        assert!(d.undo(false) && text(&d) == "Foo foo\nfoo");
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
