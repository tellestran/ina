//! The app's state, and what happens to it.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use ina_plugin::{LanguageServer, Launch, Plugin, Project, Registry, Tool};
use notify::{RecursiveMode, Watcher};
use rune_kit::diff::DiffMode;
use rune::{FileDialogOptions, Ime, KeyEvent, Tx, Waker};

use crate::config::{self, Saved};
use crate::doc::{self, Doc, Loaded};
use crate::nav::{Ask, History, Search};
use crate::palette::Palette;
use crate::review::{Against, Kind, Patch, Review};
use crate::search::{Find, Found};
use crate::git::{self, Changes, Status, Worktree};
use crate::lsp::{self, Client, Outcome};
use crate::settings::File;
use crate::settings::keymap::{Action, Keymap, When};
use crate::settings::schema::Config;
use crate::settings::view::Settings;
use crate::terminal::{self, Terminal};
use crate::theme::{self, Theme};
use crate::plugins;
use crate::updates::{self, Update};
use crate::workspace::{self, Listing, Need, Server, ServerState, TabRef, Workspace};

pub enum Msg {
    Switched(git::SwitchResult),
    LocalBranches { root: PathBuf, result: Result<Vec<String>, String> },
    TreePath { root: PathBuf, rel: String, listing: Listing },
    Project { root: PathBuf, trees: Vec<Worktree>, activate: Option<PathBuf> },
    /// What a scan looked at again, as its [`Need`] asked.
    Scanned { root: PathBuf, listing: Option<Listing>, changes: Option<Changes>, commits: Option<Vec<git::Commit>>, trees: Option<Vec<Worktree>> },
    Blamed { path: PathBuf, blame: git::Blame },
    /// What a commit changed, for a card at line `line` of `path`.
    Change { path: PathBuf, line: usize, id: String, text: Option<String> },
    Loaded { path: PathBuf, content: Box<Loaded> },
    Saved { path: PathBuf, text: Arc<String>, result: crate::save::SaveResult },
    Coloured { path: PathBuf, version: u64, tokens: Vec<(std::ops::Range<u32>, rune_kit::syntax::Syntax)>, hunks: Option<Vec<crate::marks::Hunk>>, widest: usize },
    Found { root: PathBuf, generation: u64, launch: Result<Launch, String>, path: OsString },
    Lsp { root: PathBuf, generation: u64, event: lsp::Event },
    /// A commit, push or pull; a commit carries its message, to clear it if it wasn't changed meanwhile.
    GitFinished { root: PathBuf, what: &'static str, message: Option<String>, result: Result<(), String> },
    StageFinished { root: PathBuf, stage: bool, result: Result<(), String> },
    Disk(Vec<PathBuf>),
    Note(String),
    UpdateChecked(Update),
    Reviewed { seq: u64, patch: Box<Patch> },
    ReviewWritten { root: PathBuf, kind: Kind, path: PathBuf, error: Option<String> },
    Files { root: PathBuf, files: Vec<String> },
    Searched { seq: u64, title: String, results: Vec<Found>, more: bool },
    /// The plugins that are on and can install something they lack, with what it is.
    /// Answers the check numbered so.
    Missing(u64, Vec<(&'static str, String)>),
    Installed { plugin: &'static str, result: Result<(), String> },
    /// Where the `ina` command stands, after looking or after a change, which failed if `error`.
    Shell { place: crate::shell::Place, status: crate::shell::Status, on_path: bool, error: Option<String> },
    /// A file or folder was made, renamed or trashed.
    Fs { root: PathBuf, result: Result<crate::files::Done, String> },
}

/// The `ina` command in a shell, as the settings show it.
#[derive(Default)]
pub struct ShellCommand {
    /// None until looked at.
    pub status: Option<crate::shell::Status>,
    pub place: Option<crate::shell::Place>,
    /// A new shell finds the link's folder.
    pub on_path: bool,
    pub busy: bool,
    pub error: Option<String>,
}

/// What a plugin that is on can install and hasn't.
pub struct Missing {
    /// What installing does, with where from and how big.
    pub about: String,
    pub installing: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SidebarTab {
    Files,
    Changes,
    Search,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditorTab {
    File,
    Review(Kind),
    Settings,
}

pub struct Hover {
    pub path: PathBuf,
    pub line: usize,
    pub byte: usize,
    pub at: Spot,
    due: f64,
    /// The servers asked, each with its question's id.
    asked: Option<Vec<(u64, u64)>>,
    pub text: Option<String>,
    /// The pointer is in the card, which then stays.
    inside: bool,
    /// When the card goes, the pointer having left what it's for.
    leave: Option<f64>,
    /// Where the pointer went from there.
    next: Option<(usize, usize, Spot)>,
    /// The card is for this commit, shown at the end of the line, rather than for the code.
    pub commit: Option<String>,
}

/// Where a card goes.
#[derive(Clone, Copy, Default)]
pub struct Spot {
    pub x: f32,
    /// The line's top and bottom, in the window.
    pub top: f32,
    pub bottom: f32,
    /// The card is over the line rather than under it.
    pub above: bool,
    pub room: f32,
}

/// How long the pointer has to get from a symbol into its card.
const GRACE: f64 = 0.3;

/// A path has at most one read in flight and one pending refresh. The flag
/// records whether the running read still represents the latest request.
#[derive(Default)]
struct LoadQueue {
    running: HashMap<PathBuf, bool>,
    pending: VecDeque<PathBuf>,
}

impl LoadQueue {
    fn request(&mut self, path: PathBuf, foreground: bool) {
        if let Some(current) = self.running.get_mut(&path) {
            *current = false;
        }
        if foreground {
            self.pending.retain(|p| p != &path);
            self.pending.push_front(path);
        } else if !self.pending.contains(&path) {
            self.pending.push_back(path);
        }
    }

    fn forget(&mut self, path: &Path) {
        self.pending.retain(|p| p != path);
        if let Some(current) = self.running.get_mut(path) {
            *current = false;
        }
    }

    fn next(&mut self) -> Option<PathBuf> {
        const MAX_READS: usize = 4;
        if self.running.len() >= MAX_READS { return None }
        let index = self.pending.iter().position(|p| !self.running.contains_key(p))?;
        let path = self.pending.remove(index)?;
        self.running.insert(path.clone(), true);
        Some(path)
    }
}

pub struct App {
    pub cfg: Config,
    pub saved: Saved,
    pub theme: Rc<Theme>,
    /// The theme shown instead of the settings', while one is being chosen.
    pub preview: Option<String>,
    /// Changes with the theme and fonts.
    pub look: u64,
    pub mono: rune::Family,
    pub spaces: Vec<Workspace>,
    pub active: usize,
    pub tab: SidebarTab,
    pub hover: Option<Hover>,
    pub note: Option<(String, f64)>,
    pub switching: Option<crate::switching::Switch>,
    pub update: Option<Update>,
    checking_update: bool,
    sparkle: Option<updates::Sparkle>,
    pub scale: f32,
    /// The terminal the keyboard is in.
    pub term_focused: Option<u64>,
    /// The terminal pane's size, as last laid out: all of a group's.
    pub pane: Option<(f32, f32)>,
    /// Closing this again goes ahead although something runs in it: a terminal, or (0) the app.
    confirm: Option<(u64, f64)>,
    waker: Option<Waker>,
    send: Sender<Msg>,
    recv: Receiver<Msg>,
    watcher: Option<notify::RecommendedWatcher>,
    watched: Vec<PathBuf>,
    /// Worktrees to scan when the disk settles.
    dirty: Option<f64>,
    dirty_paths: Vec<PathBuf>,
    dirty_config: bool,
    loads: LoadQueue,
    pub next: u64,
    clock: f64,
    /// The terminals on screen, and their screens' generations.
    screen: Vec<(u64, u64)>,
    generation: u64,
    /// The file that has the caret, or last had it.
    pub careted: Option<PathBuf>,
    /// A file was just opened, and takes the caret from wherever the keyboard is.
    pub take_caret: bool,
    pub code_focused: bool,
    /// Every plugin there is.
    pub available: Vec<Box<dyn Plugin>>,
    on: BTreeSet<String>,
    /// What the ones that are on add.
    pub registry: Registry,
    /// What they could install and haven't, by plugin.
    pub missing: BTreeMap<&'static str, Missing>,
    pub shell: ShellCommand,
    /// The last check for it: an older one's answer may predate an install.
    checked: u64,
    pub file: File,
    pub keys: Keymap,
    pub settings: Option<Settings>,
    // Unmounting a review can deliver a final hover or visibility event after it closes.
    pub detached_diff: rune_kit::diff::DiffState,
    /// Typed into when the comment it was for is gone.
    pub detached_edit: rune::TextEdit,
    pub editor_tab: EditorTab,
    /// The worktree, kind and place of the tab last brought in sight, and how many there were.
    tab_shown: (usize, EditorTab, usize, usize),
    pub palette: Option<Palette>,
    pub find: Option<Find>,
    pub search: Search,
    pub history: History,
    /// What was asked of a server: its generation, the question's id and kind, the word, and whether it counts in UTF-8.
    pub asked: Option<(u64, u64, Ask, String, bool)>,
    /// The place in the code the pointer is at.
    pub pointer: Option<(usize, usize)>,
    /// The symbol the pointer is on while ⌘ is held: its line, and where in it.
    pub link: Option<(usize, std::ops::Range<usize>)>,
    pub zoom: f32,
    pub split: bool,
    /// How tall the welcome screen is, as last laid out.
    pub welcome_height: f32,
    pub blame: bool,
    /// The file whose lines are being looked up.
    blaming: Option<PathBuf>,
    /// Reveal the current file once the Files panel is visible and listed.
    pub follow: bool,
    /// A project being dragged in the sidebar, and how far, once past a click.
    pub lift: Option<(PathBuf, f32)>,
    /// A modifier is down, as of the last key or change of modifiers.
    held: bool,
    /// Going through tabs by recent use while a modifier is held: the order when it began, and how far along.
    cycling: Option<(Vec<TabRef>, usize)>,
    /// When to write down where the window went, once it stops moving.
    save_frame: Option<f64>,
}

const SETTLE: f64 = 0.15;
/// How often a worktree out of sight looks at its changes again while they change.
const BACKGROUND: f64 = 2.0;

impl App {
    pub fn new() -> App {
        let available = plugins::built_in();
        let file = plugins::settings(&available);
        let cfg = file.schema.config(&file.values);
        let (theme, _) = theme::load(&cfg.theme, &config::dir().join("themes"));
        let (send, recv) = mpsc::channel();
        let keys = Keymap::resolve(&file.values).0;
        App {
            mono: family(&cfg.font_family), cfg, saved: config::load_state(), theme: Rc::new(theme), preview: None, link: None, look: 1, spaces: Vec::new(), active: 0,
            tab: SidebarTab::Files, hover: None, note: None, scale: 2.0, term_focused: None, pane: None, confirm: None, waker: None, send, recv, watcher: None,
            switching: None, update: None, checking_update: false,
            sparkle: None,
            watched: Vec::new(), dirty: None, dirty_paths: Vec::new(), dirty_config: false, loads: LoadQueue::default(), next: 1, clock: 0.0, screen: Vec::new(), generation: 0,
            available, on: BTreeSet::new(), registry: Registry::default(), missing: BTreeMap::new(), shell: ShellCommand::default(), checked: 0, file, keys, settings: None, palette: None, find: None, search: Search::default(), history: History::default(), asked: None, pointer: None, careted: None, take_caret: false, code_focused: false,
            detached_diff: rune_kit::diff::DiffState::new(Vec::new()),
            detached_edit: rune::TextEdit::new(""),
            editor_tab: EditorTab::File, tab_shown: (0, EditorTab::File, 0, 0), zoom: 0.0, split: false, welcome_height: 0.0, blame: false, blaming: None, follow: false, lift: None,
            held: false, cycling: None, save_frame: None,
        }
    }

    /// `args` are folders to open; with none, the projects of last time.
    pub fn start(&mut self, waker: Waker, args: &[PathBuf]) {
        self.waker = Some(waker.clone());
        // The plugins there are may have changed since `new`.
        self.file = plugins::settings(&self.available);
        self.cfg = self.file.schema.config(&self.file.values);
        self.on = plugins::enabled(&self.cfg);
        self.registry = plugins::load(&self.available, &self.on);
        self.check_tools();
        let send = self.send.clone();
        self.watcher = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            let Ok(e) = e else { return };
            if e.kind.is_access() {
                return;
            }
            let paths: Vec<PathBuf> = e.paths.into_iter().filter(|p| interesting(p)).collect();
            if !paths.is_empty() && send.send(Msg::Disk(paths)).is_ok() {
                waker();
            }
        }).ok();
        std::fs::create_dir_all(config::dir().join("themes")).ok();
        if let Ok(dir) = config::dir().canonicalize() {
            self.watch(dir);
        }
        let active = self.saved.active.clone();
        for p in self.saved.projects.clone() {
            self.open_project(p, active.clone());
        }
        for a in args {
            self.open_project(a.clone(), Some(a.clone()));
        }
    }

    fn watch(&mut self, path: PathBuf) {
        if !self.watched.contains(&path)
            && let Some(w) = &mut self.watcher
            && w.watch(&path, RecursiveMode::Recursive).is_ok()
        {
            self.watched.push(path);
        }
    }

    /// Runs `f` on its own thread; its message comes back in [`App::poll`].
    pub fn task(&self, f: impl FnOnce() -> Msg + Send + 'static) {
        let (send, waker) = (self.send.clone(), self.waker.clone());
        std::thread::spawn(move || {
            if send.send(f()).is_ok()
                && let Some(w) = waker
            {
                w();
            }
        });
    }

    pub fn check_for_updates(&mut self) {
        if updates::Sparkle::check(&mut self.sparkle) {
            return;
        }
        self.update = Some(Update::Checking);
        if !self.checking_update {
            self.checking_update = true;
            self.task(|| Msg::UpdateChecked(updates::check()));
        }
    }

    fn tools(&self, plugin: Option<&str>) -> Vec<(&'static str, Arc<dyn Tool>)> {
        self.registry.all::<dyn Tool>().filter(|t| plugin.is_none_or(|p| p == t.0)).collect()
    }

    /// Finds, off the UI thread, what the plugins that are on could install and haven't.
    fn check_tools(&mut self) {
        let tools = self.tools(None);
        self.missing.retain(|p, m| m.installing && tools.iter().any(|t| t.0 == *p));
        self.checked += 1;
        let check = self.checked;
        if !tools.is_empty() {
            self.task(move || Msg::Missing(check, tools.iter().filter(|(p, t)| !t.installed(&plugins::home(p))).map(|(p, t)| (*p, t.describe())).collect()));
        }
    }

    /// Installs what `plugin` lacks, as asked for in the settings.
    pub fn install(&mut self, plugin: &'static str) {
        let Some(m) = self.missing.get_mut(plugin).filter(|m| !m.installing) else { return };
        (m.installing, m.error) = (true, None);
        let tools = self.tools(Some(plugin));
        self.task(move || {
            let home = plugins::home(plugin);
            let result = tools.iter().filter(|t| !t.1.installed(&home)).try_for_each(|t| t.1.install(&home));
            Msg::Installed { plugin, result }
        });
    }

    /// Looks at the `ina` command, or installs or removes it, then says where it stands.
    pub fn shell_command(&mut self, change: Option<bool>) {
        if self.shell.busy {
            return;
        }
        (self.shell.busy, self.shell.error) = (true, None);
        self.task(move || {
            use crate::shell;
            let place = shell::place();
            let error = match change {
                Some(true) => shell::install(&place).err(),
                Some(false) => shell::remove(&place).err(),
                None => None,
            };
            let status = shell::status(&place);
            let on_path = status == shell::Status::Installed && place.link.parent().is_some_and(shell::on_path);
            Msg::Shell { place, status, on_path, error }
        });
    }

    pub fn say(&mut self, s: impl Into<String>) {
        self.note = Some((s.into(), self.clock + 5.0));
    }

    pub fn open_project(&mut self, dir: PathBuf, activate: Option<PathBuf>) {
        self.task(move || {
            let Ok(dir) = dir.canonicalize() else { return Msg::Note(format!("{} isn't there any more", dir.display())) };
            let root = git::root(&dir).unwrap_or(dir);
            let trees = git::worktrees(&root);
            let root = trees.first().map_or(root, |t| t.main.clone());
            let activate = activate.and_then(|a| a.canonicalize().ok());
            Msg::Project { root, trees, activate }
        });
    }

    pub fn close_project(&mut self, main: &Path) {
        let busy: usize = self.spaces.iter().filter(|w| w.tree.main == main).map(Workspace::busy_terms).sum();
        if busy > 0 {
            return self.say(format!("{busy} running in this project's terminals. Close them first"));
        }
        let unsaved = self.spaces.iter().filter(|w| w.tree.main == main).flat_map(|w| &w.docs).filter(|d| d.edit.dirty()).count();
        if unsaved > 0 {
            return self.say(format!("{unsaved} unsaved in this project. Save or close them first"));
        }
        let was = self.ws().map(|w| w.root().clone());
        self.spaces.retain(|w| w.tree.main != main);
        self.saved.projects.retain(|p| p != main);
        self.unwatch_gone();
        self.active = self.spaces.iter().position(|w| Some(w.root()) == was.as_ref()).unwrap_or(0);
        self.activate(self.active);
    }

    /// The worktrees ⌘1 to ⌘9 go to, by their places in `spaces`: those of unfolded projects, top to bottom.
    pub fn numbered(&self) -> impl Iterator<Item = usize> + '_ {
        self.spaces.iter().enumerate().filter(|(_, w)| !self.saved.folded.contains(&w.tree.main)).map(|(i, _)| i)
    }

    /// Puts a project, with its worktrees, at place `to` among the projects.
    pub fn move_project(&mut self, main: &Path, to: usize) {
        let was = self.ws().map(|w| w.root().clone());
        let mut groups: Vec<Vec<Workspace>> = Vec::new();
        for w in std::mem::take(&mut self.spaces) {
            match groups.last_mut() {
                Some(g) if g[0].tree.main == w.tree.main => g.push(w),
                _ => groups.push(vec![w]),
            }
        }
        let Some(from) = groups.iter().position(|g| g[0].tree.main == main) else {
            self.spaces = groups.into_iter().flatten().collect();
            return;
        };
        let g = groups.remove(from);
        groups.insert(to.min(groups.len()), g);
        // The saved order follows, so the next launch shows the same.
        let order: Vec<PathBuf> = groups.iter().map(|g| g[0].tree.main.clone()).collect();
        self.saved.projects.sort_by_key(|p| order.iter().position(|o| o == p).unwrap_or(usize::MAX));
        self.spaces = groups.into_iter().flatten().collect();
        self.active = self.spaces.iter().position(|w| Some(w.root()) == was.as_ref()).unwrap_or(0);
        self.save();
    }

    fn unwatch_gone(&mut self) {
        let roots: Vec<PathBuf> = self.spaces.iter().flat_map(|w| [w.tree.path.clone(), w.tree.main.clone()]).collect();
        let keep = config::dir().canonicalize().unwrap_or_default();
        let Some(w) = &mut self.watcher else { return };
        self.watched.retain(|p| {
            let stays = *p == keep || roots.contains(p);
            if !stays {
                w.unwatch(p).ok();
            }
            stays
        });
    }

    /// Takes what was dropped on the window: folders are projects, files open if they are here.
    pub fn dropped(&mut self, paths: &[PathBuf]) {
        for p in paths {
            let here = self.ws().and_then(|w| p.strip_prefix(w.root()).ok()).map(|r| r.to_string_lossy().into_owned());
            if p.is_dir() {
                self.open_project(p.clone(), Some(p.clone()));
            } else if let Some(rel) = here {
                self.go(&rel, None, false);
            } else {
                self.say("Only files of this worktree can be shown. Drop their folder to open it");
            }
        }
    }

    /// Runs `poll` again soon.
    pub fn wake(&self) {
        if let Some(w) = &self.waker {
            w();
        }
    }

    pub fn code_size(&self) -> f32 {
        (self.cfg.font_size + self.zoom).clamp(6.0, 48.0)
    }

    pub fn ws(&self) -> Option<&Workspace> {
        self.spaces.get(self.active)
    }

    pub fn ws_mut(&mut self) -> Option<&mut Workspace> {
        self.spaces.get_mut(self.active)
    }

    pub fn doc(&self) -> Option<&Doc> {
        if self.editor_tab != EditorTab::File {
            return None;
        }
        self.ws()?.current()
    }

    pub fn term(&self) -> Option<&Terminal> {
        let w = self.ws()?;
        w.terms.get(w.term)
    }

    pub fn term_mut(&mut self) -> Option<&mut Terminal> {
        let w = self.ws_mut()?;
        w.terms.get_mut(w.term)
    }

    pub fn term_by(&self, id: u64) -> Option<&Terminal> {
        self.ws()?.terms.iter().find(|t| t.id == id)
    }

    pub fn term_by_mut(&mut self, id: u64) -> Option<&mut Terminal> {
        self.ws_mut()?.terms.iter_mut().find(|t| t.id == id)
    }

    /// The terminals shown beside the current one, itself included.
    pub fn shown_terms(&self) -> Vec<&Terminal> {
        let Some(group) = self.term().map(|t| t.group) else { return vec![] };
        self.ws().map_or(vec![], |w| w.terms.iter().filter(|t| t.group == group).collect())
    }

    /// Puts the keyboard in the current terminal.
    pub fn focus_term(&self, tx: &mut Tx) {
        match self.term() {
            Some(t) => tx.focus(terminal::key(t.id), false),
            None => tx.blur(),
        }
    }

    /// The same, once it's on screen.
    pub fn focus_term_when_shown(&self, tx: &mut Tx) {
        if let Some(t) = self.term() {
            tx.focus_when_shown(terminal::key(t.id), false);
        }
    }

    /// Shows a worktree. The others keep their terminals and drop their files' contents.
    pub fn activate(&mut self, i: usize) {
        self.hover = None;
        self.confirm = None;
        if self.spaces.get(i).map(Workspace::root) != self.saved.active.as_ref() {
            (self.pointer, self.link, self.asked) = (None, None, None);
            self.search.clear();
            if matches!(self.editor_tab, EditorTab::Review(_)) {
                self.editor_tab = EditorTab::File;
                self.careted = None;
                self.take_caret = true;
            }
        }
        self.next += 1;
        let stamp = self.next;
        for (n, w) in self.spaces.iter_mut().enumerate() {
            if n != i {
                w.docs.iter_mut().for_each(Doc::unload);
                w.terms.iter().for_each(Terminal::rest);
            }
        }
        let Some(w) = self.spaces.get_mut(i) else {
            self.save();
            return;
        };
        w.used = stamp;
        // Its full scan below covers what waited.
        w.stale = false;
        // What was missing may have been installed since.
        w.servers.retain(|s| !matches!(s.state, ServerState::Failed(_)));
        self.active = i;
        let root = w.root().clone();
        self.saved.active = Some(root.clone());
        let main = w.tree.main.clone();
        self.watch(main);
        self.watch(root);
        self.scan(i);
        self.load_current();
        self.load_reviews();
        if self.saved.panel && self.ws().is_some_and(|w| w.terms.is_empty()) {
            self.new_terminal();
        }
        self.start_lsp();
        self.save();
    }

    /// Remembers the files open in this worktree.
    pub fn keep_open(&mut self) {
        let Some(w) = self.ws() else { return };
        let files: Vec<String> = w.docs.iter().filter(|d| !d.preview && !d.rel.starts_with('/')).map(|d| d.rel.clone()).collect();
        let at = w.current().and_then(|d| files.iter().position(|f| *f == d.rel)).unwrap_or(0);
        let root = w.root().clone();
        let open = (files, at);
        if self.saved.open.get(&root) != Some(&open) {
            self.saved.open.insert(root, open);
            self.saved.open.retain(|p, o| !o.0.is_empty() && p.is_dir());
            self.save();
        }
    }

    pub fn save(&self) {
        config::save_state(&self.saved);
    }

    /// The window moved, was resized, or went full screen or back.
    pub fn placed(&mut self, p: rune::WindowPlacement, tx: &mut Tx) -> bool {
        if p.minimized {
            return false;
        }
        let was = self.saved.window;
        // Full screen keeps the frame it leaves to.
        let frame = match was.filter(|_| p.full_screen) {
            Some(w) => config::Frame { full_screen: true, ..w },
            None => config::Frame { position: p.position, size: p.content_size, scale: p.scale, maximized: p.maximized, full_screen: p.full_screen },
        };
        if was != Some(frame) {
            self.saved.window = Some(frame);
            // A drag moves it many times: write once it stops.
            self.save_frame = Some(self.clock + 0.5);
            tx.wake_after(Duration::from_millis(510));
        }
        false
    }

    pub fn commit_staged(&mut self) {
        let Some(w) = self.ws_mut() else { return };
        if w.git_busy { return }
        if w.commit_message.text.trim().is_empty() { return self.say("Enter a commit message"); }
        if w.changes.staged.is_empty() { return self.say("Stage changes before committing"); }
        let (root, message) = (w.root().clone(), w.commit_message.text.clone());
        w.git_busy = true;
        self.task(move || Msg::GitFinished { result: git::commit(&root, &message), root, what: "Commit", message: Some(message) });
    }

    pub fn push_branch(&mut self) {
        let Some(w) = self.ws_mut() else { return };
        if w.git_busy || w.changes.branch.is_empty() || w.changes.branch == "(detached)" { return }
        let (root, branch, upstream) = (w.root().clone(), w.changes.branch.clone(), w.changes.upstream.clone());
        w.git_busy = true;
        self.task(move || Msg::GitFinished { result: git::push(&root, &branch, upstream.as_deref()), root, what: "Push", message: None });
    }

    pub fn pull_branch(&mut self) {
        let Some(w) = self.ws_mut() else { return };
        if w.git_busy || w.changes.upstream.is_none() { return }
        let root = w.root().clone();
        w.git_busy = true;
        self.task(move || Msg::GitFinished { result: git::pull(&root), root, what: "Pull", message: None });
    }

    /// Stages files or folders, or takes them out of the index.
    pub fn stage(&self, paths: Vec<String>, stage: bool) {
        let Some(w) = self.ws() else { return };
        if paths.is_empty() { return }
        let root = w.root().clone();
        self.task(move || Msg::StageFinished { result: if stage { git::stage(&root, &paths) } else { git::unstage(&root, &paths) }, root, stage });
    }

    pub fn scan(&mut self, i: usize) { self.scan_for(i, Need::ALL) }

    /// Looks again at what `need` names, after the scan running if there is one.
    fn scan_for(&mut self, i: usize, need: Need) {
        let Some(w) = self.spaces.get_mut(i) else { return };
        if w.scanning {
            w.rescan |= need;
            return;
        }
        w.scanning = true;
        let (root, open) = (w.root().clone(), w.open_dirs.clone());
        self.task(move || Msg::Scanned {
            listing: need.list.then(|| workspace::scan(&root, &open)),
            changes: need.status.then(|| git::changes(&root)),
            commits: need.history.then(|| git::log(&root, 60)),
            trees: need.history.then(|| git::worktrees(&root)),
            root,
        });
    }

    pub fn open(&mut self, rel: &str, preview: bool, diff: bool) {
        if self.ws().is_none() {
            return;
        }
        self.show_editor(EditorTab::File);
        let Some(w) = self.ws_mut() else { return };
        if let Some(i) = w.docs.iter().position(|d| d.rel == rel) {
            w.doc = i;
            w.docs[i].preview &= preview;
            w.docs[i].show_diff = diff;
        } else {
            let mut d = Doc::new(&w.tree.path, rel, preview);
            d.show_diff = diff;
            match w.docs.iter().position(|d| d.preview).filter(|_| preview) {
                Some(i) => {
                    let old = w.docs[i].path.clone();
                    w.forget(&old);
                    w.docs[i] = d;
                    w.doc = i;
                }
                None => {
                    let at = (w.doc + 1).min(w.docs.len());
                    w.docs.insert(at, d);
                    w.doc = at;
                }
            }
        }
        (self.careted, self.take_caret) = (None, true);
        self.load_current();
        self.start_lsp();
        self.keep_open();
    }

    pub fn select_doc(&mut self, i: usize) {
        self.show_editor(EditorTab::File);
        if let Some(w) = self.ws_mut() {
            w.doc = i.min(w.docs.len().saturating_sub(1));
        }
        (self.careted, self.take_caret) = (None, true);
        self.load_current();
        self.start_lsp();
        self.keep_open();
    }

    pub fn show_editor(&mut self, tab: EditorTab) {
        if self.editor_tab == EditorTab::Settings && tab != EditorTab::Settings {
            self.pause_settings();
        }
        if tab != EditorTab::File {
            self.asked = None;
            self.code_focused = false;
        }
        // They are places in the file that showed until now.
        (self.pointer, self.link, self.hover) = (None, None, None);
        self.editor_tab = tab;
    }

    /// Scrolls the tabs to the one that is on, when it's another than before.
    fn follow_tab(&mut self, tx: &mut Tx) {
        let now = (self.active, self.editor_tab, self.ws().map_or(0, |w| w.doc), self.ws().map_or(0, |w| w.docs.len()));
        if std::mem::replace(&mut self.tab_shown, now) == now {
            return;
        }
        self.note_tab();
        match self.editor_tab {
            EditorTab::File => if let Some(key) = self.doc().map(|d| format!("doc:{}", d.rel)) { tx.scroll_into_view(key) },
            EditorTab::Review(k) => tx.scroll_into_view(k.key()),
            EditorTab::Settings => tx.scroll_into_view("tab-settings"),
        }
    }

    /// Selects the next visible editor tab after closing the active one.
    pub fn after_close_editor(&mut self) {
        let tab = if self.ws().is_some_and(|w| !w.docs.is_empty()) {
            EditorTab::File
        } else if let Some(k) = self.ws().and_then(|w| w.reviews.first()).map(Review::kind) {
            EditorTab::Review(k)
        } else if self.settings.is_some() {
            EditorTab::Settings
        } else {
            EditorTab::File
        };
        self.show_editor(tab);
        (self.careted, self.take_caret) = (None, true);
        self.load_current();
        self.start_lsp();
    }

    /// The editor tab that is on.
    fn tab_ref(&self) -> Option<TabRef> {
        match self.editor_tab {
            EditorTab::File => self.doc().map(|d| TabRef::Doc(d.rel.clone())),
            EditorTab::Review(k) => self.ws().and_then(|w| w.review(k)).map(|_| TabRef::Review(k)),
            EditorTab::Settings => self.settings.as_ref().map(|_| TabRef::Settings),
        }
    }

    /// Puts the tab that is on first among the recent ones, unless tabs are being gone through.
    fn note_tab(&mut self) {
        if self.cycling.is_some() {
            return;
        }
        let (Some(t), settings) = (self.tab_ref(), self.settings.is_some()) else { return };
        let Some(w) = self.ws_mut() else { return };
        let (docs, reviews) = (&w.docs, &w.reviews);
        w.recent_tabs.retain(|x| *x != t && match x {
            TabRef::Doc(rel) => docs.iter().any(|d| d.rel == *rel),
            TabRef::Review(k) => reviews.iter().any(|r| r.kind() == *k),
            TabRef::Settings => settings,
        });
        w.recent_tabs.insert(0, t);
    }

    /// Ends going through tabs by recent use, keeping the one it stopped at.
    fn end_cycle(&mut self) {
        if self.cycling.take().is_some() {
            self.note_tab();
        }
    }

    /// The next or previous editor tab by when it was used. While a modifier is held, pressing again goes further back.
    fn cycle_recent(&mut self, forward: bool, tx: &mut Tx) {
        let (order, at) = match self.cycling.take() {
            Some(c) => c,
            None => {
                let Some(w) = self.ws() else { return };
                let open = w.docs.iter().map(|d| TabRef::Doc(d.rel.clone()))
                    .chain(w.reviews.iter().map(|r| TabRef::Review(r.kind())))
                    .chain(self.settings.is_some().then_some(TabRef::Settings));
                let mut order: Vec<TabRef> = self.tab_ref().into_iter().collect();
                for t in w.recent_tabs.iter().cloned().chain(open.collect::<Vec<_>>()) {
                    if !order.contains(&t) {
                        order.push(t);
                    }
                }
                // Closed since they were used.
                order.retain(|t| match t {
                    TabRef::Doc(rel) => w.docs.iter().any(|d| d.rel == *rel),
                    TabRef::Review(k) => w.review(*k).is_some(),
                    TabRef::Settings => self.settings.is_some(),
                });
                (order, 0)
            }
        };
        let n = order.len();
        if n < 2 {
            return;
        }
        let at = (at + if forward { 1 } else { n - 1 }) % n;
        match &order[at] {
            TabRef::Doc(rel) => {
                if let Some(i) = self.ws().and_then(|w| w.docs.iter().position(|d| d.rel == *rel)) {
                    self.select_doc(i);
                    tx.scroll_into_view(format!("doc:{rel}"));
                }
            }
            TabRef::Review(k) => self.select_review(*k, tx),
            TabRef::Settings => self.open_settings(tx),
        }
        // A key pressed alone switches between the last two.
        if self.held {
            self.cycling = Some((order, at));
        }
    }

    fn cycle_editor(&mut self, forward: bool, tx: &mut Tx) {
        let (file, files, reviews) = self.ws().map_or((0, 0, Vec::new()), |w| (w.doc, w.docs.len(), w.reviews.iter().map(Review::kind).collect::<Vec<_>>()));
        let settings = files + reviews.len();
        let count = settings + usize::from(self.settings.is_some());
        if count == 0 {
            return;
        }
        let at = match self.editor_tab {
            EditorTab::File if files == 0 => if forward { count - 1 } else { 0 },
            EditorTab::File => file,
            EditorTab::Review(k) => files + reviews.iter().position(|r| *r == k).unwrap_or(0),
            EditorTab::Settings => settings,
        };
        let next = (at + if forward { 1 } else { count - 1 }) % count;
        match next {
            i if i < files => {
                self.select_doc(i);
                if let Some(d) = self.doc() {
                    tx.scroll_into_view(format!("doc:{}", d.rel));
                }
            }
            i if i < settings => self.select_review(reviews[i - files], tx),
            _ => self.open_settings(tx),
        }
    }

    /// Closes a tab, asking once if what was typed in it isn't saved.
    pub fn ask_close_doc(&mut self, i: usize, tx: &Tx) {
        let Some(d) = self.ws().and_then(|w| w.docs.get(i)) else { return };
        if d.edit.dirty() {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            d.path.hash(&mut h);
            let said = format!("{} isn't saved. Close again to discard what was typed", d.name());
            if !self.confirmed(h.finish() | 1 << 63, tx) {
                return self.say(said);
            }
        }
        self.close_doc(i);
    }

    pub fn forget_load(&mut self, path: &Path) {
        self.loads.forget(path);
    }

    pub fn close_doc(&mut self, i: usize) {
        (self.pointer, self.link, self.hover) = (None, None, None);
        let Some(w) = self.ws_mut() else { return };
        if i >= w.docs.len() {
            return;
        }
        let d = w.docs.remove(i);
        w.forget(&d.path);
        if w.doc > i || w.doc >= w.docs.len() {
            w.doc = w.doc.saturating_sub(1);
        }
        if w.docs.is_empty() && self.editor_tab == EditorTab::File {
            self.after_close_editor();
        } else {
            self.load_current();
        }
        self.keep_open();
    }

    fn load_current(&mut self) {
        self.follow = true;
        if let Some(d) = self.ws().and_then(Workspace::current)
            && d.content.is_none()
        {
            let rel = d.rel.clone();
            self.load(rel);
        }
    }

    pub fn load(&mut self, rel: String) {
        let Some(w) = self.ws() else { return };
        let foreground = w.current().is_some_and(|d| d.rel == rel);
        self.loads.request(w.root().join(rel), foreground);
        self.start_loads();
    }

    fn start_loads(&mut self) {
        while let Some(path) = self.loads.next() {
            // Queued tabs may have closed or their workspace may have changed.
            let Some((w, d)) = self.ws().and_then(|w| w.docs.iter().find(|d| d.path == path).map(|d| (w, d))) else {
                self.loads.running.remove(&path);
                continue;
            };
            let root = w.root().clone();
            let rel = d.rel.clone();
            let head = w.changes.from.get(&rel).cloned().unwrap_or_else(|| rel.clone());
            self.task(move || Msg::Loaded { path, content: Box::new(doc::load(&root, &rel, &head)) });
        }
    }

    pub fn new_terminal(&mut self) {
        self.open_terminal(false);
    }

    /// A new terminal beside the current one, or the first.
    pub fn split_terminal(&mut self) {
        self.open_terminal(true);
    }

    fn open_terminal(&mut self, beside: bool) {
        let Some(waker) = self.waker.clone() else { return };
        let (lines, theme) = (self.cfg.terminal_scrollback, self.theme.clone());
        self.next += 1;
        let id = self.next;
        let Some(w) = self.ws_mut() else { return };
        match Terminal::open(id, &w.tree.path, &theme.term, lines, waker) {
            Ok(mut t) => {
                let group = w.terms.get(w.term).filter(|_| beside).map(|c| c.group);
                let at = match group {
                    Some(g) => {
                        t.group = g;
                        w.terms.iter().rposition(|o| o.group == g).map_or(w.terms.len(), |i| i + 1)
                    }
                    None => w.terms.len(),
                };
                w.terms.insert(at, t);
                w.term = at;
                self.saved.panel = true;
            }
            Err(e) => self.say(format!("Terminal: {e}")),
        }
    }

    pub fn close_terminal(&mut self, id: u64, tx: &mut Tx) {
        let busy = self.spaces.iter().flat_map(|w| &w.terms).any(|t| t.id == id && t.busy());
        if busy && !self.confirmed(id, tx) {
            return self.say("A program is running here. Close again to stop it");
        }
        self.drop_terminal(id);
        self.focus_term(tx);
    }

    fn drop_terminal(&mut self, id: u64) {
        let active = self.active;
        for (n, w) in self.spaces.iter_mut().enumerate() {
            if let Some(i) = w.terms.iter().position(|t| t.id == id) {
                let gone = w.terms.remove(i);
                if w.term == i
                    && let Some(j) = w.terms.iter().rposition(|t| t.group == gone.group).filter(|j| *j < i).or_else(|| w.terms.iter().position(|t| t.group == gone.group))
                {
                    // The pane beside it takes the keyboard.
                    w.term = j;
                } else if w.term > i || w.term >= w.terms.len() {
                    w.term = w.term.saturating_sub(1);
                }
                if w.terms.is_empty() && n == active {
                    self.saved.panel = false;
                }
            }
        }
    }

    pub(crate) fn confirmed(&mut self, what: u64, tx: &Tx) -> bool {
        let now = tx.clock();
        let yes = self.confirm.is_some_and(|(w, until)| w == what && now < until);
        self.confirm = (!yes).then_some((what, now + 5.0));
        yes
    }

    /// Whether to quit now: asks once if anything runs in a terminal.
    pub fn may_quit(&mut self, tx: &Tx) -> bool {
        if self.save_frame.take().is_some() {
            self.save();
        }
        let busy: usize = self.spaces.iter().map(Workspace::busy_terms).sum();
        if busy > 0 && !self.confirmed(0, tx) {
            let unsaved = self.unsaved().len();
            let and = if unsaved > 0 { format!(", and {unsaved} unsaved. Quit again to stop and discard them") } else { format!(". Quit again to stop {}", if busy == 1 { "it" } else { "them" }) };
            self.say(format!("{busy} running in terminals{and}"));
            return false;
        }
        // One press of the key answers only what was asked before it.
        let unsaved = self.unsaved().len();
        if unsaved > 0 && !(busy > 0 || self.confirmed(1 << 62 | unsaved as u64, tx)) {
            self.say(format!("{unsaved} unsaved. Quit again to discard what was typed"));
            return false;
        }
        self.save();
        self.pause_settings();
        self.save_settings()
    }

    pub fn select_terminal(&mut self, i: usize, tx: &mut Tx) {
        self.confirm = None;
        if let Some(w) = self.ws_mut() {
            w.term = i.min(w.terms.len().saturating_sub(1));
            let group = w.terms.get(w.term).map(|t| t.group);
            for t in &w.terms {
                if Some(t.group) != group {
                    t.rest();
                }
            }
        }
        self.focus_term(tx);
    }

    pub fn toggle_panel(&mut self, tx: &mut Tx) {
        tx.instant();
        self.saved.panel = !self.saved.panel;
        if self.saved.panel {
            if self.term().is_none() {
                self.new_terminal();
            }
            self.focus_term_when_shown(tx);
        } else {
            tx.blur();
            self.careted = None;
        }
        self.save();
    }

    pub fn toggle_sidebar(&mut self, tx: &mut Tx) {
        tx.instant();
        self.saved.sidebar = !self.saved.sidebar;
        self.follow = true;
        self.save();
    }

    pub fn pick_project(&mut self, tx: &mut Tx) {
        let o = FileDialogOptions { title: "Open a project".into(), ..Default::default() };
        tx.open_folder(o, |app: &mut App, r, _| {
            if let Ok(Some(dir)) = r {
                app.open_project(dir.clone(), Some(dir));
            }
        });
    }

    /// Starts what the open file needs and the worktree doesn't have.
    fn start_lsp(&mut self) {
        let Some(path) = self.ws().and_then(Workspace::current).map(|d| d.path.clone()) else { return };
        let wanted: Vec<(&'static str, Arc<dyn LanguageServer>)> = self.registry.all::<dyn LanguageServer>().filter(|(_, k)| {
            k.language(&path).is_some() && self.ws().is_some_and(|w| w.servers.iter().all(|s| s.kind.name() != k.name()))
        }).collect();
        for (plugin, kind) in wanted {
            let Some(root) = self.ws().map(|w| w.root().clone()) else { return };
            self.generation += 1;
            let generation = self.generation;
            let command = self.cfg.plugins.get(plugin).map(|p| p.command.clone()).unwrap_or_default();
            let project = Project { root: root.clone(), file: path.clone(), trusted: self.cfg.project_programs, home: plugins::home(plugin) };
            let finder = kind.clone();
            if let Some(w) = self.ws_mut() {
                w.servers.push(Server { kind, generation, state: ServerState::Finding });
            }
            self.task(move || {
                let launch = match command.split_first() {
                    Some((p, args)) => Ok(Launch { program: p.into(), args: args.to_vec(), label: finder.name().to_owned() }),
                    // A plugin's bug is its own: the file still shows.
                    None => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| finder.find(&project)))
                        .unwrap_or_else(|_| Err(format!("the {plugin} plugin failed"))),
                };
                // Asked for here, as the first time may wait for a shell.
                Msg::Found { root, generation, launch, path: ina_plugin::tools::path() }
            });
        }
        // Only the worktrees used last keep their servers.
        let mut running: Vec<(u64, usize)> = self.spaces.iter().enumerate().filter(|(_, w)| !w.servers.is_empty()).map(|(i, w)| (w.used, i)).collect();
        running.sort_unstable_by(|a, b| b.cmp(a));
        for &(_, i) in running.iter().skip(self.cfg.keep_worktrees.max(1)) {
            self.spaces[i].servers.clear();
        }
        self.sync_lsp();
    }

    fn found(&mut self, root: &Path, generation: u64, launch: Result<Launch, String>, path: &OsStr) -> bool {
        let (send, Some(waker), home) = (self.send.clone(), self.waker.clone(), root.to_owned()) else { return false };
        let Some(s) = self.spaces.iter_mut().find(|w| w.root() == root).and_then(|w| w.servers.iter_mut().find(|s| s.generation == generation)) else { return false };
        let started = launch.and_then(|l| {
            let client = Client::start(&l, path, root, move |event| {
                if send.send(Msg::Lsp { root: home.clone(), generation, event }).is_ok() {
                    waker();
                }
            })?;
            Ok(ServerState::Running { client: Box::new(client), label: l.label })
        });
        s.state = started.unwrap_or_else(ServerState::Failed);
        self.sync_lsp();
        true
    }

    pub fn sync_lsp(&mut self) {
        let Some(w) = self.ws_mut() else { return };
        for s in &mut w.servers {
            let kind = s.kind.clone();
            let Some(client) = s.client() else { continue };
            for d in &w.docs {
                if let (Some(c), Some(language)) = (d.content.as_ref().filter(|c| c.note.is_none()), kind.language(&d.path)) {
                    client.sync(&d.path, language, c.text.clone());
                }
            }
        }
    }

    /// The pointer is over byte `byte` of a line of the current file, or over nothing.
    pub fn hover_at(&mut self, spot: Option<(usize, usize)>, at: Spot, tx: &mut Tx) {
        self.pointer = spot;
        // Costs nothing but this unless ⌘ is held.
        let linked = (tx.mods().cmd || self.link.is_some()) && self.update_link(tx.mods().cmd);
        if linked {
            tx.instant();
        }
        let same = match (&self.hover, spot) {
            (Some(h), Some((l, b))) => h.commit.is_none() && h.line == l && word(self.doc(), l, h.byte) == word(self.doc(), l, b),
            (None, None) => true,
            _ => false,
        };
        let clock = tx.clock();
        if let Some(h) = self.hover.as_mut().filter(|h| h.text.is_some()) {
            // A card on screen outlasts the pointer's way into it.
            if same {
                (h.leave, h.next) = (None, None);
            } else if !h.inside && !tx.pressing() {
                h.next = spot.map(|(l, b)| (l, b, at));
                if h.leave.is_none() {
                    h.leave = Some(clock + GRACE);
                    tx.wake_after(Duration::from_secs_f64(GRACE + 0.01));
                }
            }
        } else if !same && !tx.pressing() {
            self.hover = None;
            if let Some((line, byte)) = spot {
                self.start_hover(line, byte, at, 0.35, tx);
            }
        }
        if !linked {
            tx.live_only();
        }
    }

    fn start_hover(&mut self, line: usize, byte: usize, at: Spot, wait: f64, tx: &mut Tx) {
        let Some(path) = self.shown_code().map(|d| d.path.clone()) else { return };
        if self.ws().is_some_and(|w| w.servers_of(&path).next().is_some()) {
            self.hover = Some(Hover { path, line, byte, at, due: tx.clock() + wait, asked: None, text: None, inside: false, leave: None, next: None, commit: None });
            tx.wake_after(Duration::from_secs_f64(wait + 0.01));
        }
    }

    /// The pointer is over the commit shown at the end of line `line`: a card says what it changed.
    pub fn blame_hover(&mut self, line: usize, at: Spot, tx: &mut Tx) {
        tx.live_only();
        let Some(d) = self.shown_code() else { return };
        let Some(end) = d.content.as_ref().map(|c| c.line(line).len()) else { return };
        let path = d.path.clone();
        let commit = d.blame.as_ref().and_then(|b| {
            let at = usize::from(*b.lines.get(line)?);
            Some((b.who.get(at)?.1.clone()?, b.about.get(at)?.1.clone(), *b.orig.get(line)?))
        });
        // At the line's end, so that leaving the line takes the card away as it does a word's.
        self.pointer = Some((line, end));
        if let Some(h) = self.hover.as_mut().filter(|h| h.commit.is_some() && h.line == line && h.path == path) {
            (h.leave, h.next) = (None, None);
            return;
        }
        let Some((id, file, orig)) = commit else { return };
        let Some(root) = self.ws().map(|w| w.root().clone()) else { return };
        self.hover = Some(Hover { path: path.clone(), line, byte: 0, at, due: 0.0, asked: Some(Vec::new()), text: None, inside: false, leave: None, next: None, commit: Some(id.clone()) });
        self.task(move || {
            let text = git::change(&root, &id, &file, orig);
            Msg::Change { path, line, id, text }
        });
    }

    /// The pointer came into the card, or left it.
    pub fn in_card(&mut self, inside: bool, tx: &mut Tx) {
        if let Some(h) = &mut self.hover {
            h.inside = inside;
            (h.leave, h.next) = (None, None);
            if !inside {
                h.leave = Some(tx.clock() + GRACE);
                tx.wake_after(Duration::from_secs_f64(GRACE + 0.01));
            }
        }
        tx.live_only();
    }

    /// Takes the card away once it was left for long enough.
    fn leave_hover(&mut self, tx: &mut Tx) -> bool {
        let Some(due) = self.hover.as_ref().and_then(|h| h.leave) else { return false };
        if self.clock < due {
            tx.wake_after(Duration::from_secs_f64(due - self.clock + 0.005));
            return false;
        }
        if let Some((line, byte, at)) = self.hover.take().and_then(|h| h.next) {
            self.start_hover(line, byte, at, 0.1, tx);
        }
        true
    }

    /// Finds the symbol ⌘-click would go to; whether it is another than before.
    pub fn update_link(&mut self, cmd: bool) -> bool {
        let now = self.pointer.filter(|_| cmd && self.served()).and_then(|(i, byte)| {
            let c = self.shown_code()?.content.as_ref()?;
            Some((i, c.symbol(i, byte)?))
        });
        let changed = now != self.link;
        self.link = now;
        changed
    }

    /// ⌘ and the like went down or up, or the window lost them.
    pub fn modifiers(&mut self, mods: rune::Mods, tx: &mut Tx) {
        self.held = mods.cmd || mods.ctrl || mods.alt || mods.logo;
        if !self.held {
            self.end_cycle();
        }
        if (mods.cmd || self.link.is_some()) && self.update_link(mods.cmd) { tx.instant() } else { tx.live_only() }
    }

    fn ask_hover(&mut self) -> bool {
        let now = self.clock;
        let Some((path, line, byte)) = self.hover.as_ref().filter(|h| h.asked.is_none() && h.due <= now).map(|h| (h.path.clone(), h.line, h.byte)) else { return false };
        let Some(w) = self.spaces.get_mut(self.active) else { return false };
        let Some(d) = w.docs.get(w.doc).filter(|d| d.path == path) else { return false };
        let Some(c) = &d.content else { return false };
        let text = c.line(line);
        if byte > text.len() || !text.is_char_boundary(byte) {
            return false;
        }
        // What's wrong here shows without waiting for the server.
        let mut said: Vec<&str> = d.diagnostics.iter().filter(|x| x.line == line && (x.start..x.end.max(x.start + 1)).contains(&byte)).map(|x| x.message.as_str()).collect();
        said.dedup();
        let asked: Vec<(u64, u64)> = w.servers.iter_mut().filter(|s| s.kind.language(&path).is_some()).filter_map(|s| {
            let generation = s.generation;
            let l = s.client()?;
            let col = lsp::from_byte(text, byte, l.utf8);
            Some((generation, l.hover(&path, line, col)?))
        }).collect();
        let said = (!said.is_empty()).then(|| said.join("\n\n"));
        let shows = said.is_some();
        if let Some(h) = &mut self.hover {
            h.asked = Some(asked);
            h.text = said;
        }
        shows
    }

    /// Takes everything that arrived from other threads. True when the view should run again.
    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.clock = clock;
        let mut changed = false;
        while let Ok(m) = self.recv.try_recv() {
            changed |= self.take(m, tx);
        }
        if let Some((_, until)) = self.note {
            if clock >= until {
                self.note = None;
                changed = true;
            } else {
                tx.wake_after(Duration::from_secs_f64(until - clock + 0.01));
            }
        }
        if let Some(due) = self.dirty {
            if clock >= due {
                self.dirty = None;
                changed |= self.refresh();
                // A worktree out of sight waits its turn.
                if let Some(due) = self.dirty {
                    tx.wake_after(Duration::from_secs_f64((due - clock).max(0.0) + 0.005));
                }
            } else {
                tx.wake_after(Duration::from_secs_f64(due - clock + 0.005));
            }
        }
        changed |= self.ask_hover();
        changed |= self.leave_hover(tx);
        changed |= self.poll_search(clock, tx);
        if self.follow && self.saved.sidebar && self.tab == SidebarTab::Files
            && self.ws().is_some_and(|w| w.listed)
        {
            self.follow = false;
            if let Some(rel) = self.doc().map(|d| d.rel.clone()).filter(|r| !r.starts_with('/'))
                && let Some(w) = self.ws_mut()
            {
                if w.files.contains(&rel) {
                    w.follow(&rel, &Listing::new(), tx);
                    changed = true;
                } else {
                    // A palette or restored tab may be several unopened folders deep.
                    let root = w.root().clone();
                    self.task(move || {
                        let listing = workspace::ancestors(&root, &rel);
                        Msg::TreePath { root, rel, listing }
                    });
                }
            }
        }
        let mode = if self.split { DiffMode::Split } else { DiffMode::Unified };
        for d in self.ws_mut().into_iter().flat_map(|w| &mut w.reviews).filter_map(|r| r.diff.as_mut()) {
            let was = d.mode();
            d.set_mode(mode);
            changed |= d.mode() != was;
        }
        let blame = self.doc().filter(|d| (self.blame || self.cfg.inline_blame) && !d.edit.dirty() && d.blame.is_none() && d.content.as_ref().is_some_and(|c| c.note.is_none())).map(|d| (d.path.clone(), d.rel.clone()));
        if let Some((path, rel)) = blame.filter(|b| self.blaming.as_ref() != Some(&b.0))
            && let Some(root) = self.ws().map(|w| w.root().clone())
        {
            self.blaming = Some(path.clone());
            self.task(move || Msg::Blamed { path, blame: git::blame(&root, &rel).unwrap_or_default() });
        }
        self.follow_tab(tx);
        changed |= self.update_palette();
        changed |= self.update_preview(tx);
        changed |= self.update_find();
        changed |= self.reveal(tx);
        if self.save_frame.is_some_and(|due| clock >= due) {
            self.save_frame = None;
            self.save();
        }
        self.give_caret(tx);
        self.poll_edit(clock, tx);
        let mode = if self.split { DiffMode::Split } else { DiffMode::Unified };
        changed |= self.ws_mut().and_then(Workspace::current_mut).is_some_and(|d| d.prepare_diff(mode));
        let mut ended = Vec::new();
        let seen: Vec<u64> = if self.saved.panel { self.shown_terms().iter().map(|t| t.id).collect() } else { vec![] };
        for w in &mut self.spaces {
            for t in &mut w.terms {
                let title = t.title.clone();
                let bell = t.bell;
                if t.poll() {
                    ended.push(t.id);
                }
                t.bell &= !seen.contains(&t.id);
                changed |= t.title != title || t.bell != bell;
            }
        }
        for id in ended {
            changed = true;
            let shown = self.term().is_some_and(|t| t.id == id);
            self.drop_terminal(id);
            if shown && self.term_focused == Some(id) {
                self.focus_term(tx);
            } else if shown && self.term().is_none() {
                tx.blur();
            }
        }
        let screen: Vec<(u64, u64)> = if self.saved.panel { self.shown_terms().iter().map(|t| (t.id, t.session.generation())).collect() } else { vec![] };
        changed |= screen != self.screen;
        self.screen = screen;
        changed
    }

    fn take(&mut self, m: Msg, tx: &mut Tx) -> bool {
        tx.instant();
        match m {
            Msg::LocalBranches { root, result } => return self.receive_branches(root, result),
            Msg::GitFinished { root, what, message, result } => {
                if let Some(i) = self.spaces.iter().position(|w| *w.root() == root) {
                    let w = &mut self.spaces[i];
                    w.git_busy = false;
                    if result.is_ok() && message.as_ref() == Some(&w.commit_message.text) {
                        w.commit_message = rune::TextEdit::new("");
                    }
                    self.scan(i);
                }
                self.say(match result { Ok(()) => format!("{what} complete"), Err(e) => format!("{what} failed: {e}") });
            }
            Msg::StageFinished { root, stage, result } => {
                if let Err(e) = result { self.say(format!("Could not {}: {e}", if stage { "stage" } else { "unstage" })); }
                if let Some(i) = self.spaces.iter().position(|w| *w.root() == root) { self.scan(i); }
            }
            Msg::Note(s) => self.say(s),
            Msg::UpdateChecked(update) => {
                self.checking_update = false;
                if self.update.is_none() {
                    return false;
                }
                self.update = Some(update);
            }
            Msg::Fs { root, result } => self.fs_done(&root, result),
            Msg::Missing(check, found) => {
                if check != self.checked {
                    return false;
                }
                // One being installed keeps its entry.
                for (plugin, about) in found {
                    self.missing.entry(plugin).or_insert(Missing { about, installing: false, error: None });
                }
            }
            Msg::Installed { plugin, result } => match result {
                Ok(()) => {
                    self.missing.remove(plugin);
                    self.checked += 1;
                    // What was missing is there now.
                    for w in &mut self.spaces {
                        w.servers.retain(|s| !matches!(s.state, ServerState::Failed(_)));
                    }
                    self.start_lsp();
                }
                Err(e) => if let Some(m) = self.missing.get_mut(plugin) {
                    (m.installing, m.error) = (false, Some(e));
                },
            },
            Msg::Shell { place, status, on_path, error } => {
                let was = self.shell.status;
                let link = place.link.display().to_string();
                self.shell = ShellCommand { status: Some(status), place: Some(place), on_path, busy: false, error: error.clone() };
                use crate::shell::Status;
                match (error, was, status) {
                    (Some(e), ..) => self.say(e),
                    (None, Some(Status::Missing), Status::Installed) => self.say(format!("Installed {link}. Open a folder from a new shell with: ina .")),
                    (None, Some(Status::Installed), Status::Missing) => self.say(format!("Removed {link}")),
                    _ => {}
                }
            }
            Msg::Files { root, files } => {
                let here = self.ws().is_some_and(|w| *w.root() == root);
                let Some(p) = self.palette.as_mut().filter(|_| here) else { return false };
                p.files = Some(files);
            }
            Msg::Blamed { path, blame } => {
                self.blaming = None;
                let Some(d) = self.ws_mut().and_then(|w| w.docs.iter_mut().find(|d| d.path == path)) else { return false };
                d.blame = Some(blame);
            }
            Msg::Change { path, line, id, text } => {
                let Some(h) = self.hover.as_mut().filter(|h| h.path == path && h.line == line && h.commit.as_ref() == Some(&id)) else { return false };
                h.text = Some(text.unwrap_or_else(|| "Git can't show this commit".into()));
            }
            Msg::Reviewed { seq, patch } => return self.reviewed(seq, &patch),
            Msg::ReviewWritten { root, kind, path, error } => self.review_written(&root, kind, path, error),
            Msg::Searched { seq, title, results, more } => return self.searched(seq, title, results, more),
            Msg::Project { root, trees, activate } => {
                if !self.saved.projects.contains(&root) {
                    self.saved.projects.push(root.clone());
                }
                let first = self.spaces.is_empty();
                self.set_trees(&root, trees);
                let inside = activate.and_then(|a| self.spaces.iter().position(|w| a.starts_with(w.root()) && w.tree.main == root));
                if let Some(i) = inside.or(first.then_some(0)) {
                    self.activate(i);
                }
            }
            Msg::TreePath { root, rel, listing } => {
                if !self.saved.sidebar || self.tab != SidebarTab::Files
                    || !self.doc().is_some_and(|d| d.rel == rel)
                {
                    return false;
                }
                let Some(w) = self.ws_mut().filter(|w| *w.root() == root) else { return false };
                w.follow(&rel, &listing, tx);
            }
            Msg::Scanned { root, listing, changes, commits, trees } => {
                let Some(i) = self.spaces.iter().position(|w| *w.root() == root) else { return false };
                let w = &mut self.spaces[i];
                w.scanning = false;
                let again = std::mem::take(&mut w.rescan);
                if let Some(changes) = changes {
                    w.changes = changes;
                    w.show_changes(self.cfg.changes_tree);
                }
                if let Some(commits) = commits {
                    // A commit, or another HEAD: who wrote what is asked again.
                    if w.commits != commits {
                        w.docs.iter_mut().for_each(|d| d.blame = None);
                    }
                    w.commits = commits;
                }
                if let Some(listing) = listing {
                    // A new file can receive focus before the watcher lists it.
                    let current = w.current().map(|d| d.rel.clone()).filter(|rel| !w.files.contains(rel));
                    w.relist(&listing);
                    if i == self.active && current.is_some_and(|rel| w.files.contains(&rel)) {
                        self.follow = true;
                    }
                }
                if let Some(trees) = trees {
                    let main = w.tree.main.clone();
                    self.set_trees(&main, trees);
                }
                if again.any() && let Some(i) = self.spaces.iter().position(|w| *w.root() == root) {
                    self.scan_for(i, again);
                }
            }
            Msg::Loaded { path, content } => {
                let current = self.loads.running.remove(&path);
                self.start_loads();
                if current != Some(true) {
                    return false;
                }
                let Some(d) = self.ws_mut().and_then(|w| w.docs.iter_mut().find(|d| d.path == path)) else { return false };
                let lines = content.lines.len();
                let only_diff = content.note.is_some() && content.base.is_some();
                if !d.take(*content) {
                    return true;
                }
                d.diagnostics.retain(|x| x.line < lines);
                d.show_diff |= only_diff;
                if std::mem::take(&mut d.restore) {
                    let [x, y] = d.scroll.get();
                    tx.scroll_to_instant(format!("code:{}", d.rel), x, y);
                }
                self.sync_lsp();
            }
            Msg::Disk(paths) => {
                // `.git` churns while git works, and only tells us to look again.
                let cfg = config::dir().canonicalize().unwrap_or_default();
                for p in paths {
                    if p.starts_with(&cfg) {
                        self.dirty_config |= p.file_name().is_none_or(|n| n != "state.json" && !n.to_string_lossy().ends_with(".tmp") && !n.to_string_lossy().ends_with(".bak"));
                        if !self.dirty_config {
                            continue;
                        }
                    } else if self.dirty_paths.len() < 5000 {
                        self.dirty_paths.push(p);
                    }
                    self.dirty.get_or_insert(self.clock + SETTLE);
                }
                if let Some(due) = self.dirty {
                    tx.wake_after(Duration::from_secs_f64((due - self.clock).max(0.0) + 0.005));
                }
                return false;
            }
            Msg::Switched(result) => self.switched(result),
            Msg::Saved { path, text, result } => {
                let ok = matches!(result, Ok(None));
                self.saved_doc(&path, text, result);
                self.switch_after_save(&path, ok);
            }
            Msg::Coloured { path, version, tokens, hunks, widest } => return self.coloured(&path, version, tokens, hunks, widest),
            Msg::Found { root, generation, launch, path } => return self.found(&root, generation, launch, &path),
            Msg::Lsp { root, generation, event } => {
                let Some(w) = self.spaces.iter_mut().find(|w| *w.root() == root) else { return false };
                let Some(s) = w.servers.iter_mut().find(|s| s.generation == generation) else { return false };
                let name = s.kind.name();
                let Some(l) = s.client() else { return false };
                match l.handle(event) {
                    Outcome::Nothing => return false,
                    Outcome::Changed => {
                        if l.state == lsp::State::Exited {
                            s.state = ServerState::Failed(format!("{name} stopped"));
                            w.docs.iter_mut().for_each(|d| d.diagnostics.retain(|x| x.server != name));
                        }
                    }
                    Outcome::Diagnostics { path, items } => {
                        let utf8 = l.utf8;
                        let Some(d) = w.docs.iter_mut().find(|d| d.path == path) else { return false };
                        let Some(c) = &d.content else { return false };
                        d.diagnostics.retain(|x| x.server != name);
                        d.diagnostics.extend(items.into_iter().filter(|x| x.start.0 < c.lines.len()).map(|x| {
                            let line = c.line(x.start.0);
                            let end = if x.end.0 > x.start.0 { line.len() } else { lsp::to_byte(line, x.end.1, utf8) };
                            lsp::Diagnostic { line: x.start.0, start: lsp::to_byte(line, x.start.1, utf8), end, error: x.error, message: x.message, server: name }
                        }));
                    }
                    Outcome::Located { id, places } => return self.located(generation, id, places),
                    Outcome::Symbols { path, symbols } => {
                        let here = self.doc().is_some_and(|d| d.path == path);
                        let Some(p) = self.palette.as_mut().filter(|_| here) else { return false };
                        p.symbols = Some(symbols);
                    }
                    Outcome::Hover { id, text } => {
                        let Some(h) = self.hover.as_mut().filter(|h| h.asked.as_ref().is_some_and(|a| a.contains(&(generation, id)))) else { return false };
                        if text.is_empty() {
                            return false;
                        }
                        h.text = Some(h.text.take().map_or(text.clone(), |t| format!("{t}\n\n---\n\n{text}")));
                    }
                }
            }
        }
        true
    }

    /// Takes in a project's worktrees: new ones appear, deleted ones go.
    fn set_trees(&mut self, main: &Path, trees: Vec<Worktree>) {
        let was = self.ws().map(|w| w.root().clone());
        let before = self.spaces.len();
        // One whose terminals still run something stays until they end.
        self.spaces.retain(|w| w.tree.main != main || trees.iter().any(|t| t.path == *w.root()) || w.busy_terms() > 0 || w.docs.iter().any(|d| d.edit.dirty()));
        let gone = self.spaces.len() != before;
        let mut added = Vec::new();
        for t in trees {
            match self.spaces.iter_mut().find(|w| *w.root() == t.path) {
                Some(w) => w.tree = t,
                None => {
                    // Beside its own worktrees, or else where the saved order puts the project, whichever loaded first.
                    let rank = |m: &Path| self.saved.projects.iter().position(|p| p == m).unwrap_or(usize::MAX);
                    let at = match self.spaces.iter().rposition(|w| w.tree.main == main) {
                        Some(i) => i + 1,
                        None => self.spaces.iter().position(|w| rank(&w.tree.main) > rank(main)).unwrap_or(self.spaces.len()),
                    };
                    let mut w = Workspace::new(t);
                    if let Some(open) = self.saved.open.get(w.root()) {
                        w.restore(open);
                    }
                    added.push(w.root().clone());
                    self.spaces.insert(at, w);
                }
            }
        }
        // Watched out of sight too, so an agent's work there shows in its count of changes.
        added.into_iter().for_each(|r| self.watch(r));
        match was.map(|w| self.spaces.iter().position(|s| *s.root() == w)) {
            Some(Some(i)) => self.active = i,
            Some(None) => self.activate(0),
            None => {}
        }
        if gone {
            self.unwatch_gone();
        }
    }

    /// Looks again at what changed on disk, and only at that: a change git ignores, out of the
    /// folders shown, costs nothing; one to a file costs `git status`, not the log and worktrees too.
    fn refresh(&mut self) -> bool {
        let paths = std::mem::take(&mut self.dirty_paths);
        let mut changed = false;
        if std::mem::take(&mut self.dirty_config) {
            // A theme's file may be what changed.
            self.file.reload();
            self.apply_settings();
            changed = true;
        }
        if self.spaces.is_empty() {
            return changed;
        }
        let active = self.active;
        let mut needs = vec![Need::NONE; self.spaces.len()];
        // The active worktree's files that changed, and whether its HEAD may have moved.
        let (mut mine, mut moved) = (Vec::new(), false);
        for p in paths {
            let Some((i, rel)) = self.owner(&p) else { continue };
            let Some(rel) = rel else {
                // In `.git`: the index changes what is staged; anything else may move HEAD, or
                // add or take away a worktree, which the repository's one in sight lists.
                let index = p.file_name().is_some_and(|n| n == "index");
                needs[i].status = true;
                if !index && self.spaces[i].tree.main == self.spaces[active].tree.main {
                    needs[active].history = true;
                    moved |= i == active;
                }
                if i == active {
                    mine.push(p);
                }
                continue;
            };
            let w = &self.spaces[i];
            let shown = w.shows(rel.rsplit_once('/').map_or("", |(dir, _)| dir));
            if !w.ignored(&rel) {
                needs[i] |= Need { list: shown, status: true, history: false };
            } else if shown {
                needs[i].list = true;
            } else if i != active || !w.docs.iter().any(|d| d.path == p) {
                continue;
            }
            if i == active {
                mine.push(p);
            }
        }
        let w = &mut self.spaces[active];
        for s in &mut w.servers {
            let kind = s.kind.clone();
            if let Some(c) = s.client() {
                let heard: Vec<PathBuf> = mine.iter().filter(|p| kind.watches(p)).cloned().collect();
                if !heard.is_empty() {
                    c.files_changed(&heard);
                }
            }
        }
        let reload: Vec<String> = w.docs.iter().filter(|d| d.content.is_some() && (moved || mine.contains(&d.path))).map(|d| d.rel.clone()).collect();
        for rel in reload {
            self.load(rel);
        }
        // Out of sight, only the count of changes shows, and no more often than BACKGROUND.
        let mut due: Option<f64> = None;
        for (i, need) in needs.into_iter().enumerate() {
            if i == active {
                if need.any() {
                    self.scan_for(i, need);
                }
                if need.status {
                    self.load_reviews();
                }
                continue;
            }
            let w = &mut self.spaces[i];
            w.stale |= need.status;
            if !w.stale {
                continue;
            }
            if self.clock >= w.quiet {
                (w.stale, w.quiet) = (false, self.clock + BACKGROUND);
                self.scan_for(i, Need::STATUS);
            } else {
                due = Some(due.map_or(w.quiet, |d: f64| d.min(w.quiet)));
            }
        }
        if let Some(due) = due {
            self.dirty = Some(self.dirty.map_or(due, |d| d.min(due)));
        }
        changed
    }

    /// The worktree a changed path is in, the deepest as one may sit in another, and the path in
    /// it; no path for one in its git folder.
    fn owner(&self, p: &Path) -> Option<(usize, Option<String>)> {
        let mut best: Option<(usize, usize)> = None;
        for (i, w) in self.spaces.iter().enumerate() {
            let git = w.tree.main.join(".git");
            if let Ok(inside) = p.strip_prefix(&git) {
                // A linked worktree keeps its own HEAD and index under `worktrees/<name>`, which
                // git names after the worktree's folder; the rest is the repository's.
                let named = inside.strip_prefix("worktrees").ok().and_then(|n| n.components().next()).map(|c| c.as_os_str().to_owned());
                let of = |w: &Workspace| match &named {
                    Some(n) => w.root().file_name() == Some(n.as_os_str()),
                    None => *w.root() == w.tree.main,
                };
                let mine = |w: &Workspace| w.tree.main == self.spaces[i].tree.main;
                let at = self.spaces.iter().position(|w| mine(w) && of(w))
                    .or_else(|| mine(&self.spaces[self.active]).then_some(self.active))?;
                return Some((at, None));
            }
            let depth = w.root().components().count();
            if p.starts_with(w.root()) && best.is_none_or(|(_, d)| depth > d) {
                best = Some((i, depth));
            }
        }
        let (i, _) = best?;
        let rel = p.strip_prefix(self.spaces[i].root()).ok()?.to_str()?;
        Some((i, Some(rel.to_owned())))
    }

    /// Puts the settings file's values to use.
    pub fn apply_config(&mut self) {
        let cfg = self.file.schema.config(&self.file.values);
        self.keys = Keymap::resolve(&self.file.values).0;
        let was = std::mem::replace(&mut self.cfg, cfg);
        if was.plugins != self.cfg.plugins || was.project_programs != self.cfg.project_programs {
            self.on = plugins::enabled(&self.cfg);
            self.registry = plugins::load(&self.available, &self.on);
            self.check_tools();
            for w in &mut self.spaces {
                w.servers.clear();
                w.docs.iter_mut().for_each(|d| d.diagnostics.clear());
            }
        }
        if was.changes_tree != self.cfg.changes_tree {
            self.spaces.iter_mut().for_each(|w| w.show_changes(self.cfg.changes_tree));
        }
        if was.search_tree != self.cfg.search_tree {
            self.search.show(self.cfg.search_tree);
        }
        self.mono = family(&self.cfg.font_family);
        self.apply_theme();
        self.start_lsp();
    }

    /// Why the theme couldn't be loaded, if it couldn't.
    pub fn apply_theme(&mut self) -> Option<String> {
        let name = self.preview.as_deref().unwrap_or(&self.cfg.theme);
        let (t, wrong) = theme::load(name, &config::dir().join("themes"));
        self.theme = Rc::new(t);
        self.look += 1;
        for t in self.spaces.iter().flat_map(|w| &w.terms) {
            t.session.set_theme(self.theme.term.clone());
        }
        wrong
    }

    /// Every key press comes here first; whether it ran something.
    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.switching.is_some() { return false }
        self.held = ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo;
        if matches!(ev.key, rune::Key::Modifier { .. }) {
            return false;
        }
        if self.record(ev, tx) {
            tx.instant();
            return true;
        }
        let carded = self.hover.as_ref().is_some_and(|h| h.text.is_some());
        let mut places = Vec::with_capacity(4);
        if carded {
            places.push(When::Hover);
        }
        match tx.focused() {
            k if terminal::focused(k) => places.push(When::Terminal),
            // Wherever else the keyboard is, the text on screen can be saved.
            _ if self.in_code(tx) => places.push(When::Editor),
            _ if self.editor_tab == EditorTab::Settings && self.settings.as_ref().is_some_and(|s| s.editor.is_some()) => places.push(When::SettingsEditor),
            _ => {}
        }
        places.push(When::Anywhere);
        let found = self.keys.find(ev, tx, &places);
        // What is selected in the card can be copied, and the card stays for it.
        if (carded || self.doc().is_some_and(Doc::editable_diff)) && ev.is_command('c') && let Some(s) = tx.text_selection() {
            let s = s.text().to_owned();
            tx.copy(s);
            return true;
        }
        // Any key takes the card away, as well as whatever else it does.
        if self.hover.take().is_some() {
            tx.instant();
        }
        found.is_some_and(|a| {
            tx.instant();
            self.perform(a, tx)
        })
    }

    pub fn perform(&mut self, action: Action, tx: &mut Tx) -> bool {
        let in_term = terminal::focused(tx.focused());
        let by_recent = self.cfg.tabs_by_recent && matches!(action, Action::NextEditorTab | Action::PreviousEditorTab);
        if !by_recent {
            self.end_cycle();
        }
        match action {
            Action::Settings => self.open_settings(tx),
            Action::CheckForUpdates => self.check_for_updates(),
            Action::SaveSettings => {
                self.save_settings();
            }
            Action::DismissHover => {}
            Action::Save if self.editor_tab == EditorTab::File => self.save_doc(),
            Action::Save => return false,
            Action::Undo | Action::Redo | Action::EditCopy | Action::EditCut | Action::EditPaste | Action::EditSelectAll
            | Action::ToggleComment | Action::MoveLineUp | Action::MoveLineDown | Action::CopyLineUp | Action::CopyLineDown
            | Action::AddCaretAbove | Action::AddCaretBelow | Action::SelectNext | Action::SelectAllFound => return self.perform_edit(action, tx),
            Action::OpenProject => self.pick_project(tx),
            Action::ChooseTheme => self.open_themes(tx),
            Action::NextWorktree | Action::PreviousWorktree => {
                let n = self.spaces.len();
                if n > 0 {
                    self.activate((self.active + if action == Action::NextWorktree { 1 } else { n - 1 }) % n);
                }
            }
            Action::Worktree(n) => {
                let i = self.numbered().nth(usize::from(n) - 1);
                if let Some(i) = i {
                    self.activate(i);
                }
            }
            Action::ToggleSidebar => self.toggle_sidebar(tx),
            Action::ShowFiles => self.show(SidebarTab::Files),
            Action::ShowChanges => self.show(SidebarTab::Changes),
            Action::ToggleDiff => {
                if self.editor_tab != EditorTab::File { return false; }
                if let Some(d) = self.ws_mut().and_then(Workspace::current_mut) {
                    d.show_diff = !d.show_diff && d.has_diff();
                }
            }
            Action::CloseTab if in_term => {
                if let Some(id) = self.term().map(|t| t.id) {
                    self.close_terminal(id, tx);
                }
            }
            Action::CloseTab if matches!(self.editor_tab, EditorTab::Review(_)) => {
                if let EditorTab::Review(k) = self.editor_tab {
                    self.ask_close_review(k, tx);
                }
            }
            Action::CloseTab if self.editor_tab == EditorTab::Settings => self.close_settings(),
            Action::CloseTab => {
                if let Some(i) = self.ws().filter(|w| !w.docs.is_empty()).map(|w| w.doc) {
                    self.ask_close_doc(i, tx);
                }
            }
            Action::NextTab | Action::PreviousTab | Action::NextEditorTab | Action::PreviousEditorTab => {
                let forward = matches!(action, Action::NextTab | Action::NextEditorTab);
                if in_term && matches!(action, Action::NextTab | Action::PreviousTab) {
                    if let Some(w) = self.ws().filter(|w| !w.terms.is_empty()) {
                        let n = w.terms.len();
                        self.select_terminal((w.term + if forward { 1 } else { n - 1 }) % n, tx);
                    }
                } else if by_recent {
                    self.cycle_recent(forward, tx);
                } else {
                    self.cycle_editor(forward, tx);
                }
            }
            Action::QuickOpen => self.open_palette("", tx),
            Action::Commands => self.open_palette(">", tx),
            Action::GoToLine => self.open_palette(":", tx),
            Action::GoToSymbol => self.open_palette("@", tx),
            Action::Find => self.open_find(tx),
            Action::FindReplace => self.open_replace(tx),
            Action::NewFile | Action::NewFolder => self.ask_new(action == Action::NewFile, tx),
            Action::FindNext => self.find_step(true),
            Action::FindPrevious => self.find_step(false),
            Action::SearchProject => self.open_search(tx),
            Action::Definition => self.ask_at_pointer(Ask::Definition),
            Action::References => self.ask_at_pointer(Ask::References),
            Action::Back => self.back(false),
            Action::Forward => self.back(true),
            Action::SplitDiff => self.split = !self.split,
            Action::Review => self.open_review(Against::Head, tx),
            Action::ReviewBranch => self.open_review(Against::BRANCH, tx),
            Action::InstallShellCommand => self.shell_command(Some(true)),
            Action::RemoveShellCommand => self.shell_command(Some(false)),
            Action::ToggleBlame => {
                self.blame = !self.blame;
                // The caret's line still says, with inline blame on.
                if !self.blame && !self.cfg.inline_blame {
                    self.spaces.iter_mut().flat_map(|w| &mut w.docs).for_each(|d| d.blame = None);
                }
            }
            Action::Preview => {
                if self.editor_tab != EditorTab::File { return false; }
                if let Some(d) = self.ws_mut().and_then(Workspace::current_mut).filter(|d| d.markdown()) {
                    (d.rendered, d.show_diff) = (!d.rendered, false);
                }
            }
            Action::CopyPath => {
                if let Some(d) = self.doc() {
                    let path = d.path.to_string_lossy().into_owned();
                    self.say(format!("Copied {path}"));
                    tx.copy(path);
                }
            }
            Action::ZoomIn | Action::ZoomOut | Action::ZoomReset => {
                let step = match action { Action::ZoomIn => 1.0, Action::ZoomOut => -1.0, _ => -self.zoom };
                self.zoom = (self.zoom + step).clamp(-5.0, 12.0);
                self.look += 1;
            }
            Action::ToggleTerminal => self.toggle_panel(tx),
            Action::NewTerminal => {
                self.new_terminal();
                self.focus_term_when_shown(tx);
            }
            Action::SplitTerminal => {
                self.split_terminal();
                self.focus_term_when_shown(tx);
            }
            _ => return self.term().is_some_and(|t| t.perform(action, tx)),
        }
        true
    }

    pub fn show(&mut self, t: SidebarTab) {
        self.tab = t;
        self.follow = true;
        self.saved.sidebar = true;
        self.save();
    }

    pub fn ime(&mut self, i: &Ime, tx: &mut Tx) -> bool {
        tx.instant();
        if self.in_code(tx) {
            return self.code_ime(i, tx);
        }
        terminal::focused(tx.focused()) && self.term_mut().is_some_and(|t| t.ime(i))
    }

    pub fn changed_files(&self) -> Vec<(String, Status)> {
        self.ws().map(|w| w.changes.files.iter().map(|(p, s)| (p.clone(), *s)).collect()).unwrap_or_default()
    }
}

/// Everything but what git does to its own objects and locks, and folders nobody reads.
fn interesting(p: &Path) -> bool {
    let parts = p.components().map(|c| c.as_os_str().to_string_lossy());
    let mut in_git = false;
    for c in parts {
        match &*c {
            "node_modules" | ".DS_Store" => return false,
            ".git" => in_git = true,
            "objects" | "logs" | "lfs" | "fsmonitor--daemon" if in_git => return false,
            s if in_git && s.ends_with(".lock") => return false,
            _ => {}
        }
    }
    true
}

/// The word of a line byte `b` is in, as where it starts.
fn word(d: Option<&Doc>, line: usize, b: usize) -> usize {
    let t = d.and_then(|d| d.content.as_ref()).map_or("", |c| c.line(line));
    t.get(..b).map_or(b, |before| before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$').len())
}

/// Rune keeps family names for the life of the process: each is leaked once.
fn family(name: &str) -> rune::Family {
    use std::collections::HashSet;
    thread_local!(static NAMES: std::cell::RefCell<HashSet<&'static str>> = Default::default());
    let name = name.trim_matches(|c: char| c.is_whitespace() || c == ',');
    if name.is_empty() || name.eq_ignore_ascii_case("monospace") || name.eq_ignore_ascii_case("ui-monospace") {
        return rune::Family::SystemMono;
    }
    // Rune parses Named as a CSS list only when it contains a comma. Its
    // implicit fallback is sans, so put a macOS fixed-pitch face before it.
    let stack = format!("{name}, Menlo, monospace");
    NAMES.with_borrow_mut(|n| {
        let s = n.get(stack.as_str()).copied().unwrap_or_else(|| {
            let s: &'static str = Box::leak(stack.into_boxed_str());
            n.insert(s);
            s
        });
        rune::Family::Named(s)
    })
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn missing_fonts_fall_back_to_fixed_width_text() {
    let width = |list, text| rune::text::advance(text, rune::TextStyle::new(16.0, 400.0).family(family(list)));
    for list in ["'Ina Missing Font', 'Monaco'", "Ina Missing Font"] {
        let narrow = width(list, "iiii");
        assert!(narrow > 0.0 && (narrow - width(list, "WWWW")).abs() < 0.01);
    }
    assert_eq!(width("'Ina Missing Font', 'Monaco'", "0123"), width("Monaco", "0123"));
    assert_eq!(width("Ina Missing Font", "0123"), width("Menlo", "0123"));
}

#[cfg(test)]
mod load_queue_tests {
    use super::*;

    #[test]
    fn reloads_coalesce_and_forgotten_reads_keep_their_slot_until_done() {
        let mut queue = LoadQueue::default();
        for name in ["a", "b", "c", "d", "e"] {
            queue.request(name.into(), false);
        }
        for name in ["a", "b", "c", "d"] {
            assert_eq!(queue.next(), Some(name.into()));
        }
        queue.request("a".into(), false);
        queue.request("a".into(), true);
        queue.forget(Path::new("b"));
        assert_eq!(queue.next(), None);
        assert_eq!(queue.running.remove(Path::new("b")), Some(false));
        assert_eq!(queue.next(), Some("e".into()));
        assert_eq!(queue.running.remove(Path::new("a")), Some(false));
        assert_eq!(queue.next(), Some("a".into()));
        assert!(queue.pending.is_empty());
    }
}
