//! An open file: its text, colours, and difference from HEAD. [`load`] runs off the UI thread.

use std::cell::{Cell, RefCell};
use unicode_segmentation::UnicodeSegmentation;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use rune_kit::diff::{DiffMode, DiffState, FileDiff, LineKind, SplitRow};
use rune_kit::syntax::{self, Syntax};

use crate::git;
use crate::marks::{self, Hunk};
use crate::lsp::Diagnostic;

pub const MAX_BYTES: u64 = 8 << 20;
/// A line is drawn up to here; a minified file's lines would each shape for seconds.
pub const MAX_COLUMNS: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Added,
    Modified,
    /// Lines were removed just above this one.
    Removed,
}

/// What a changed file differs from.
pub struct Base {
    /// None: the file is new.
    old: Option<Arc<String>>,
    deleted: bool,
}

impl Base {
    /// What there was; None when the file is new or gone.
    pub fn old(&self) -> Option<Arc<String>> {
        self.old.clone().filter(|_| !self.deleted)
    }

    fn diff(&self, rel: &str, text: &str) -> FileDiff {
        match &self.old {
            Some(h) if self.deleted => FileDiff::between(Some(rel.to_owned()), None, h, ""),
            Some(h) => FileDiff::from_texts(rel, h, text),
            None => FileDiff::between(None, Some(rel.to_owned()), "", text),
        }
    }
}

/// A file's content as read.
pub struct Loaded {
    pub text: Arc<String>,
    pub lines: crate::offsets::Offsets<Range<usize>>,
    pub tokens: crate::offsets::Offsets<(Range<u32>, Syntax)>,
    pub widest: usize,
    /// Columns to a level of indent; 0 when nothing is indented.
    pub indent: usize,
    /// By line, sorted.
    pub marks: Vec<(usize, Mark)>,
    /// What `marks` are of; None when they must be found afresh.
    pub hunks: Option<Vec<Hunk>>,
    pub base: Option<Base>,
    pub note: Option<String>,
    /// It isn't UTF-8, so writing it back would spoil it.
    pub lossy: bool,
}

/// A displayed row maps back to the working buffer even when deleted lines precede it.
pub struct DiffRow {
    pub new: Option<usize>,
    pub old: Option<u32>,
    pub removed: Option<(usize, usize)>,
    pub added: bool,
}

/// Lines longer than this, in bytes, get no word changes, as in reviews.
const MAX_WORDS_LINE: usize = 1000;

/// The bytes of `old` and of `new` that differ, each from its first changed word to its last, as
/// reviews mark them; `None` on a side with nothing removed or added. A word is a run of letters
/// and digits, or of spaces, or any other single character.
pub fn words(old: &str, new: &str) -> (Option<Range<usize>>, Option<Range<usize>>) {
    if old.len() > MAX_WORDS_LINE || new.len() > MAX_WORDS_LINE {
        return (None, None);
    }
    let (a, b) = (word_spans(old), word_spans(new));
    let same = |i: usize, j: usize| old[a[i].clone()] == new[b[j].clone()];
    let mut front = 0;
    while front < a.len() && front < b.len() && same(front, front) {
        front += 1;
    }
    let mut back = 0;
    while back < a.len() - front && back < b.len() - front && same(a.len() - 1 - back, b.len() - 1 - back) {
        back += 1;
    }
    // Something only put in, or only taken out, is as well read as starting earlier when it ends
    // as what comes before it does: `--locked --release` added `--locked `, not `locked --`.
    let (text, t) = if a.len() == front + back { (new, &b) } else { (old, &a) };
    if a.len().min(b.len()) == front + back {
        let blank = |k: usize| text[t[k].clone()].trim().is_empty();
        while front > 0 && back < t.len() - front && !blank(t.len() - 1 - back) && text[t[front - 1].clone()] == text[t[t.len() - 1 - back].clone()] {
            front -= 1;
            back += 1;
        }
    }
    let side = |t: &[Range<usize>]| (front + back < t.len()).then(|| t[front].start..t[t.len() - 1 - back].end);
    (side(&a), side(&b))
}

fn word_spans(s: &str) -> Vec<Range<usize>> {
    let kind = |c: char| if c.is_alphanumeric() || c == '_' { 1 } else if c.is_whitespace() { 2 } else { 0 };
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut prev = 0;
    for (i, c) in s.char_indices() {
        let k = kind(c);
        match out.last_mut() {
            Some(last) if k != 0 && k == prev => last.end = i + c.len_utf8(),
            _ => out.push(i..i + c.len_utf8()),
        }
        prev = k;
    }
    out
}

/// Rows, and the words changed on them: the row, whether the new side's, and the bytes.
type Rows = (Vec<DiffRow>, Vec<(u32, bool, Range<u32>)>);

fn diff_rows(file: &FileDiff, count: usize, mode: DiffMode) -> Rows {
    let mut rows = Vec::new();
    let mut changed = Vec::new();
    let (mut new, mut old) = (0, 1);
    let context = |new, old| DiffRow { new: Some(new), old: Some(old), removed: None, added: false };
    for (h, hunk) in file.hunks.iter().enumerate() {
        let start = if hunk.new_count == 0 { hunk.new_start } else { hunk.new_start.saturating_sub(1) } as usize;
        while new < start.min(count) {
            rows.push(context(new, old));
            new += 1;
            old += 1;
        }
        // Each removed line's words against the added one it pairs with, by line in the hunk.
        let mut words_of: Vec<(usize, Range<usize>)> = Vec::new();
        for row in hunk.split_rows() {
            if let SplitRow::Pair { del, add } = row {
                let (o, n) = words(&hunk.lines[del].text, &hunk.lines[add].text);
                words_of.extend(o.map(|r| (del, r)).into_iter().chain(n.map(|r| (add, r))));
            }
        }
        words_of.sort_unstable_by_key(|w| w.0);
        let mut push = |i: usize, paired: Option<usize>| {
            let l = &hunk.lines[i];
            let right = paired.map_or(l, |j| &hunk.lines[j]);
            let row = rows.len() as u32;
            for (line, new) in [(i, l.kind == LineKind::Added), (paired.unwrap_or(usize::MAX), true)] {
                if let Ok(k) = words_of.binary_search_by_key(&line, |w| w.0) {
                    let r = &words_of[k].1;
                    changed.push((row, new, r.start as u32..r.end as u32));
                }
            }
            rows.push(DiffRow {
                new: right.new.map(|n| n as usize - 1),
                old: l.old,
                removed: (l.kind == LineKind::Removed).then_some((h, i)),
                added: right.kind == LineKind::Added,
            });
        };
        if mode == DiffMode::Split {
            for row in hunk.split_rows() {
                match row {
                    SplitRow::Line(i) => push(i, None),
                    SplitRow::Pair { del, add } => push(del, Some(add)),
                }
            }
        } else {
            for i in 0..hunk.lines.len() { push(i, None); }
        }
        new = start + hunk.new_count as usize;
        old = hunk.old_start + hunk.old_count + u32::from(hunk.old_count == 0);
    }
    for i in new..count {
        rows.push(context(i, old));
        old += 1;
    }
    (rows, changed)
}

#[derive(Default)]
pub struct WrapRows {
    // Only continuation rows need storage. Each entry gives its display row and
    // the first byte on each side (the line length pads a shorter split side).
    breaks: Vec<(usize, usize, usize)>,
}

impl WrapRows {
    pub fn count(&self, logical: usize) -> usize { logical + self.breaks.len() }

    pub fn segment(&self, visual: usize) -> (usize, Range<usize>, Range<usize>) {
        let n = self.breaks.partition_point(|b| b.0 <= visual);
        let (_, left, right) = n.checked_sub(1).and_then(|i| self.breaks.get(i)).copied()
            .filter(|b| b.0 == visual).unwrap_or_default();
        let next = self.breaks.get(n).filter(|b| b.0 == visual + 1);
        (visual - n, left..next.map_or(usize::MAX, |b| b.1), right..next.map_or(usize::MAX, |b| b.2))
    }

    pub fn visual(&self, row: usize, byte: usize) -> usize {
        let mut lo = 0;
        let mut hi = self.breaks.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.breaks[mid].0 - mid - 1 < row { lo = mid + 1; } else { hi = mid; }
        }
        let first = lo;
        let mut index = row + first;
        for b in &self.breaks[first..] {
            if b.0 != index + 1 || b.2 > byte { break; }
            index += 1;
        }
        index
    }
}

pub struct Doc {
    pub path: PathBuf,
    /// From the worktree's root.
    pub rel: String,
    /// Replaced by the next file opened from the tree.
    pub preview: bool,
    pub show_diff: bool,
    wrap: RefCell<Option<((usize, u64, bool), Rc<WrapRows>)>>,
    pub diff_rows: Vec<DiffRow>,
    /// The words changed on `diff_rows`, by row: only on lines changed in pairs.
    diff_words: Vec<(u32, bool, Range<u32>)>,
    /// Markdown shows as it reads.
    pub rendered: bool,
    pub content: Option<Loaded>,
    /// Built while it shows; a `FileDiff` can't come from the loading thread.
    pub diff: Option<DiffState>,
    pub diagnostics: Vec<Diagnostic>,
    pub scroll: Rc<Cell<[f32; 2]>>,
    pub restore: bool,
    /// The height and width the file was last shown at.
    pub height: Rc<Cell<f32>>,
    pub width: Rc<Cell<f32>>,
    /// A line to scroll to once the file is there.
    pub reveal: Option<usize>,
    /// The line last gone to.
    pub marked: Option<usize>,
    pub edit: crate::edit::Edit,
    /// Who wrote each line, while that shows.
    pub blame: Option<git::Blame>,
}

impl Doc {
    pub fn new(root: &Path, rel: &str, preview: bool) -> Doc {
        Doc {
            path: root.join(rel), rel: rel.to_owned(), preview, show_diff: false, diff_rows: Vec::new(), diff_words: Vec::new(), wrap: RefCell::default(), rendered: false, content: None,
            diff: None, diagnostics: Vec::new(), scroll: Rc::default(), restore: false,
            height: Rc::new(Cell::new(480.0)), width: Rc::default(), reveal: None, marked: None, edit: Default::default(), blame: None,
        }
    }

    pub fn name(&self) -> &str {
        self.rel.rsplit('/').next().unwrap_or(&self.rel)
    }

    pub fn set(&mut self, l: Loaded) {
        self.wrap.get_mut().take();
        self.content = Some(l);
        self.diff = None;
        self.blame = None;
    }

    pub fn markdown(&self) -> bool {
        let n = self.name().to_ascii_lowercase();
        n.ends_with(".md") || n.ends_with(".mdx") || n.ends_with(".markdown")
    }

    pub fn has_diff(&self) -> bool {
        self.content.as_ref().is_some_and(|c| c.base.is_some())
    }

    pub fn old_line(&self, row: &DiffRow) -> &str {
        if let Some((h, i)) = row.removed {
            return self.diff.as_ref().map_or("", |diff| &diff.files()[0].hunks[h].lines[i].text);
        }
        row.old.and(row.new).and_then(|i| self.content.as_ref().map(|c| c.line(i))).unwrap_or("")
    }

    pub fn wraps(&self, limit: usize) -> Rc<WrapRows> {
        let diff = self.editable_diff();
        let key = (limit, self.edit.version, diff);
        if let Some((_, rows)) = self.wrap.borrow().as_ref().filter(|v| v.0 == key) { return rows.clone(); }
        let mut rows = WrapRows::default();
        if limit > 0 && let Some(c) = &self.content {
            let count = if diff { self.diff_rows.len() } else { c.lines.len() };
            for i in 0..count {
                let (left, right) = if diff {
                    let r = &self.diff_rows[i];
                    (self.old_line(r), r.new.map_or("", |n| c.line(n)))
                } else { ("", c.line(i)) };
                if left.len().max(right.len()) <= limit { continue; }
                let starts = |s: &str| s.grapheme_indices(true).map(|(b, _)| b).skip(limit).step_by(limit).collect::<Vec<_>>();
                let (l, r) = (starts(left), starts(right));
                for k in 0..l.len().max(r.len()) {
                    rows.breaks.push((i + rows.breaks.len() + 1, l.get(k).copied().unwrap_or(usize::MAX), r.get(k).copied().unwrap_or(usize::MAX)));
                }
            }
        }
        let rows = Rc::new(rows);
        *self.wrap.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    pub fn editable_diff(&self) -> bool {
        self.show_diff && self.content.as_ref().is_some_and(|c| c.editable() && c.base.as_ref().is_some_and(|b| !b.deleted))
    }

    /// Builds the diff if it shows and isn't there; whether it changed.
    pub fn prepare_diff(&mut self, mode: DiffMode) -> bool {
        if !self.show_diff {
            return false;
        }
        if self.diff.as_ref().is_some_and(|d| d.mode() == mode) { return false; }
        let Some((c, b)) = self.content.as_ref().and_then(|c| Some((c, c.base.as_ref()?))) else { return false };
        let diff = self.diff.get_or_insert_with(|| DiffState::new(vec![b.diff(&self.rel, &c.text)]));
        diff.set_mode(mode);
        self.wrap.get_mut().take();
        (self.diff_rows, self.diff_words) = diff_rows(&diff.files()[0], c.lines.len(), mode);
        true
    }

    /// The words changed on a diff row, on the old or the new side.
    pub fn diff_words(&self, row: usize, new: bool) -> Option<Range<usize>> {
        let from = self.diff_words.partition_point(|w| (w.0 as usize) < row);
        self.diff_words[from..].iter().take_while(|w| w.0 as usize == row).find(|w| w.1 == new).map(|w| w.2.start as usize..w.2.end as usize)
    }

    /// Drops everything a background worktree doesn't need, which isn't what was typed.
    pub fn unload(&mut self) {
        if self.edit.dirty() || self.edit.saving {
            return;
        }
        self.content = None;
        self.diff_rows = Vec::new();
        self.diff_words = Vec::new();
        self.wrap.get_mut().take();
        self.diff = None;
        self.blame = None;
        self.diagnostics = Vec::new();
        self.restore = true;
    }
}

impl Loaded {
    pub fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", |r| &self.text[r.clone()])
    }

    /// The symbol at a byte of line `i`, if there is one and it isn't a word of the language's own,
    /// or the path a string at it names, as in an import.
    pub fn symbol(&self, i: usize, byte: usize) -> Option<Range<usize>> {
        let line = self.line(i);
        if let Some((r, _)) = self.tokens_of(i).find(|(r, k)| r.contains(&byte) && *k == Syntax::String) {
            let quoted = line.get(r.clone())?;
            let inner = quoted.trim_start_matches(['"', '\'', '`']);
            let start = r.start + quoted.len() - inner.len();
            let path = inner.trim_end_matches(['"', '\'', '`']);
            let named = (path.contains('/') || path.starts_with('.')) && !path.contains("://")
                && !path.contains(|c: char| c.is_whitespace() || c == '$' || c == '{');
            return (named && (start..start + path.len()).contains(&byte)).then(|| start..start + path.len());
        }
        let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let start = line.get(..byte)?.trim_end_matches(part).len();
        let end = line.len() - line[byte..].trim_start_matches(part).len();
        // Constants and namespaces share numbers' colour; `true` and `null` with them are let
        // through too, and the server says where, if anywhere, they are defined.
        let plain = line[start..end].chars().next().is_some_and(|c| !c.is_ascii_digit())
            && !self.tokens_of(i).any(|(r, k)| r.contains(&byte) && matches!(k, Syntax::Keyword | Syntax::Comment | Syntax::String));
        plain.then_some(start..end)
    }

    /// The tokens touching line `i`, as byte ranges in it.
    pub fn tokens_of(&self, i: usize) -> impl Iterator<Item = (Range<usize>, Syntax)> + '_ {
        let l = self.lines.get(i).unwrap_or(0..0);
        let first = self.tokens.partition_point(|(r, _)| r.end as usize <= l.start);
        self.tokens.from(first).take_while(move |(r, _)| (r.start as usize) < l.end).map(move |(r, k)| {
            ((r.start as usize).max(l.start) - l.start..(r.end as usize).min(l.end) - l.start, k)
        })
    }

    /// How far guides go on a line: its own indent, or on an empty one the lesser of its neighbours'.
    pub fn guides(&self, i: usize) -> usize {
        if let Some(n) = indented(self.line(i)) {
            return n;
        }
        let near = |mut lines: Box<dyn Iterator<Item = usize>>| lines.find_map(|l| indented(self.line(l))).unwrap_or(0);
        near(Box::new((i.saturating_sub(50)..i).rev())).min(near(Box::new(i + 1..(i + 50).min(self.lines.len()))))
    }

    pub fn mark(&self, line: usize) -> Option<Mark> {
        self.marks.binary_search_by_key(&line, |m| m.0).ok().map(|i| self.marks[i].1)
    }
}

pub fn plain(note: impl Into<String>) -> Loaded {
    Loaded { text: Arc::new(String::new()), lines: Vec::new().into(), tokens: Vec::new().into(), widest: 0, indent: 0, marks: Vec::new(), hunks: Some(Vec::new()), base: None, note: Some(note.into()), lossy: false }
}

pub fn split(text: &str) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for part in text.split_inclusive('\n') {
        let end = start + part.trim_end_matches('\n').trim_end_matches('\r').len();
        lines.push(start..end);
        start += part.len();
    }
    if lines.is_empty() || text.ends_with('\n') {
        lines.push(start..start);
    }
    lines
}

/// How far a line is indented, in columns; None for one with nothing on it.
fn indented(line: &str) -> Option<usize> {
    let body = line.trim_start_matches([' ', '\t']);
    (!body.is_empty()).then(|| columns(&line[..line.len() - body.len()]))
}

/// The commonest step from a line to a deeper one.
fn indent<'a>(lines: impl Iterator<Item = &'a str>) -> usize {
    let (mut steps, mut before) = ([0usize; 9], 0);
    for at in lines.take(5000).filter_map(indented) {
        if at > before && at - before < steps.len() {
            steps[at - before] += 1;
        }
        before = at;
    }
    // A step of one is a comment's star, not a level.
    (2..steps.len()).filter(|&n| steps[n] > 0).max_by_key(|&n| (steps[n], std::cmp::Reverse(n))).unwrap_or(0)
}

pub fn columns(line: &str) -> usize {
    line.chars().fold(0, advance_column)
}

pub fn advance_column(n: usize, c: char) -> usize {
    if c == '\t' { (n / 4 + 1) * 4 } else { n + if c.is_ascii() { 1 } else { 2 } }
}

/// The byte in `line` under visual column `col`.
pub fn byte_at(line: &str, col: f32) -> Option<usize> {
    let mut at = 0;
    for (i, c) in line.char_indices() {
        let next = if c == '\t' { (at / 4 + 1) * 4 } else { at + 1 };
        if col < next as f32 {
            return Some(i);
        }
        at = next;
    }
    None
}

pub fn tokens(rel: &str, text: &str) -> Vec<(Range<u32>, Syntax)> {
    let mut tokens: Vec<(Range<u32>, Syntax)> = Vec::new();
    if let Some(lang) = syntax::lang_for_path(rel).and_then(|l| rune_highlights::Lang::from_name(l)) {
        for (r, t) in rune_highlights::Highlighter::new().highlight(lang, text) {
            let Some(k) = syntax::kind(t) else { continue };
            match tokens.last_mut() {
                Some((last, kind)) if last.end as usize == r.start && *kind == k => last.end = r.end as u32,
                _ => tokens.push((r.start as u32..r.end as u32, k)),
            }
        }
    }
    tokens
}

/// An edited text's colours, its changes from `old`, and its widest line. Takes long: not for the UI thread.
pub fn colour(rel: &str, text: &str, old: Option<&str>) -> (Vec<(Range<u32>, Syntax)>, Option<Vec<Hunk>>, usize) {
    let hunks = old.map(|o| marks::hunks(&FileDiff::from_texts(rel, o, text)));
    (tokens(rel, text), hunks, split(text).into_iter().map(|r| columns(&text[r]).min(MAX_COLUMNS)).max().unwrap_or(0))
}

pub fn load(root: &Path, rel: &str, head_path: &str) -> Loaded {
    let path = root.join(rel);
    let meta = std::fs::metadata(&path);
    let deleted = meta.is_err();
    match meta {
        // Reading a pipe or device would block for ever.
        Ok(m) if !m.is_file() => return plain("Not a regular file"),
        Ok(m) if m.len() > MAX_BYTES => return plain(format!("Too large to show ({} MB)", m.len() >> 20)),
        _ => {}
    }
    let head = git::head(root, head_path, MAX_BYTES as usize).filter(|h| !h.contains(&0)).map(|h| String::from_utf8_lossy(&h).into_owned());
    if deleted && head.is_none() {
        return plain("File not found");
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) if deleted => Vec::new(),
        Err(e) => return plain(e.to_string()),
    };
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return plain("Binary file");
    }
    let (text, lossy) = match String::from_utf8(bytes) {
        Ok(text) => (Arc::new(text), false),
        Err(e) => (Arc::new(String::from_utf8_lossy(e.as_bytes()).into_owned()), true),
    };
    let lines = split(&text);
    let widest = lines.iter().map(|r| columns(&text[r.clone()]).min(MAX_COLUMNS)).max().unwrap_or(0);

    let indent = indent(lines.iter().map(|r| &text[r.clone()]));
    let tokens = tokens(rel, &text);
    let base = match head {
        Some(h) if *h == *text && !deleted => None,
        Some(h) => Some(Base { old: Some(h.into()), deleted }),
        // Untracked or added: all of it is new. Nothing to compare outside a repository.
        // A definition outside the worktree has nothing to be compared with.
        None if Path::new(rel).is_absolute() => None,
        None => git::root(root).map(|_| Base { old: None, deleted: false }),
    };
    let hunks = base.as_ref().filter(|b| b.old.is_some() && !deleted).map(|b| marks::hunks(&b.diff(rel, &text))).unwrap_or_default();
    let marks = marks::marks(&hunks, lines.len());
    let note = deleted.then(|| "Deleted from the working tree".to_owned());
    Loaded { text, lines: lines.into(), tokens: tokens.into(), widest, indent, marks, hunks: Some(hunks), base, note, lossy }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_changed_between_lines() {
        fn at<'a>(old: &'a str, new: &'a str) -> (Option<&'a str>, Option<&'a str>) {
            let (o, n) = words(old, new);
            (o.map(|r| &old[r]), n.map(|r| &new[r]))
        }
        assert_eq!(at("let total = sum(a);", "let total = sum(a, b);"), (None, Some(", b")));
        assert_eq!(at("let x = old_name;", "let x = new_name;"), (Some("old_name"), Some("new_name")));
        assert_eq!(at("café au lait", "café noir"), (Some("au lait"), Some("noir")));
        assert_eq!(at("same", "same"), (None, None));
        assert_eq!(at("build --release", "build --locked --release"), (None, Some("--locked ")));
        assert_eq!(words(&"a".repeat(MAX_WORDS_LINE + 1), "b"), (None, None));
    }
    use crate::git::tests::{repo, sh};

    #[test]
    fn lines_and_columns() {
        let t = "a\r\n\tb\n";
        assert_eq!(split(t).iter().map(|r| &t[r.clone()]).collect::<Vec<_>>(), ["a", "\tb", ""]);
        assert_eq!(byte_at("\tb", 3.9), Some(0));
        assert_eq!(byte_at("\tb", 4.1), Some(1));
        assert_eq!(byte_at("\tb", 5.1), None);
    }

    #[test]
    fn indents_are_measured() {
        assert_eq!(indent("a\n  b\n    c\n  d\n/**\n * x\n */".lines()), 2);
        assert_eq!(indent("a\n\tb\n\t\tc".lines()), 4);
        assert_eq!(indent("a\nb".lines()), 0);
    }

    #[test]
    fn a_changed_file_is_marked_and_coloured() {
        let d = repo("doc");
        sh(&d, "printf 'const a = 1;\\nb\\nc\\nd\\n' > x.ts; git add .; git commit -qm x; printf 'const a = 1;\\nB\\nc\\nd\\nnew\\n' > x.ts");
        let l = load(&d, "x.ts", "x.ts");
        assert_eq!(l.marks, [(1, Mark::Modified), (4, Mark::Added)]);
        assert!(l.tokens_of(0).next().is_some_and(|(r, k)| r.start == 0 && k == Syntax::Keyword));
        sh(&d, "printf 'import { b } from \"./lib/b\";\\nconst s = \"two words\";\\n' > y.ts");
        let l = load(&d, "y.ts", "y.ts");
        let at = |i: usize, b: usize| l.symbol(i, b).map(|r| l.line(i)[r].to_owned());
        assert_eq!(at(0, 24), Some("./lib/b".into()), "an import's path");
        assert_eq!(at(0, 9), Some("b".into()));
        assert_eq!((at(0, 18), at(1, 12)), (None, None), "its quote, and a string that names no file");
        sh(&d, "printf 'const a = 1;\\nd\\n' > x.ts");
        assert_eq!(load(&d, "x.ts", "x.ts").marks, [(1, Mark::Removed)]);
        sh(&d, "rm x.ts; printf 'a\\0b' > bin; mkfifo pipe");
        assert!(load(&d, "x.ts", "x.ts").base.is_some());
        assert_eq!(load(&d, "bin", "bin").note.as_deref(), Some("Binary file"));
        assert_eq!(load(&d, "pipe", "pipe").note.as_deref(), Some("Not a regular file"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
