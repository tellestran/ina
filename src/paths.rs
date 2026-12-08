//! Paths shown as a list, or in their folders, as the changes and a search's results are.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use rune_kit::natural_cmp;

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// A folder, or a chain of folders with nothing else in them, as `a/b`.
    Dir { id: String, name: String, depth: u16, open: bool },
    /// A file, and its matches in a search.
    File { path: String, depth: u16, hits: Range<usize> },
    Hit { i: usize, depth: u16 },
}

/// The rows to draw, worked out when what they show changes rather than on every frame.
#[derive(Default)]
pub struct Shown {
    pub rows: Vec<Row>,
    /// Folders that were closed.
    pub closed: HashSet<String>,
    /// Bumped with each change, for the list to know.
    pub version: u64,
}

impl Shown {
    /// `files` are paths, each with the matches under it.
    pub fn set<'a>(&mut self, files: impl IntoIterator<Item = (&'a str, Range<usize>)>, tree: bool) {
        let files: Vec<(&str, Range<usize>)> = files.into_iter().collect();
        self.rows.clear();
        if tree {
            let mut top = Dir::default();
            for (path, hits) in &files {
                let mut at = &mut top;
                let mut parts = path.split('/').peekable();
                while let Some(part) = parts.next() {
                    if parts.peek().is_none() {
                        at.files.push((path, hits.clone()));
                    } else {
                        at = at.dirs.entry(part).or_default();
                    }
                }
            }
            top.emit("", 0, &self.closed, &mut self.rows);
        } else {
            for (path, hits) in files {
                self.rows.push(Row::File { path: path.to_owned(), depth: 0, hits: hits.clone() });
                self.rows.extend(hits.map(|i| Row::Hit { i, depth: 0 }));
            }
        }
        self.version += 1;
    }

    /// Opens or closes a folder; the rows are then set again.
    pub fn toggle(&mut self, id: &str) {
        if !self.closed.remove(id) {
            self.closed.insert(id.to_owned());
        }
    }
}

#[derive(Default)]
struct Dir<'a> {
    dirs: BTreeMap<&'a str, Dir<'a>>,
    files: Vec<(&'a str, Range<usize>)>,
}

impl Dir<'_> {
    fn emit(&self, at: &str, depth: u16, closed: &HashSet<String>, out: &mut Vec<Row>) {
        let mut dirs: Vec<_> = self.dirs.iter().collect();
        dirs.sort_by(|a, b| natural_cmp(a.0, b.0));
        for (name, mut d) in dirs {
            let (mut id, mut name) = (if at.is_empty() { (*name).to_owned() } else { format!("{at}/{name}") }, (*name).to_owned());
            // A folder that holds only a folder shows as one row.
            while d.files.is_empty() && d.dirs.len() == 1 {
                let (next, inner) = d.dirs.iter().next().unwrap();
                (id, name, d) = (format!("{id}/{next}"), format!("{name}/{next}"), inner);
            }
            let open = !closed.contains(&id);
            out.push(Row::Dir { id: id.clone(), name, depth, open });
            if open {
                d.emit(&id, depth + 1, closed, out);
            }
        }
        let mut files = self.files.clone();
        files.sort_by(|a, b| natural_cmp(a.0, b.0));
        for (path, hits) in files {
            out.push(Row::File { path: path.to_owned(), depth, hits: hits.clone() });
            out.extend(hits.map(|i| Row::Hit { i, depth: depth + 1 }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_hold_their_files_and_close() {
        let mut s = Shown::default();
        let files = [("src/a/x.rs", 0..2), ("src/a/y.rs", 2..2), ("src/b.rs", 2..3), ("top.md", 3..3)];
        let names = |s: &Shown| s.rows.iter().map(|r| match r {
            Row::Dir { name, depth, .. } => format!("{depth}{name}/"),
            Row::File { path, depth, .. } => format!("{depth}{}", path.rsplit('/').next().unwrap()),
            Row::Hit { i, depth } => format!("{depth}:{i}"),
        }).collect::<Vec<_>>();
        s.set(files.clone(), true);
        assert_eq!(names(&s), ["0src/", "1a/", "2x.rs", "3:0", "3:1", "2y.rs", "1b.rs", "2:2", "0top.md"]);
        s.toggle("src/a");
        s.set(files.clone(), true);
        assert_eq!(names(&s), ["0src/", "1a/", "1b.rs", "2:2", "0top.md"]);
        // Folders that hold one folder are one row.
        s.set([("a/b/c/x", 0..0), ("y", 0..0)], true);
        assert_eq!(names(&s), ["0a/b/c/", "1x", "0y"]);
        s.set(files, false);
        assert_eq!(names(&s), ["0x.rs", "0:0", "0:1", "0y.rs", "0b.rs", "0:2", "0top.md"]);
    }
}
