//! One worktree: its tree, changes, open files and terminals.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ina_plugin::LanguageServer;
use rune_kit::{TreeModel, natural_cmp};

use crate::doc::Doc;
use crate::git::{Changes, Commit, Status, Worktree};
use crate::lsp::Client;
use crate::paths::Shown;
use crate::review::{Kind, Review};
use crate::terminal::Terminal;

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub dir: bool,
}

pub type Listing = BTreeMap<String, Vec<Node>>;

/// A language server in a worktree.
pub struct Server {
    pub kind: Arc<dyn LanguageServer>,
    /// Tells this server's messages from those of one it replaced.
    pub generation: u64,
    pub state: ServerState,
}

pub enum ServerState {
    Finding,
    Running { client: Box<Client>, label: String },
    Failed(String),
}

impl Server {
    pub fn client(&mut self) -> Option<&mut Client> {
        match &mut self.state {
            ServerState::Running { client, .. } => Some(client),
            _ => None,
        }
    }
}

pub struct Workspace {
    pub tree: Worktree,
    pub files: TreeModel<Node>,
    pub open_dirs: HashSet<String>,
    pub changes: Changes,
    pub commits: Vec<Commit>,
    pub commit_message: rune::TextEdit,
    pub git_busy: bool,
    pub listed: bool,
    pub docs: Vec<Doc>,
    pub doc: usize,
    /// At most one of each kind, in their order.
    pub reviews: Vec<Review>,
    pub terms: Vec<Terminal>,
    pub term: usize,
    pub servers: Vec<Server>,
    pub used: u64,
    /// A scan is running, and what to look at again after it.
    pub scanning: bool,
    pub rescan: Need,
    /// Out of sight, its changes are looked at again no sooner than this, and whether they're due.
    pub quiet: f64,
    pub stale: bool,
    /// Editor tabs by when they were last on, latest first.
    pub recent_tabs: Vec<TabRef>,
    /// The changes' rows.
    /// The changes not staged, and those that are, each as a list or in their folders.
    pub changes_shown: Shown,
    pub staged_shown: Shown,
}

/// An editor tab, by what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabRef {
    Doc(String),
    Review(Kind),
    Settings,
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") }
}

pub fn list(root: &Path, dir: &str) -> Vec<Node> {
    let mut out: Vec<Node> = std::fs::read_dir(root.join(dir)).into_iter().flatten().flatten()
        .filter(|e| e.file_name() != ".git" && e.file_name() != ".DS_Store")
        // A linked folder is listed as a file, so a link to a parent can't nest for ever.
        .map(|e| Node { name: e.file_name().to_string_lossy().into_owned(), dir: e.file_type().is_ok_and(|t| t.is_dir()) })
        .collect();
    out.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| natural_cmp(&a.name, &b.name)));
    out
}

/// Read only the route to a file, stopping at links and non-directory entries.
pub fn ancestors(root: &Path, rel: &str) -> Listing {
    let mut listing = Listing::new();
    for (i, _) in rel.match_indices('/') {
        let dir = &rel[..i];
        if !std::fs::symlink_metadata(root.join(dir)).is_ok_and(|m| m.is_dir()) {
            break;
        }
        listing.insert(dir.to_owned(), list(root, dir));
    }
    listing
}

/// The folders that show: the root and every open one still there.
pub fn scan(root: &Path, open: &HashSet<String>) -> Listing {
    let mut out = Listing::new();
    out.insert(String::new(), list(root, ""));
    for d in open {
        // Not through a link: the tree lists those as files.
        if std::fs::symlink_metadata(root.join(d)).is_ok_and(|m| m.is_dir()) {
            out.insert(d.clone(), list(root, d));
        }
    }
    out
}

/// What a scan looks at: the folders shown, `git status`, and the commits and worktrees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Need {
    pub list: bool,
    pub status: bool,
    pub history: bool,
}

impl Need {
    pub const NONE: Need = Need { list: false, status: false, history: false };
    pub const ALL: Need = Need { list: true, status: true, history: true };
    pub const STATUS: Need = Need { list: false, status: true, history: false };

    pub fn any(self) -> bool { self.list || self.status || self.history }
}

impl std::ops::BitOrAssign for Need {
    fn bitor_assign(&mut self, o: Need) {
        self.list |= o.list;
        self.status |= o.status;
        self.history |= o.history;
    }
}

impl Workspace {
    /// Whether the folder `dir` is listed in the tree, so a change in it shows there.
    pub fn shows(&self, dir: &str) -> bool { dir.is_empty() || self.open_dirs.contains(dir) }

    pub fn new(tree: Worktree) -> Workspace {
        Workspace {
            tree, files: TreeModel::new().key("files"), open_dirs: HashSet::new(), changes: Changes::default(), commits: Vec::new(), commit_message: rune::TextEdit::new(""), git_busy: false, listed: false,
            docs: Vec::new(), doc: 0, reviews: Vec::new(), terms: Vec::new(), term: 0, servers: Vec::new(), used: 0, scanning: false, rescan: Need::NONE, quiet: 0.0, stale: false,
            recent_tabs: Vec::new(), changes_shown: Shown::default(), staged_shown: Shown::default(),
        }
    }

    /// Puts back the files that were open, without reading any.
    pub fn restore(&mut self, (files, at): &(Vec<String>, usize)) {
        self.docs = files.iter().filter(|f| self.tree.path.join(f).is_file()).map(|f| Doc::new(&self.tree.path, f, false)).collect();
        self.doc = (*at).min(self.docs.len().saturating_sub(1));
    }

    /// Opens the folders above a file and selects it.
    pub fn follow(&mut self, rel: &str, listing: &Listing, tx: &mut rune::Tx) {
        if !self.listed || rel.starts_with('/') {
            return;
        }
        for (i, _) in rel.match_indices('/') {
            let dir = &rel[..i];
            if !self.files.get(dir).is_some_and(|n| n.dir) {
                return;
            }
            if !self.files.has_children(dir) {
                self.fill(dir, listing);
            }
            self.open_dirs.insert(dir.to_owned());
            self.files.set_expanded(dir, true);
        }
        if self.files.contains(rel) {
            self.files.reveal(rel, tx);
        }
    }

    /// Lays out the changes again, as a list or in their folders.
    pub fn show_changes(&mut self, tree: bool) {
        self.changes_shown.set(self.changes.unstaged.keys().map(|p| (p.as_str(), 0..0)), tree);
        self.staged_shown.set(self.changes.staged.keys().map(|p| (p.as_str(), 0..0)), tree);
    }

    pub fn review(&self, kind: Kind) -> Option<&Review> {
        self.reviews.iter().find(|r| r.kind() == kind)
    }

    pub fn root(&self) -> &PathBuf {
        &self.tree.path
    }

    pub fn current(&self) -> Option<&Doc> {
        self.docs.get(self.doc)
    }

    pub fn current_mut(&mut self) -> Option<&mut Doc> {
        self.docs.get_mut(self.doc)
    }

    pub fn status(&self, id: &str, dir: bool) -> Option<Status> {
        if dir { self.changes.folders.get(id).copied() } else { self.changes.files.get(id).copied() }
    }

    pub fn ignored(&self, id: &str) -> bool {
        let mut p = id;
        loop {
            if self.changes.ignored.contains(p) {
                return true;
            }
            match p.rsplit_once('/') {
                Some((up, _)) => p = up,
                None => return false,
            }
        }
    }

    fn fill(&mut self, dir: &str, listing: &Listing) {
        let Some(nodes) = listing.get(dir) else { return };
        for n in nodes {
            let id = join(dir, &n.name);
            let parent = (!dir.is_empty()).then_some(dir);
            if n.dir {
                self.files.insert_branch(parent, id.clone(), n.clone());
                if self.open_dirs.contains(&id) && listing.contains_key(&id) {
                    self.files.set_expanded(&id, true);
                    self.fill(&id, listing);
                }
            } else {
                self.files.insert(parent, id, n.clone());
            }
        }
    }

    /// Shows a scan's folders, keeping the selection.
    pub fn relist(&mut self, listing: &Listing) {
        let selected = self.files.cursor().map(str::to_owned);
        self.files = TreeModel::new().key("files");
        // Opened after the scan started: list it now rather than close it.
        let missing: Vec<String> = self.open_dirs.iter().filter(|d| !listing.contains_key(*d)).cloned().collect();
        if missing.is_empty() {
            self.fill("", listing);
        } else {
            let mut full = listing.clone();
            full.extend(scan(&self.tree.path.clone(), &missing.into_iter().collect()));
            self.open_dirs.retain(|d| full.contains_key(d));
            self.fill("", &full);
        }
        if let Some(id) = selected.filter(|id| self.files.contains(id)) {
            self.files.select(&id);
        }
        self.listed = true;
    }

    pub fn toggled(&mut self, id: &str, open: bool) {
        if !open {
            self.open_dirs.remove(id);
            return;
        }
        self.open_dirs.insert(id.to_owned());
        if !self.files.has_children(id) {
            let root = self.tree.path.clone();
            let listing = Listing::from([(id.to_owned(), list(&root, id))]);
            self.fill(id, &listing);
        }
    }

    /// The servers for a file, started or not.
    pub fn servers_of<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a Server> {
        self.servers.iter().filter(move |s| s.kind.language(path).is_some())
    }

    pub fn forget(&mut self, path: &Path) {
        for c in self.servers.iter_mut().filter_map(Server::client) {
            c.close(path);
        }
    }

    pub fn busy_terms(&self) -> usize {
        self.terms.iter().filter(|t| t.busy()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::{repo, sh};

    #[test]
    fn the_tree_loads_lazily_and_survives_a_rescan() {
        let d = repo("tree");
        sh(&d, "mkdir -p b/c; touch a10 a9 b/x b/c/y; ln -s . loop");
        let mut w = Workspace::new(Worktree { path: d.clone(), label: "main".into(), main: d.clone() });
        w.relist(&scan(&d, &w.open_dirs));
        let shown = |w: &Workspace| (0..w.files.visible_len()).filter_map(|i| w.files.visible_id(i).map(str::to_owned)).collect::<Vec<_>>();
        assert_eq!(shown(&w), ["b", "a9", "a10", "loop"]);
        w.toggled("b", true);
        w.files.set_expanded("b", true);
        w.files.select("b/x");
        sh(&d, "touch b/new; rm a9");
        w.relist(&scan(&d, &w.open_dirs));
        assert_eq!(shown(&w), ["b", "b/c", "b/new", "b/x", "a10", "loop"]);
        assert!(w.files.is_selected("b/x"));
        sh(&d, "rm -r b");
        w.relist(&scan(&d, &w.open_dirs));
        assert_eq!(shown(&w), ["a10", "loop"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
