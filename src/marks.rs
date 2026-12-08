//! Which lines differ from the commit, kept right as each key is pressed: an edit compares only the
//! lines it touched, and the changes it touches, with what there was.

use std::ops::Range;
use std::sync::Arc;

use rune_kit::diff::{FileDiff, LineKind};

use crate::doc::{self, Mark};

/// Lines that were, and those in their place.
#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

impl Hunk {
    fn marks(&self, lines: usize) -> impl Iterator<Item = (usize, Mark)> + use<> {
        let (changed, removed) = (self.old.len(), self.new.is_empty());
        let start = self.new.start;
        self.new.clone().map(move |i| (i, if i - start < changed { Mark::Modified } else { Mark::Added }))
            .chain(removed.then_some((start.min(lines.saturating_sub(1)), Mark::Removed)))
    }
}

pub fn marks(hunks: &[Hunk], lines: usize) -> Vec<(usize, Mark)> {
    let mut out: Vec<_> = hunks.iter().flat_map(|h| h.marks(lines)).collect();
    out.dedup_by_key(|m| m.0);
    out
}

pub fn hunks(d: &FileDiff) -> Vec<Hunk> {
    let first = |start: u32, count: u32| if count == 0 { start as usize } else { start.max(1) as usize - 1 };
    let mut out: Vec<Hunk> = Vec::new();
    for h in &d.hunks {
        let (mut old, mut new) = (first(h.old_start, h.old_count), first(h.new_start, h.new_count));
        for l in &h.lines {
            let (o, n) = match l.kind {
                LineKind::Removed => (1, 0),
                LineKind::Added => (0, 1),
                _ => {
                    (old, new) = (old + 1, new + 1);
                    continue;
                }
            };
            match out.last_mut().filter(|h| h.old.end == old && h.new.end == new) {
                Some(h) => (h.old.end, h.new.end) = (old + o, new + n),
                None => out.push(Hunk { old: old..old + o, new: new..new + n }),
            }
            (old, new) = (old + o, new + n);
        }
    }
    out
}

/// A text and where its lines are.
pub struct Old {
    pub text: Arc<String>,
    lines: Vec<Range<usize>>,
}

impl Old {
    pub fn new(text: Arc<String>) -> Old {
        Old { lines: doc::split(&text), text }
    }

    fn line(&self, i: usize) -> &str {
        self.lines.get(i).map_or("", |r| &self.text[r.clone()])
    }
}

/// More line pairs than this aren't matched one by one while typing.
const MAX_PAIRS: usize = 40_000;

/// Brings `hunks` and `marks` up to date with an edit of lines `first..=last`, after which the file
/// has `grown` more lines, `lines` in all. False if it was too much to match closely.
pub fn edited<'a>(hunks: &mut Vec<Hunk>, marks: &mut Vec<(usize, Mark)>, old: &Old, now: impl Fn(usize) -> &'a str, lines: usize, first: usize, last: usize, grown: isize) -> bool {
    let moved = |n: usize| n.wrapping_add_signed(grown);
    let (mut s, mut e) = (first, last + 1);
    let from = hunks.partition_point(|h| h.new.end < s);
    let mut to = from;
    while let Some(h) = hunks.get(to).filter(|h| h.new.start <= e) {
        (s, e, to) = (s.min(h.new.start), e.max(h.new.end), to + 1);
    }
    // Between hunks, the two texts' lines differ by the same number.
    let before = hunks[..from].last().map_or(0, |h| h.old.end as isize - h.new.end as isize);
    let after = hunks[..to].last().map_or(0, |h| h.old.end as isize - h.new.end as isize);
    let was = s.wrapping_add_signed(before)..e.wrapping_add_signed(after);
    let mut fresh = Vec::new();
    let close = compare(old, was, &now, s..moved(e), &mut fresh);
    // A mark just after is this edit's only if it is a removal's that it touches; else it is of the
    // file's end, whose removal marks the line before it.
    let edge = hunks[from..to].last().is_some_and(|h| h.new.is_empty() && h.new.start == e);
    let (a, b) = (marks.partition_point(|m| m.0 < s), marks.partition_point(|m| m.0 < e || edge && m.0 == e));
    let mut new: Vec<(usize, Mark)> = fresh.iter().flat_map(|h| h.marks(lines)).collect();
    if grown != 0 {
        for m in &mut marks[b..] {
            m.0 = moved(m.0);
        }
        for h in &mut hunks[to..] {
            h.new = moved(h.new.start)..moved(h.new.end);
        }
    }
    // A removal at the end of the file marks its last line, which may have moved or be marked.
    new.dedup_by_key(|m| m.0);
    marks.splice(a..b, new);
    marks.dedup_by_key(|m| m.0);
    hunks.splice(from..to, fresh);
    // Two removals can share the last line's mark, and one of them may just have gone.
    if let Some(m) = hunks.last().filter(|h| h.new.is_empty()).and_then(|h| h.marks(lines).next())
        && marks.last().is_none_or(|l| l.0 < m.0)
    {
        marks.push(m);
    }
    close
}

fn compare<'a>(old: &Old, mut o: Range<usize>, now: &impl Fn(usize) -> &'a str, mut n: Range<usize>, out: &mut Vec<Hunk>) -> bool {
    while !o.is_empty() && !n.is_empty() && old.line(o.start) == now(n.start) {
        (o.start, n.start) = (o.start + 1, n.start + 1);
    }
    while !o.is_empty() && !n.is_empty() && old.line(o.end - 1) == now(n.end - 1) {
        (o.end, n.end) = (o.end - 1, n.end - 1);
    }
    if o.is_empty() && n.is_empty() {
        return true;
    }
    let (h, w) = (o.len(), n.len());
    if h == 0 || w == 0 || h.saturating_mul(w) > MAX_PAIRS {
        out.push(Hunk { old: o, new: n });
        return h == 0 || w == 0;
    }
    // The longest run of lines in both: `len[i][j]` is for what is after line i and line j.
    let mut len = vec![0u32; (h + 1) * (w + 1)];
    let at = |i: usize, j: usize| i * (w + 1) + j;
    for i in (0..h).rev() {
        for j in (0..w).rev() {
            len[at(i, j)] = if old.line(o.start + i) == now(n.start + j) { len[at(i + 1, j + 1)] + 1 } else { len[at(i + 1, j)].max(len[at(i, j + 1)]) };
        }
    }
    let (mut i, mut j, mut from) = (0, 0, (0, 0));
    loop {
        let end = i == h || j == w;
        let same = !end && old.line(o.start + i) == now(n.start + j);
        if end || same {
            let to = if end { (h, w) } else { (i, j) };
            if from != to {
                out.push(Hunk { old: o.start + from.0..o.start + to.0, new: n.start + from.1..n.start + to.1 });
            }
            if end {
                return true;
            }
            (i, j) = (i + 1, j + 1);
            from = (i, j);
        } else if len[at(i + 1, j)] >= len[at(i, j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the edits, what is outside the hunks is the same in both, and undoing leaves none.
    #[test]
    fn marks_stay_right_through_any_edits() {
        let mut seed = 11u64;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n.max(1)
        };
        for round in 0..3000 {
            let text: Vec<String> = (0..next(30) + 1).map(|_| ["a", "b", "c", "", "}"][next(5)].to_owned()).collect();
            let old = Old::new(Arc::new(text.join("\n")));
            let (mut now, mut hunks, mut marks) = (text.clone(), Vec::new(), Vec::new());
            for step in 0..40 {
                let first = next(now.len());
                let last = (first + next(3)).min(now.len() - 1);
                let mut put: Vec<String> = (0..next(4) + 1).map(|_| ["a", "b", "x", ""][next(4)].to_owned()).collect();
                let mut range = first..=last;
                if step == 39 {
                    (put, range) = (text.clone(), 0..=now.len() - 1);
                }
                let (first, last) = (*range.start(), *range.end());
                let grown = put.len() as isize - (last + 1 - first) as isize;
                now.splice(range, put);
                assert!(edited(&mut hunks, &mut marks, &old, |i| now[i].as_str(), now.len(), first, last, grown));
                let (mut o, mut n) = (0, 0);
                for h in &hunks {
                    assert_eq!(h.new.start - n, h.old.start - o, "round {round}");
                    while n < h.new.start {
                        assert_eq!(old.line(o), now[n], "round {round}, step {step}: {hunks:?}");
                        (o, n) = (o + 1, n + 1);
                    }
                    (o, n) = (h.old.end, h.new.end);
                }
                assert_eq!(text.len() - o, now.len() - n);
                assert!((o..text.len()).zip(n..now.len()).all(|(o, n)| text[o] == now[n]));
                assert_eq!(marks, super::marks(&hunks, now.len()), "round {round}, step {step}");
            }
            assert!(hunks.is_empty() && marks.is_empty());
        }
    }
}
