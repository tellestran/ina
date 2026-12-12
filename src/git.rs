//! Git, through its command line. Everything here blocks: call it off the UI thread.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Status {
    Conflict,
    Deleted,
    Modified,
    Renamed,
    Added,
    Untracked,
}

impl Status {
    pub fn letter(self) -> &'static str {
        match self {
            Status::Conflict => "!",
            Status::Deleted => "D",
            Status::Modified => "M",
            Status::Renamed => "R",
            Status::Added => "A",
            Status::Untracked => "U",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    pub branch: String,
    /// By path from the worktree's root.
    pub files: BTreeMap<String, Status>,
    /// What is in the index against HEAD, and what is in the worktree against the index.
    pub staged: BTreeMap<String, Status>,
    pub unstaged: BTreeMap<String, Status>,
    /// Where a renamed file was in HEAD.
    pub from: BTreeMap<String, String>,
    pub ignored: HashSet<String>,
    /// Folders holding a changed file, with the status that matters most.
    pub folders: BTreeMap<String, Status>,
    /// Commits the branch has that its upstream doesn't, and the other way round.
    pub upstream: Option<String>,
    pub ahead_behind: (u32, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Worktree {
    pub path: PathBuf,
    pub label: String,
    /// The repository's main worktree, which the others group under.
    pub main: PathBuf,
}

/// git, in a folder.
pub fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    // Reading must not take the index lock: agents run git here too. And a repository's own config
    // may not name a program to run just because it is looked at.
    c.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.pager=cat"]).arg("-C").arg(dir).stdin(Stdio::null()).stderr(Stdio::null());
    for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        c.env_remove(var);
    }
    c
}

fn run(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = git(dir).args(args).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// Read at most one byte beyond the limit so callers can distinguish truncation
/// from an exact fit. Reap the child on every path, including read failures.
pub fn bounded(dir: &Path, args: &[&str], limit: usize) -> Option<Vec<u8>> {
    let mut child = git(dir).args(args).stdout(Stdio::piped()).spawn().ok()?;
    let mut bytes = Vec::new();
    let read = child.stdout.take().expect("piped stdout")
        .take(limit as u64 + 1).read_to_end(&mut bytes);
    let truncated = bytes.len() > limit;
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    read.ok()?;
    (status.success() || truncated).then_some(bytes)
}

/// The root of the worktree `dir` is in.
pub fn root(dir: &Path) -> Option<PathBuf> {
    let out = run(dir, &["rev-parse", "--show-toplevel"])?;
    let s = String::from_utf8_lossy(&out);
    Some(PathBuf::from(s.trim_end_matches('\n')))
}

pub fn worktrees(dir: &Path) -> Vec<Worktree> {
    let folder = |p: &Path| p.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let Some(out) = run(dir, &["worktree", "list", "--porcelain", "-z"]) else {
        return vec![Worktree { path: dir.to_owned(), label: folder(dir), main: dir.to_owned() }];
    };
    let out = String::from_utf8_lossy(&out);
    let mut found: Vec<Worktree> = Vec::new();
    for block in out.split("\0\0") {
        let (mut path, mut branch, mut gone) = (None, None, false);
        for line in block.split('\0') {
            match line.split_once(' ').unwrap_or((line, "")) {
                ("worktree", p) => path = Some(PathBuf::from(p)),
                ("branch", b) => branch = Some(b.trim_start_matches("refs/heads/").to_owned()),
                ("bare", _) | ("prunable", _) => gone = true,
                _ => {}
            }
        }
        let Some(path) = path else { continue };
        if gone || !path.is_dir() {
            continue;
        }
        let main = found.first().map_or_else(|| path.clone(), |w| w.main.clone());
        let label = branch.unwrap_or_else(|| folder(&path));
        found.push(Worktree { path, label, main });
    }
    found
}

/// Stages files or folders, removals included.
pub fn stage(dir: &Path, paths: &[String]) -> Result<(), String> {
    let mut args = vec!["--literal-pathspecs", "add", "-A", "--"];
    args.extend(paths.iter().map(String::as_str));
    write_git(dir, &args)
}

/// Takes files or folders out of the index, leaving the worktree as it is.
pub fn unstage(dir: &Path, paths: &[String]) -> Result<(), String> {
    // Before the first commit there is no HEAD to reset to.
    let born = git(dir).args(["rev-parse", "-q", "--verify", "HEAD"]).stdout(Stdio::null()).status().is_ok_and(|s| s.success());
    let mut args = if born { vec!["--literal-pathspecs", "reset", "-q", "--"] } else { vec!["--literal-pathspecs", "rm", "-r", "-q", "--cached", "--"] };
    args.extend(paths.iter().map(String::as_str));
    write_git(dir, &args)
}

pub fn local_branches(dir: &Path) -> Result<Vec<String>, String> {
    let bytes = run(dir, &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"])
        .ok_or("Could not list local branches")?;
    Ok(bytes.split(|&b| b == b'\n').filter_map(|line| std::str::from_utf8(line).ok())
        .filter(|name| !name.is_empty()).map(str::to_owned).collect())
}

#[derive(Debug, PartialEq)]
pub enum SwitchResult {
    Done(bool),
    Blocked,
    Failed(String),
}

pub fn switch(dir: &Path, branch: &str, stash: bool) -> SwitchResult {
    let mut stashed = false;
    if stash {
        let target = format!("refs/heads/{branch}");
        if run(dir, &["show-ref", "--verify", "--quiet", &target]).is_none() {
            return SwitchResult::Failed("The branch no longer exists".into());
        }
        if worktrees(dir).iter().any(|w| w.label == branch && w.path != dir) {
            return SwitchResult::Failed(format!("{branch} is already open in another worktree"));
        }
        let tip = || run(dir, &["rev-parse", "--verify", "--quiet", "refs/stash"]);
        let before = tip();
        let label = format!("Ina before switching to {branch}");
        let result = write_git(dir, &["stash", "push", "--include-untracked", "--message", &label]);
        stashed = tip() != before;
        if let Err(e) = result {
            return SwitchResult::Failed(format!("Stash failed. Check git stash list before retrying. {e}"));
        }
    }
    // Only offer a stash for checkout conflicts, never a bad ref, hook or worktree error.
    let result = git(dir).env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0")
        .args(["switch", "--no-guess", "--", branch]).stderr(Stdio::piped()).output();
    let error = match result {
        Ok(out) if out.status.success() => return SwitchResult::Done(stashed),
        Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        Err(e) => e.to_string(),
    };
    if !stash && error.contains("would be overwritten by checkout") {
        return SwitchResult::Blocked;
    }
    let note = if stashed { "Changes remain in git stash. " } else { "" };
    SwitchResult::Failed(format!("{note}Switch failed: {error}"))
}

pub fn pull(dir: &Path) -> Result<(), String> {
    write_git(dir, &["pull", "--no-edit"])
}

fn write_git(dir: &Path, args: &[&str]) -> Result<(), String> {
    let out = git(dir).args(args).env("GIT_TERMINAL_PROMPT", "0")
        .stderr(Stdio::piped()).output().map_err(|e| e.to_string())?;
    if out.status.success() { return Ok(()) }
    let error = if out.stderr.is_empty() { &out.stdout } else { &out.stderr };
    Err(String::from_utf8_lossy(error).trim().to_owned())
}

pub fn commit(dir: &Path, message: &str) -> Result<(), String> {
    write_git(dir, &["commit", "-m", message])
}

pub fn push(dir: &Path, changes_branch: &str, upstream: Option<&str>) -> Result<(), String> {
    let local = format!("refs/heads/{changes_branch}");
    let target = upstream.and_then(|u| u.strip_prefix("origin/")).unwrap_or(changes_branch);
    let refspec = format!("{local}:refs/heads/{target}");
    if upstream.is_some() {
        write_git(dir, &["push", "origin", &refspec])
    } else {
        write_git(dir, &["push", "--set-upstream", "origin", &refspec])
    }
}

pub fn changes(dir: &Path) -> Changes {
    run(dir, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignored=matching"])
        .map(|o| parse(&String::from_utf8_lossy(&o)))
        .unwrap_or_default()
}

fn parse(out: &str) -> Changes {
    let mut c = Changes::default();
    let mut it = out.split('\0');
    while let Some(line) = it.next() {
        let Some((kind, rest)) = line.split_once(' ') else { continue };
        match kind {
            "#" => {
                if let Some(b) = rest.strip_prefix("branch.head ") {
                    c.branch = b.to_owned();
                }
                if let Some(upstream) = rest.strip_prefix("branch.upstream ") { c.upstream = Some(upstream.to_owned()); }
                if let Some((a, b)) = rest.strip_prefix("branch.ab +").and_then(|x| x.split_once(" -")) {
                    c.ahead_behind = (a.parse().unwrap_or(0), b.parse().unwrap_or(0));
                }
            }
            "1" | "2" => {
                let fields = if kind == "1" { 8 } else { 9 };
                let parts: Vec<&str> = rest.splitn(fields, ' ').collect();
                let [xy, .., path] = parts[..] else { continue };
                let side = |x: char| match x {
                    '.' => None,
                    'D' => Some(Status::Deleted),
                    'A' => Some(Status::Added),
                    'R' | 'C' if kind == "2" => Some(Status::Renamed),
                    _ => Some(Status::Modified),
                };
                let mut sides = xy.chars();
                if let Some(s) = sides.next().and_then(side) { c.staged.insert(path.to_owned(), s); }
                if let Some(s) = sides.next().and_then(side) { c.unstaged.insert(path.to_owned(), s); }
                let status = if xy.contains('D') && !xy.ends_with('M') {
                    Status::Deleted
                } else if kind == "2" {
                    Status::Renamed
                } else if xy.starts_with('A') || xy.ends_with('A') {
                    Status::Added
                } else {
                    Status::Modified
                };
                if kind == "2"
                    && let Some(from) = it.next()
                {
                    c.from.insert(path.to_owned(), from.to_owned());
                }
                c.files.insert(path.to_owned(), status);
            }
            "u" => {
                if let Some(path) = rest.splitn(10, ' ').nth(9) {
                    c.unstaged.insert(path.to_owned(), Status::Conflict);
                    c.files.insert(path.to_owned(), Status::Conflict);
                }
            }
            "?" => {
                c.unstaged.insert(rest.to_owned(), Status::Untracked);
                c.files.insert(rest.to_owned(), Status::Untracked);
            }
            "!" => {
                c.ignored.insert(rest.trim_end_matches('/').to_owned());
            }
            _ => {}
        }
    }
    for (path, &s) in &c.files {
        let mut p = path.as_str();
        while let Some((dir, _)) = p.rsplit_once('/') {
            let e = c.folders.entry(dir.to_owned()).or_insert(s);
            *e = (*e).min(s);
            p = dir;
        }
    }
    c
}

#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub id: String,
    pub subject: String,
    pub author: String,
    pub when: String,
}

/// The latest commits, newest first.
pub fn log(dir: &Path, n: usize) -> Vec<Commit> {
    let out = run(dir, &["log", &format!("-{n}"), "-z", "--no-show-signature", "--format=%H%x1f%s%x1f%an%x1f%ar"]).unwrap_or_default();
    String::from_utf8_lossy(&out).split('\0').filter_map(|c| {
        let mut f = c.trim_start_matches('\n').split('\x1f').map(str::to_owned);
        Some(Commit { id: f.next().filter(|i| !i.is_empty())?, subject: f.next()?, author: f.next()?, when: f.next()? })
    }).collect()
}

/// Who wrote each line of a file: for a line, a place in `who`.
#[derive(Debug, Default, PartialEq)]
pub struct Blame {
    pub lines: Vec<u16>,
    /// Each line's number, from 1, in the commit that last changed it.
    pub orig: Vec<u32>,
    /// What to say, and the commit; none for what isn't committed.
    pub who: Vec<(String, Option<String>)>,
    /// Beside `who`: the commit's subject, and the file's path in it.
    pub about: Vec<(String, String)>,
}

pub fn blame(dir: &Path, path: &str) -> Option<Blame> {
    let out = run(dir, &["blame", "--porcelain", "--no-textconv", "--", path])?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Some(parse_blame(&String::from_utf8_lossy(&out), now))
}

fn parse_blame(out: &str, now: u64) -> Blame {
    let mut b = Blame::default();
    let mut known: std::collections::HashMap<String, u16> = Default::default();
    let (mut id, mut author, mut time, mut fresh) = (String::new(), String::new(), 0, false);
    let (mut orig, mut summary, mut file) = (0, String::new(), String::new());
    for line in out.split('\n') {
        if line.starts_with('\t') {
            let at = *known.entry(id.clone()).or_insert_with(|| {
                let none = id.bytes().all(|b| b == b'0');
                let said = if none { "Not committed".into() } else { format!("{author}, {}", ago(now.saturating_sub(time))) };
                b.who.push((said, (!none).then(|| id.clone())));
                b.about.push((summary.clone(), file.clone()));
                (b.who.len() - 1).min(usize::from(u16::MAX)) as u16
            });
            b.lines.push(at);
            b.orig.push(orig);
            fresh = false;
        } else if let Some(a) = line.strip_prefix("author ") {
            author = a.to_owned();
        } else if let Some(t) = line.strip_prefix("author-time ") {
            time = t.parse().unwrap_or(0);
        } else if let Some(t) = line.strip_prefix("summary ") {
            summary = t.to_owned();
        } else if let Some(t) = line.strip_prefix("filename ") {
            file = t.to_owned();
        } else if !fresh && let Some((sha, rest)) = line.split_once(' ').filter(|x| x.0.len() >= 40 && x.0.bytes().all(|b| b.is_ascii_hexdigit())) {
            id = sha.to_owned();
            orig = rest.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            fresh = true;
        }
    }
    b
}

/// Lines of a change shown at most.
const CHANGE_LINES: usize = 40;

/// What commit `id` was, and what it did around line `line` (from 1) of `file`, which is the
/// file's path in it: Markdown for a card.
pub fn change(dir: &Path, id: &str, file: &str, line: u32) -> Option<String> {
    let out = bounded(dir, &["show", "--no-color", "--no-ext-diff", "--no-textconv", "--no-show-signature", "-U3",
        "--date=format:%Y-%m-%d %H:%M", "--format=%an%x1f%ad%x1f%B%x1e", id, "--", file], 4 << 20)?;
    let out = String::from_utf8_lossy(&out);
    let (head, patch) = out.split_once('\x1e')?;
    let mut f = head.splitn(3, '\x1f');
    let (author, date, message) = (f.next()?, f.next()?, f.next()?.trim());
    let (subject, body) = message.split_once('\n').map_or((message, ""), |(s, b)| (s, b.trim()));
    let short = &id[..id.len().min(8)];
    let mut card = format!("**{}**\n\n", subject.trim());
    if !body.is_empty() {
        card += &format!("{body}\n\n");
    }
    card += &format!("{author} · {date} · `{short}`\n");
    if let Some(h) = hunk(patch, line) {
        card += &format!("\n```diff\n{h}\n```\n");
    }
    Some(card)
}

/// The hunk of `patch` whose new side has `line` (from 1), else its first; cut short if long.
fn hunk(patch: &str, line: u32) -> Option<String> {
    let mut hunks: Vec<(u32, u32, Vec<&str>)> = Vec::new();
    for l in patch.lines() {
        if let Some(h) = l.strip_prefix("@@ ") {
            // "-a,b +c,d @@ …": where it starts on the new side, and for how many lines.
            let new = h.split(' ').find_map(|p| p.strip_prefix('+')).unwrap_or("0");
            let (start, len) = new.split_once(',').map_or((new, "1"), |x| x);
            hunks.push((start.parse().unwrap_or(0), len.parse().unwrap_or(1), vec![l]));
        } else if let Some(h) = hunks.last_mut().filter(|_| !l.starts_with("\\ ")) {
            h.2.push(l);
        }
    }
    let i = hunks.iter().position(|h| (h.0..h.0 + h.1.max(1)).contains(&line)).unwrap_or(0);
    let lines = &hunks.get(i)?.2;
    let mut out = lines[..lines.len().min(CHANGE_LINES)].join("\n");
    if lines.len() > CHANGE_LINES {
        out += &format!("\n… {} more lines", lines.len() - CHANGE_LINES);
    }
    Some(out)
}

/// How long ago, in one unit.
fn ago(secs: u64) -> String {
    for (n, unit) in [(31_536_000, "year"), (2_592_000, "month"), (604_800, "week"), (86_400, "day"), (3_600, "hour"), (60, "minute")] {
        if secs >= n {
            let k = secs / n;
            return format!("{k} {unit}{} ago", if k == 1 { "" } else { "s" });
        }
    }
    "just now".into()
}

/// `path` as HEAD has it.
pub fn head(dir: &Path, path: &str, limit: usize) -> Option<Vec<u8>> {
    let spec = format!("HEAD:{path}");
    let size = run(dir, &["cat-file", "-s", &spec])?;
    if std::str::from_utf8(&size).ok()?.trim().parse::<u64>().ok()? > limit as u64 {
        return None;
    }
    // HEAD may move between the size check and this read.
    bounded(dir, &["cat-file", "blob", &spec], limit).filter(|bytes| bytes.len() <= limit)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn repo(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ina-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        sh(&dir, "git init -qb main . && git config user.email t@example.com && git config user.name t");
        dir
    }

    pub fn sh(dir: &Path, script: &str) {
        assert!(Command::new("sh").arg("-ec").arg(script).current_dir(dir).status().unwrap().success(), "{script}");
    }

    #[test]
    fn switching_keeps_conflicting_work_and_stays_on_the_original_branch() {
        let d = repo("switch");
        sh(&d, "echo base > a; git add a; git commit -qm base; git branch other; echo main > a; git commit -qam main; echo edit > a");
        assert_eq!(local_branches(&d).unwrap(), ["main", "other"]);
        assert_eq!(switch(&d, "other", false), SwitchResult::Blocked);
        assert_eq!(changes(&d).branch, "main");
        assert_eq!(std::fs::read_to_string(d.join("a")).unwrap(), "edit\n");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn stash_switch_preserves_index_worktree_and_untracked_files() {
        let d = repo("stash-switch");
        sh(&d, "echo base > a; git add a; git commit -qm base; git branch other; echo staged > a; git add a; echo edited > a; echo new > loose");
        assert_eq!(switch(&d, "other", true), SwitchResult::Done(true));
        assert_eq!(changes(&d).branch, "other");
        assert!(changes(&d).files.is_empty());
        sh(&d, "git stash apply --index; git show :a | grep -qx staged; grep -qx edited a; grep -qx new loose");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn failed_stash_does_not_switch_branches() {
        let d = repo("stash-fail");
        sh(&d, "echo base > a; git add a; git commit -qm base; git branch other; echo edited > a; touch .git/index.lock");
        assert!(matches!(switch(&d, "other", true), SwitchResult::Failed(_)));
        sh(&d, r#"test "$(git branch --show-current)" = main; grep -qx edited a"#);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn every_kind_of_change_is_seen() {
        let d = repo("status");
        sh(&d, "mkdir -p src/deep; for f in mod del old 'a b'; do echo $f-one-two-three > \"src/deep/$f\"; done; echo node_modules > .gitignore
            git add -A; git commit -qm x
            echo more >> src/deep/mod; rm src/deep/del; git mv src/deep/old src/new; echo x >> 'src/deep/a b'
            echo n > staged; git add staged; echo u > loose; mkdir -p node_modules/x; echo > node_modules/x/y");
        let c = changes(&d);
        let get = |p: &str| c.files.get(p).copied();
        assert_eq!(get("src/deep/mod"), Some(Status::Modified));
        assert_eq!(get("src/deep/a b"), Some(Status::Modified));
        assert_eq!(get("src/deep/del"), Some(Status::Deleted));
        assert_eq!(get("src/new"), Some(Status::Renamed));
        assert_eq!(c.from["src/new"], "src/deep/old");
        assert_eq!(get("staged"), Some(Status::Added));
        assert_eq!(get("loose"), Some(Status::Untracked));
        assert_eq!(c.staged.get("staged"), Some(&Status::Added));
        assert!(!c.unstaged.contains_key("staged"));
        sh(&d, "echo first > 'literal[1]'; echo separate > literal1");
        stage(&d, &["literal[1]".into()]).unwrap();
        sh(&d, "echo second >> 'literal[1]'");
        let partial = changes(&d);
        assert_eq!(partial.staged.get("literal[1]"), Some(&Status::Added));
        assert_eq!(partial.unstaged.get("literal[1]"), Some(&Status::Modified));
        assert!(!partial.staged.contains_key("literal1"));
        stage(&d, &["src/deep".into()]).unwrap();
        assert_eq!(changes(&d).staged.get("src/deep/del"), Some(&Status::Deleted));
        unstage(&d, &["src/deep".into(), "literal[1]".into()]).unwrap();
        let back = changes(&d);
        assert!(!back.staged.contains_key("src/deep/del") && !back.staged.contains_key("literal[1]"));
        assert_eq!(back.unstaged.get("literal[1]"), Some(&Status::Untracked));
        assert!(c.ignored.contains("node_modules"));
        assert_eq!(c.branch, "main");
        assert_eq!(c.folders["src"], Status::Deleted);
        assert!(head(&d, "src/deep/mod", 17).is_none());
        assert_eq!(bounded(&d, &["show", "HEAD:src/deep/mod"], 3).unwrap(), b"mod-");
        assert_eq!(head(&d, "src/deep/mod", 18).unwrap(), b"mod-one-two-three\n");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn commits_and_who_wrote_what() {
        let d = repo("log");
        assert!(log(&d, 5).is_empty() && blame(&d, "f").is_none());
        sh(&d, "printf 'one\\ntwo\\n' > f; git add f; git commit -qm 'first | x'; printf 'author evil\\n' >> f; git commit -qam second; echo new >> f");
        let l = log(&d, 5);
        assert_eq!(l.iter().map(|c| &*c.subject).collect::<Vec<_>>(), ["second", "first | x"]);
        let b = blame(&d, "f").unwrap();
        assert_eq!((&*b.lines, &*b.orig), (&[0, 0, 1, 2][..], &[1, 2, 3, 4][..]));
        assert_eq!(b.about[1], ("second".into(), "f".into()));
        // What a commit did, around a line it changed.
        let card = change(&d, b.who[1].1.as_ref().unwrap(), "f", 3).unwrap();
        assert!(card.starts_with("**second**") && card.contains("+author evil") && card.contains(&format!("`{}`", &l[0].id[..8])), "{card}");
        let first = change(&d, b.who[0].1.as_ref().unwrap(), "f", 1).unwrap();
        assert!(first.contains("**first | x**") && first.contains("+one\n+two"), "{first}");
        assert!(b.who[0].0.starts_with("t, ") && b.who[1].1.as_ref() == Some(&l[0].id) && b.who[2] == ("Not committed".into(), None));
        assert_eq!((ago(59), ago(60), ago(90_000)), ("just now".into(), "1 minute ago".into(), "1 day ago".into()));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn looking_runs_nothing_of_the_repositorys() {
        let d = repo("hooks");
        sh(&d, "echo a > a; git add a; git commit -qm x; printf '#!/bin/sh\\ntouch ran\\n' > hook; chmod +x hook; git config core.fsmonitor ./hook; git config core.pager ./hook");
        assert!(changes(&d).files.contains_key("hook"));
        worktrees(&d);
        head(&d, "a", 1024);
        crate::search::project(&d, "a", &Default::default());
        crate::search::files(&d);
        log(&d, 5);
        blame(&d, "a");
        change(&d, "HEAD", "a", 1);
        assert!(!d.join("ran").exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn worktrees_are_found_from_any_of_them() {
        let d = repo("wt");
        let other = d.with_extension("other");
        sh(&d, &format!("echo > f; git add f; git commit -qm x; git worktree add -q -b feat/one '{}'", other.display()));
        for from in [&d, &other] {
            let w = worktrees(from);
            assert_eq!(w.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(), ["main", "feat/one"]);
            assert!(w.iter().all(|w| w.main == d));
        }
        std::fs::remove_dir_all(&other).unwrap();
        assert_eq!(worktrees(&d).len(), 1, "a deleted worktree is left out");
        std::fs::remove_dir_all(d).unwrap();
    }
}
