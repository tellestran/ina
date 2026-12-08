//! Every change of a worktree in one scroll: what isn't committed, or all of a branch.

use std::path::Path;
use std::process::Stdio;

use rune::Tx;
use rune_kit::diff::{DiffMode, DiffState, FileDiff, parse};

use crate::app::{App, EditorTab, Msg};
use crate::comments::Comments;
use crate::git;

#[derive(Clone, Debug, PartialEq)]
pub enum Against {
    Head,
    /// What a branch has that it hasn't, since the two parted: `None` is the main branch,
    /// and this worktree with what isn't committed.
    Branch { base: Option<String>, target: Option<String> },
    /// One commit, and what to say of it.
    Commit(String, String),
}

/// The open review for a worktree.
pub struct Review {
    pub against: Against,
    pub diff: Option<DiffState>,
    /// What it is compared with, and anything to know about it.
    pub said: String,
    seq: u64,
    /// The branches there are to compare, and the one compared with.
    pub branches: Vec<String>,
    pub base: String,
    pub comments: Comments,
}

impl Review {
    pub fn new(against: Against) -> Review {
        Review { against, diff: None, said: String::new(), seq: 0, branches: Vec::new(), base: String::new(), comments: Comments::default() }
    }

    /// Puts the comments back on the lines they are about.
    pub fn reannotate(&mut self) {
        if let Some(d) = &mut self.diff {
            self.comments.annotate(d);
        }
    }
}

impl Against {
    /// This worktree since it left the main branch.
    pub const BRANCH: Against = Against::Branch { base: None, target: None };

    pub fn kind(&self) -> Kind {
        match self {
            Against::Head => Kind::Uncommitted,
            Against::Branch { .. } => Kind::Branch,
            Against::Commit(..) => Kind::Commit,
        }
    }
}

/// The kinds of review, each with its own tab, in the order the tabs are in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Uncommitted,
    Branch,
    Commit,
}

impl Kind {
    /// Its tab's key.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Uncommitted => "tab-uncommitted",
            Kind::Branch => "tab-branch",
            Kind::Commit => "tab-commit",
        }
    }
}

impl Review {
    pub fn kind(&self) -> Kind {
        self.against.kind()
    }
}

#[derive(Default)]
pub struct Patch {
    text: String,
    untracked: Vec<(String, String)>,
    said: String,
    branches: Vec<String>,
    base: String,
}

const MAX_PATCH: usize = 6 << 20;
const MAX_NEW: usize = 256 << 10;

fn run(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = git::git(root).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// The commit two parted at.
fn merge_base(root: &Path, a: &str, b: &str) -> Option<String> {
    let base = String::from_utf8(run(root, &["merge-base", a, b])?).ok()?.trim().to_owned();
    (!base.is_empty()).then_some(base)
}

/// The main branch's name and the commit `head` left it at.
fn fork(root: &Path, head: &str) -> Option<(String, String)> {
    ["origin/HEAD", "main", "master", "origin/main", "origin/master"].iter().find_map(|name| {
        let base = merge_base(root, head, name)?;
        let shown = run(root, &["rev-parse", "--abbrev-ref", name]).and_then(|o| String::from_utf8(o).ok()).map_or((*name).to_owned(), |s| s.trim().to_owned());
        Some((shown, base))
    })
}

/// The local branches, then the remote ones.
fn branches(root: &Path) -> Vec<String> {
    let out = run(root, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes"]).unwrap_or_default();
    String::from_utf8_lossy(&out).lines()
        .filter_map(|r| r.strip_prefix("refs/heads/").or_else(|| r.strip_prefix("refs/remotes/")))
        .filter(|r| !r.ends_with("/HEAD")).map(str::to_owned).collect()
}

pub fn load(root: &Path, against: &Against) -> Patch {
    if let Against::Commit(id, said) = against {
        let bytes = git::bounded(root, &["show", "--format=", "--no-color", "--no-ext-diff", "--no-textconv", "-M", "-m", "--first-parent", id, "--"], MAX_PATCH).unwrap_or_default();
        let mut p = Patch { text: String::from_utf8_lossy(&bytes).into_owned(), said: said.clone(), ..Patch::default() };
        p.cut();
        return p;
    }
    let (mut list, mut shown) = (Vec::new(), String::new());
    let (base, said) = match against {
        Against::Commit(..) | Against::Head => ("HEAD".to_owned(), "Not committed".to_owned()),
        Against::Branch { base, target } => {
            list = branches(root);
            let head = target.as_deref().unwrap_or("HEAD");
            let found = match base {
                Some(b) => merge_base(root, head, b).map(|m| (b.clone(), m)),
                None => fork(root, head),
            };
            let Some((name, at)) = found else {
                let said = match base {
                    Some(b) => format!("{b} and {} have nothing in common", target.as_deref().unwrap_or("this worktree")),
                    None => "There is no main branch to compare with".into(),
                };
                return Patch { said, branches: list, base: base.clone().unwrap_or_default(), ..Patch::default() };
            };
            shown.clone_from(&name);
            (at, target.as_ref().map_or_else(|| format!("Since {name}"), |t| format!("{t} since {name}")))
        }
    };
    let target = match against { Against::Branch { target: Some(t), .. } => Some(t.as_str()), _ => None };
    // Nothing a repository configures may run to make the patch.
    let mut args = vec!["diff", "--no-color", "--no-ext-diff", "--no-textconv", "-M", &base];
    args.extend(target);
    args.push("--");
    // A repository with no commit yet has no HEAD: everything in it is new.
    let bytes = git::bounded(root, &args, MAX_PATCH).or_else(|| git::bounded(root, &["diff", "--cached", "--no-color", "--no-ext-diff", "--no-textconv"], MAX_PATCH)).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if target.is_some() {
        // Another branch: what isn't committed here isn't part of it.
        let mut p = Patch { text, said, branches: list, base: shown, ..Patch::default() };
        p.cut();
        return p;
    }
    let mut room = MAX_PATCH;
    let new = git::changes(root).files.into_iter().filter(|f| f.1 == git::Status::Untracked).filter_map(|(rel, _)| {
        let path = root.join(&rel);
        let m = std::fs::symlink_metadata(&path).ok()?;
        if !m.is_file() || m.len() as usize > MAX_NEW.min(room) {
            return None;
        }
        let bytes = std::fs::read(path).ok().filter(|b| !b.contains(&0))?;
        room -= bytes.len().min(room);
        Some((rel, String::from_utf8_lossy(&bytes).into_owned()))
    }).take(500).collect();
    let mut p = Patch { text, untracked: new, said, branches: list, base: shown };
    p.cut();
    p
}

impl Patch {
    /// Keeps to what can be shown, in whole files.
    fn cut(&mut self) {
        if self.text.len() > MAX_PATCH {
            let end = self.text.floor_char_boundary(MAX_PATCH);
            self.text.truncate(self.text[..end].rfind("\ndiff --git ").map_or(0, |n| n + 1));
            self.said += ", cut short: there is more than can be shown";
        }
    }

    /// On the UI thread: a `FileDiff` can't come from another.
    pub fn files(&self) -> Vec<FileDiff> {
        let mut files = parse(&self.text);
        files.extend(self.untracked.iter().map(|(rel, text)| FileDiff::between(None, Some(rel.clone()), "", text)));
        files.sort_by(|a, b| a.path().cmp(b.path()));
        files
    }
}

impl App {
    /// Opens the review of its kind, or shows it something else.
    pub fn open_review(&mut self, against: Against, tx: &mut Tx) {
        let kind = against.kind();
        let Some(w) = self.ws_mut() else { return };
        let fresh = |old: Option<&mut Review>| {
            let mut r = Review::new(against.clone());
            if let Some(old) = old {
                // Kept for the pickers until the new list comes, and what was said kept too.
                (r.branches, r.base) = (old.branches.clone(), old.base.clone());
                r.comments = std::mem::take(&mut old.comments);
            }
            r
        };
        match w.reviews.iter().position(|r| r.kind() == kind) {
            Some(i) if w.reviews[i].against == against => {}
            Some(i) => {
                w.reviews[i] = fresh(Some(&mut w.reviews[i]));
                self.load_review(kind);
            }
            None => {
                w.reviews.push(fresh(None));
                w.reviews.sort_by_key(Review::kind);
                self.load_review(kind);
            }
        }
        self.select_review(kind, tx);
    }

    pub fn select_review(&mut self, kind: Kind, tx: &mut Tx) {
        self.show_editor(EditorTab::Review(kind));
        tx.blur();
        tx.scroll_into_view(kind.key());
    }

    pub fn close_review(&mut self, kind: Kind) {
        if let Some(w) = self.ws_mut() {
            w.reviews.retain(|r| r.kind() != kind);
        }
        if self.editor_tab == EditorTab::Review(kind) {
            self.after_close_editor();
        }
    }

    /// The review on screen.
    pub fn shown_review(&self) -> Option<&Review> {
        let EditorTab::Review(kind) = self.editor_tab else { return None };
        self.ws()?.review(kind)
    }

    /// Reads every open review again.
    pub fn load_reviews(&mut self) {
        let kinds: Vec<Kind> = self.ws().map(|w| w.reviews.iter().map(Review::kind).collect()).unwrap_or_default();
        kinds.into_iter().for_each(|k| self.load_review(k));
    }

    pub fn load_review(&mut self, kind: Kind) {
        if self.ws().is_none_or(|w| w.review(kind).is_none()) {
            return;
        }
        self.next += 1;
        let seq = self.next;
        let Some(w) = self.ws_mut() else { return };
        let root = w.root().clone();
        let Some(r) = w.reviews.iter_mut().find(|r| r.kind() == kind) else { return };
        r.seq = seq;
        let against = r.against.clone();
        self.task(move || Msg::Reviewed { seq, patch: Box::new(load(&root, &against)) });
    }

    pub fn reviewed(&mut self, seq: u64, patch: &Patch) -> bool {
        let split = self.split;
        let Some(r) = self.spaces.iter_mut().flat_map(|w| &mut w.reviews).find(|r| r.seq == seq) else { return false };
        let files = patch.files();
        r.said = format!("{}, {} file{}", patch.said, files.len(), if files.len() == 1 { "" } else { "s" });
        if matches!(r.against, Against::Branch { .. }) {
            (r.branches, r.base) = (patch.branches.clone(), patch.base.clone());
        }
        match &mut r.diff {
            // The same view, so it stays where it was scrolled to.
            Some(d) => d.set_files(files),
            None => r.diff = Some(DiffState::new(files)),
        }
        if let Some(d) = &mut r.diff {
            d.set_mode(if split { DiffMode::Split } else { DiffMode::Unified });
        }
        r.reannotate();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::{repo, sh};

    #[test]
    fn a_branch_and_what_is_not_committed() {
        let d = repo("review");
        // Before the first commit, what is staged shows.
        sh(&d, "echo a > a; git add a");
        assert_eq!(load(&d, &Against::Head).files().len(), 1);
        sh(&d, "echo b > b; git add -A; git commit -qm x; git checkout -qb feat; echo more >> a; git commit -qam y; echo edit >> b; echo new > 'n w'; printf 'a\\0' > bin
            git config diff.external 'touch ran'; echo '* diff=x' > .git/info/attributes; git config diff.x.textconv 'touch ran;'");
        let paths = |p: &Patch| p.files().iter().map(|f| f.path().to_owned()).collect::<Vec<_>>();
        let head = load(&d, &Against::Head);
        assert_eq!(paths(&head), ["b", "n w"]);
        let branch = load(&d, &Against::BRANCH);
        assert_eq!(paths(&branch), ["a", "b", "n w"]);
        assert_eq!((&*branch.said, &*branch.base, &branch.branches[..]), ("Since main", "main", &["feat".to_owned(), "main".to_owned()][..]));
        // Another branch, from either side: only what is committed.
        let feat = load(&d, &Against::Branch { base: Some("main".into()), target: Some("feat".into()) });
        assert_eq!((paths(&feat), &*feat.said), (vec!["a".to_owned()], "feat since main"));
        assert!(paths(&load(&d, &Against::Branch { base: Some("feat".into()), target: Some("main".into()) })).is_empty());
        let last = git::log(&d, 1).remove(0);
        let commit = load(&d, &Against::Commit(last.id, "y".into()));
        assert_eq!((paths(&commit), &*commit.said), (vec!["a".to_owned()], "y"));
        assert!(!d.join("ran").exists(), "nothing the repository configures runs");
        std::fs::remove_dir_all(d).unwrap();
    }
}
