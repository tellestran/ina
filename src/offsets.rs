//! Sorted document offsets. Entries after the last edit share a displacement, so
//! consecutive keystrokes can move the entire suffix without visiting its entries.

use rune_kit::syntax::Syntax;
use std::ops::Range;

pub trait Offset: Clone {
    fn shift(&mut self, by: isize);
}

impl Offset for Range<usize> {
    fn shift(&mut self, by: isize) {
        self.start = self.start.wrapping_add_signed(by);
        self.end = self.end.wrapping_add_signed(by);
    }
}

impl Offset for (Range<u32>, Syntax) {
    fn shift(&mut self, by: isize) {
        self.0.start = self.0.start.wrapping_add(by as u32);
        self.0.end = self.0.end.wrapping_add(by as u32);
    }
}

pub struct Offsets<T> {
    entries: Vec<T>,
    pivot: usize,
    shift: isize,
}

impl<T> From<Vec<T>> for Offsets<T> {
    fn from(entries: Vec<T>) -> Self {
        Self {
            entries,
            pivot: 0,
            shift: 0,
        }
    }
}

impl<T: Offset> Offsets<T> {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, i: usize) -> Option<T> {
        let mut entry = self.entries.get(i)?.clone();
        if i >= self.pivot {
            entry.shift(self.shift);
        }
        Some(entry)
    }

    pub fn at(&self, i: usize) -> T {
        self.get(i).expect("valid document offset")
    }

    pub fn from(&self, i: usize) -> impl Iterator<Item = T> + '_ {
        (i..self.len()).map(|n| self.at(n))
    }

    pub fn partition_point(&self, pred: impl Fn(&T) -> bool) -> usize {
        let before = self.entries[..self.pivot].partition_point(&pred);
        if before < self.pivot {
            return before;
        }
        before
            + self.entries[before..].partition_point(|entry| {
                let mut actual = entry.clone();
                actual.shift(self.shift);
                pred(&actual)
            })
    }

    /// Replace the touched entries with absolute offsets and displace the rest.
    pub fn replace(&mut self, range: Range<usize>, entries: Vec<T>, by: isize) {
        let end = range.end;
        if self.shift != 0 {
            if end > self.pivot {
                for item in &mut self.entries[self.pivot..end] {
                    item.shift(self.shift);
                }
            } else {
                for item in &mut self.entries[end..self.pivot] {
                    item.shift(-self.shift);
                }
            }
        }
        self.pivot = range.start + entries.len();
        self.entries.splice(range, entries);
        self.shift += by;
    }
}
