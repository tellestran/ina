//! Finding text: in the open file, and in all of a worktree through `git grep`.

use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use rune::TextEdit;

use crate::doc::Loaded;

/// Where a match is: a line, and bytes in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

const MAX_IN_FILE: usize = 20_000;
pub const MAX_IN_PROJECT: usize = 2_000;
const MAX_LINE: usize = 400;

/// Find in the open file.
#[derive(Default)]
pub struct Find {
    pub edit: TextEdit,
    /// What matches are replaced with, while that is shown.
    pub replace: Option<TextEdit>,
    pub hits: Vec<Hit>,
    pub at: usize,
    /// What `hits` are for.
    done: Option<(Arc<String>, String)>,
}

impl Find {
    /// Looks again if the text or what is looked for changed.
    pub fn update(&mut self, c: &Loaded) -> bool {
        if self.done.as_ref().is_some_and(|(t, q)| Arc::ptr_eq(t, &c.text) && *q == self.edit.text) {
            return false;
        }
        self.hits = find(c, &self.edit.text);
        self.at = self.at.min(self.hits.len().saturating_sub(1));
        self.done = Some((c.text.clone(), self.edit.text.clone()));
        true
    }

    /// The query `hits` are for.
    pub fn looked_for(&self) -> &str {
        self.done.as_ref().map_or("", |d| &d.1)
    }

    pub fn on(&self, line: usize) -> impl Iterator<Item = (usize, &Hit)> {
        let from = self.hits.partition_point(|h| h.line < line);
        self.hits[from..].iter().take_while(move |h| h.line == line).enumerate().map(move |(i, h)| (from + i, h))
    }
}

/// Capitals are told apart once the query has one.
pub fn exact(query: &str) -> bool {
    query.chars().any(char::is_uppercase)
}

/// The next match in `line` from `from`, in bytes of `line` itself.
pub fn next(line: &str, query: &str, exact: bool, from: usize) -> Option<(usize, usize)> {
    if exact {
        return line[from..].find(query).map(|i| (from + i, from + i + query.len()));
    }
    // Lowercasing can change a character's length, so compare a character at a time.
    line[from..].char_indices().find_map(|(i, _)| {
        let mut want = query.chars().flat_map(char::to_lowercase);
        let mut expect = want.next();
        let mut end = from + i;
        for c in line[from + i..].chars() {
            if expect.is_none() {
                break;
            }
            for l in c.to_lowercase() {
                if expect != Some(l) {
                    return None;
                }
                expect = want.next();
            }
            end += c.len_utf8();
        }
        expect.is_none().then_some((from + i, end))
    })
}

fn find(c: &Loaded, query: &str) -> Vec<Hit> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    let exact = exact(query);
    for line in 0..c.lines.len() {
        let (text, mut from) = (c.line(line), 0);
        while let Some((start, end)) = next(text, query, exact, from) {
            out.push(Hit { line, start, end });
            if out.len() >= MAX_IN_FILE {
                return out;
            }
            from = end;
        }
    }
    out
}

/// A match in the project.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: String,
    pub hit: Hit,
    /// The part of the line that shows, and where the match is in it.
    pub text: String,
    pub at: usize,
}

/// A running search, which stops when the last of these goes.
#[derive(Clone, Default)]
pub struct Running(Arc<Stop>);

#[derive(Default)]
struct Stop(Mutex<(bool, Option<Child>)>);

impl Drop for Stop {
    fn drop(&mut self) {
        Running::end(&self.0);
    }
}

impl Running {
    fn end(m: &Mutex<(bool, Option<Child>)>) {
        let mut s = m.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = true;
        if let Some(c) = &mut s.1 {
            c.kill().ok();
            c.wait().ok();
        }
        s.1 = None;
    }

    pub fn stop(&self) {
        Self::end(&self.0.0);
    }

    fn start(&self, mut cmd: Command) -> Option<impl Read + use<>> {
        let mut s = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.0 {
            return None;
        }
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let out = child.stdout.take();
        s.1 = Some(child);
        out
    }
}

/// Every line of the worktree's files with `query` in it, up to a limit; whether there were more.
pub fn project(root: &Path, query: &str, running: &Running) -> (Vec<Found>, bool) {
    let exact = exact(query);
    let mut cmd = crate::git::git(root);
    cmd.args(["grep", "-nIFz", "--untracked", "--no-color", "--full-name"]);
    if !exact {
        cmd.arg("-i");
    }
    if crate::git::root(root).is_none() {
        // Outside a repository, git can still search a folder, which then has no ignored files.
        cmd = crate::git::git(root);
        cmd.args(["grep", "-nIFz", "--no-index", "--no-color"]);
        if !exact {
            cmd.arg("-i");
        }
    }
    cmd.args(["-e", query, "--", "."]);
    let mut out = Vec::new();
    let Some(read) = running.start(cmd) else { return (out, false) };
    let mut read = BufReader::with_capacity(64 * 1024, read);
    let mut line = Vec::new();
    while take_line(&mut read, &mut line) {
        let mut parts = line.splitn(3, |b| *b == 0);
        let (Some(path), Some(n), Some(text)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let Some(n) = std::str::from_utf8(n).ok().and_then(|n| n.parse::<usize>().ok()) else { continue };
        let text = String::from_utf8_lossy(text);
        let text = text.trim_end_matches('\r');
        // git folds case its own way; a line it found that we can't see a match in still shows.
        let (start, end) = next(text, query, exact, 0).unwrap_or((0, 0));
        let (shown, at) = window(text, start, end);
        out.push(Found { path: String::from_utf8_lossy(path).into_owned(), hit: Hit { line: n.saturating_sub(1), start, end }, text: shown, at });
        if out.len() >= MAX_IN_PROJECT {
            running.stop();
            return (out, true);
        }
    }
    (out, false)
}

/// The part of a line worth showing: no indent, and not all of a minified file.
pub fn window(text: &str, start: usize, end: usize) -> (String, usize) {
    let lead = text.len() - text.trim_start().len();
    let from = if start > lead + 60 { text.floor_char_boundary(start - 40) } else { lead.min(start) };
    let to = text.floor_char_boundary((from + MAX_LINE).max(end).min(text.len()));
    let cut = if from > lead { "…" } else { "" };
    (format!("{cut}{}", &text[from..to.max(from)]), start - from + cut.len())
}

/// The next line into `line`, without its end; a line too long to show is cut, not kept.
fn take_line(read: &mut impl std::io::BufRead, line: &mut Vec<u8>) -> bool {
    line.clear();
    loop {
        let Ok(buf) = read.fill_buf() else { return false };
        if buf.is_empty() {
            return !line.is_empty();
        }
        let end = buf.iter().position(|&b| b == b'\n');
        let n = end.unwrap_or(buf.len());
        let room = (64usize * 1024).saturating_sub(line.len());
        line.extend_from_slice(&buf[..n.min(room)]);
        read.consume(end.map_or(n, |e| e + 1));
        if end.is_some() {
            return true;
        }
    }
}

/// Every file of a worktree, for the palette.
pub fn files(root: &Path) -> Vec<String> {
    const MAX: usize = 200_000;
    let out = crate::git::git(root)
        .args(["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    if let Ok(o) = out
        && o.status.success()
    {
        return String::from_utf8_lossy(&o.stdout).split('\0').filter(|p| !p.is_empty()).take(MAX).map(str::to_owned).collect();
    }
    let (mut found, mut dirs) = (Vec::new(), vec![String::new()]);
    while let Some(d) = dirs.pop() {
        for n in crate::workspace::list(root, &d) {
            let p = if d.is_empty() { n.name } else { format!("{d}/{}", n.name) };
            if n.dir { dirs.push(p) } else { found.push(p) }
        }
        if found.len() + dirs.len() >= MAX {
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::{repo, sh};

    #[test]
    fn matches_keep_their_places_whatever_the_case() {
        assert_eq!(next("xİstanbul ß", "STANBUL", false, 0), Some((3, 10)));
        assert_eq!(next("aÀb", "àb", false, 0), Some((1, 4)));
        assert_eq!(next("Foo foo", "foo", false, 1), Some((4, 7)));
        assert_eq!(next("Foo foo", "Foo", true, 1), None);
        assert_eq!(next("fo", "foo", false, 0), None);
    }

    #[test]
    fn the_project_is_searched() {
        let d = repo("grep");
        sh(&d, "mkdir -p src node_modules; printf 'one\\n  Two needle here\\n' > src/a; printf 'NEEDLE\\r\\n' > 'b c'; echo needle > node_modules/x; echo node_modules > .gitignore
            printf 'a\\0needle' > bin; git add -A; git commit -qm x; echo needle-untracked > new; awk 'BEGIN{for(i=0;i<3000;i++)print \"many \" i}' > big");
        let (found, more) = project(&d, "needle", &Running::default());
        let mut got: Vec<_> = found.iter().map(|f| (f.path.as_str(), f.hit.line, f.hit.start, f.text.as_str())).collect();
        got.sort();
        assert_eq!(got, [("b c", 0, 0, "NEEDLE"), ("new", 0, 0, "needle-untracked"), ("src/a", 1, 6, "Two needle here")]);
        assert!(!more);
        assert_eq!(project(&d, "Needle", &Running::default()).0.len(), 0, "a capital means it");
        let (found, more) = project(&d, "many", &Running::default());
        assert!(found.len() == MAX_IN_PROJECT && more);
        assert!(project(&d, "-v", &Running::default()).0.is_empty(), "a query isn't an option");
        let stopped = Running::default();
        stopped.stop();
        assert!(project(&d, "needle", &stopped).0.is_empty());
        let files = files(&d);
        assert!(files.contains(&"new".to_owned()) && files.contains(&"b c".to_owned()) && !files.iter().any(|f| f.contains("node_modules/")));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_long_line_shows_where_the_match_is() {
        let long = format!("{}é needle {}", "x".repeat(5000), "y".repeat(5000));
        let (s, e) = next(&long, "needle", false, 0).unwrap();
        let (w, at) = window(&long, s, e);
        assert!(w[at..].starts_with("needle"));
        assert!(w.contains("needle") && w.len() < 500 && w.starts_with('…'), "{w}");
    }
}
