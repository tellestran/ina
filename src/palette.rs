//! The palette: files, commands, lines and symbols, by what is typed first. Also where a theme, or a branch to review, is chosen.

use rune::{El, Key, ScrollSpec, Span, TextEdit, Tx, col, el, rich, row, text, text_input};
use rune_kit::ScrollBar;

use serde_json::json;

use crate::app::{App, Msg};
use crate::config;
use crate::fuzzy;
use crate::review::{Against, Kind};
use crate::search;
use crate::settings::keymap::{ACTIONS, Action, When};
use crate::theme::{self, Theme};
use crate::ui;

const INPUT: &str = "palette-input";
const SHOWN: usize = 60;

#[derive(Clone, Debug)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub line: usize,
    pub depth: usize,
}

#[derive(Default)]
pub struct Palette {
    edit: TextEdit,
    /// None until they have been listed. Gone with the palette.
    pub files: Option<Vec<String>>,
    pub symbols: Option<Vec<Symbol>>,
    /// The themes to choose from, when that is what it is for.
    themes: Option<Vec<String>>,
    /// Theme preview or branch listing error.
    wrong: Option<String>,
    /// Bind a switch to the worktree where its picker was opened.
    switch_root: Option<std::path::PathBuf>,
    /// The branches to choose from.
    branches: Option<(Side, Vec<String>)>,
    /// What the name typed is for, when that is what it is for.
    naming: Option<Naming>,
    rows: Vec<(usize, Vec<usize>)>,
    at: usize,
    /// Whether a plugin serves the open file, as of `rows`.
    served: bool,
    /// The query `rows` are for.
    done: Option<(String, bool, bool, bool)>,
}

/// What a name is being typed for: a new file or folder, or another name for one.
#[derive(Clone, Debug, PartialEq)]
pub enum Naming {
    File,
    Folder,
    Rename(String),
}

/// What the branch picker will change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Switch,
    /// What is reviewed.
    Target,
    /// What it is compared with.
    Base,
}

/// What stands for this worktree among the branches: no branch can have a space in its name.
const WORKTREE: &str = "This worktree";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Files,
    Commands,
    Lines,
    Symbols,
    Themes,
    Branches,
    Name,
}

impl Palette {
    fn mode(&self) -> Mode {
        if self.themes.is_some() {
            return Mode::Themes;
        }
        if self.branches.is_some() {
            return Mode::Branches;
        }
        if self.naming.is_some() {
            return Mode::Name;
        }
        match self.edit.text.chars().next() {
            Some('>') => Mode::Commands,
            Some(':') => Mode::Lines,
            Some('@') => Mode::Symbols,
            _ => Mode::Files,
        }
    }

    fn query(&self) -> &str {
        self.edit.text.trim_start_matches(['>', ':', '@']).trim()
    }
}

/// The commands there are. Those only a language server can do need one.
fn commands(served: bool) -> impl Iterator<Item = &'static crate::settings::keymap::Def> {
    ACTIONS.iter().filter(move |d| d.when == When::Anywhere && !matches!(d.action, Action::Worktree(_))
        && (served || !d.action.served_only()))
}

impl App {
    pub fn open_palette(&mut self, start: &str, tx: &mut Tx) {
        if start == "@" && !self.served() {
            return;
        }
        self.hover = None;
        self.palette = Some(Palette { edit: TextEdit::new(start), ..Palette::default() });
        self.list_files();
        if start == "@" {
            self.ask_symbols();
        }
        tx.focus_when_shown(INPUT, false);
    }

    pub fn open_themes(&mut self, tx: &mut Tx) {
        self.hover = None;
        self.palette = Some(Palette { themes: Some(self.file.schema.themes()), ..Palette::default() });
        tx.focus_when_shown(INPUT, false);
    }

    /// Asks for a path in the worktree, starting from `start`; for a new name, the name is selected.
    pub fn open_naming(&mut self, naming: Naming, start: &str, tx: &mut Tx) {
        self.hover = None;
        let mut edit = TextEdit::new(start);
        let name = start.rfind('/').map_or(0, |i| i + 1);
        let stem = start[name..].find('.').filter(|&i| i > 0).map_or(start.len(), |i| name + i);
        if matches!(naming, Naming::Rename(_)) {
            edit.set_selection(name, stem);
        } else {
            edit.set_selection(start.len(), start.len());
        }
        self.palette = Some(Palette { edit, naming: Some(naming), ..Palette::default() });
        tx.focus_when_shown(INPUT, false);
    }

    pub fn open_switcher(&mut self, tx: &mut Tx) {
        let Some(w) = self.ws() else { return };
        if w.git_busy { return self.say("Git is busy") }
        let root = w.root().clone();
        self.hover = None;
        self.palette = Some(Palette {
            branches: Some((Side::Switch, Vec::new())), switch_root: Some(root.clone()), ..Palette::default()
        });
        tx.focus_when_shown(INPUT, false);
        self.task(move || Msg::LocalBranches { result: crate::git::local_branches(&root), root });
    }

    pub fn receive_branches(&mut self, root: std::path::PathBuf, result: Result<Vec<String>, String>) -> bool {
        let Some(w) = self.spaces.get(self.active).filter(|w| *w.root() == root) else { return false };
        let Some(p) = self.palette.as_mut().filter(|p| p.switch_root.as_ref() == Some(&root)) else { return false };
        match result {
            Ok(names) if names.is_empty() => p.wrong = Some("No local branches yet".into()),
            Ok(mut names) => {
                // Keep the current branch visible even in large repositories.
                if let Some(i) = names.iter().position(|name| *name == w.changes.branch) {
                    names[..=i].rotate_right(1);
                }
                p.branches = Some((Side::Switch, names));
            }
            Err(e) => p.wrong = Some(e),
        }
        p.done = None;
        true
    }

    /// Chooses a side of the branch review from the branches there are.
    pub fn open_branches(&mut self, side: Side, tx: &mut Tx) {
        let Some(r) = self.ws().and_then(|w| w.review(Kind::Branch)) else { return };
        let mut names = Vec::with_capacity(r.branches.len() + 1);
        if side == Side::Target {
            names.push(WORKTREE.to_owned());
        }
        names.extend(r.branches.iter().cloned());
        self.hover = None;
        self.palette = Some(Palette { branches: Some((side, names)), ..Palette::default() });
        tx.focus_when_shown(INPUT, false);
    }

    /// The branch on each side of the review that is open.
    fn reviewed_branches(&self) -> (String, String) {
        match self.ws().and_then(|w| w.review(Kind::Branch)) {
            Some(r) => match &r.against {
                Against::Branch { base, target } => (base.clone().unwrap_or_else(|| r.base.clone()), target.clone().unwrap_or_else(|| WORKTREE.into())),
                _ => Default::default(),
            },
            None => Default::default(),
        }
    }

    /// Shows the theme that is picked while one is being chosen, and the settings' again however
    /// that ends.
    pub fn update_preview(&mut self, tx: &mut Tx) -> bool {
        let picked = self.palette.as_ref().and_then(|p| p.themes.as_ref()?.get(p.rows.get(p.at)?.0).cloned());
        if picked == self.preview {
            return false;
        }
        // The one that shows already needs no loading.
        let same = picked.as_ref() == Some(&self.theme.name);
        self.preview = picked;
        let wrong = if same { None } else { self.apply_theme() };
        if let Some(p) = &mut self.palette {
            p.wrong = wrong;
            tx.scroll_into_view(format!("palette-row:{}", p.at));
        }
        true
    }

    fn list_files(&mut self) {
        if let Some(root) = self.ws().map(|w| w.root().clone()) {
            self.task(move || Msg::Files { files: search::files(&root), root });
        }
    }

    pub fn close_palette(&mut self, tx: &mut Tx) {
        self.palette = None;
        self.careted = None;
        tx.blur();
    }

    /// Matches again what changed since. Called before each view.
    pub fn update_palette(&mut self) -> bool {
        let recent = self.recent_files();
        let theme = self.cfg.theme.clone();
        let (base, target) = self.reviewed_branches();
        let served = self.palette.is_some() && self.served();
        let Some(p) = &mut self.palette else { return false };
        let now = (p.edit.text.clone(), p.files.is_some(), p.symbols.is_some(), served);
        if p.done.as_ref() == Some(&now) {
            return false;
        }
        let asked = p.mode() == Mode::Symbols && p.done.as_ref().is_none_or(|d| !d.0.starts_with('@'));
        let query = p.query().to_owned();
        p.served = served;
        p.rows = match p.mode() {
            Mode::Files => {
                let files = p.files.as_deref().unwrap_or_default();
                if query.is_empty() {
                    // Nothing typed: where you were, then the rest.
                    let mut first: Vec<usize> = recent.iter().filter_map(|r| files.iter().position(|f| f == r)).collect();
                    first.extend((0..files.len().min(SHOWN)).filter(|i| !recent.contains(&files[*i])).take(SHOWN));
                    first.into_iter().map(|i| (i, Vec::new())).collect()
                } else {
                    fuzzy::best(query.rsplit_once(':').filter(|x| x.1.chars().all(|c| c.is_ascii_digit())).map_or(&query, |x| x.0), files.iter().map(String::as_str), SHOWN)
                }
            }
            Mode::Commands => fuzzy::best(&query, commands(served).map(|d| d.title), SHOWN),
            Mode::Symbols => fuzzy::best(&query, p.symbols.iter().flatten().map(|s| s.name.as_str()), 500),
            // Nothing typed: in their own order.
            Mode::Themes if query.is_empty() => (0..p.themes.as_ref().map_or(0, Vec::len)).map(|i| (i, Vec::new())).collect(),
            Mode::Themes => fuzzy::best(&query, p.themes.iter().flatten().map(String::as_str), SHOWN),
            Mode::Branches if query.is_empty() => (0..p.branches.as_ref().map_or(0, |b| b.1.len()).min(500)).map(|i| (i, Vec::new())).collect(),
            Mode::Branches => fuzzy::best(&query, p.branches.iter().flat_map(|b| &b.1).map(String::as_str), SHOWN),
            Mode::Lines | Mode::Name => Vec::new(),
        };
        p.at = match &p.themes {
            // Nothing typed: the one in use, so that opening this changes nothing.
            Some(t) if query.is_empty() => p.rows.iter().position(|r| t[r.0] == theme).unwrap_or(0),
            _ => match &p.branches {
                Some((side, names)) if query.is_empty() && *side != Side::Switch => {
                    let now = if *side == Side::Base { &base } else { &target };
                    p.rows.iter().position(|r| names[r.0] == *now).unwrap_or(0)
                }
                _ => 0,
            },
        };
        p.done = Some(now);
        if asked && p.symbols.is_none() {
            self.ask_symbols();
        }
        true
    }

    fn palette_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        let Some(p) = &mut self.palette else { return false };
        let n = p.rows.len().max(1);
        match key {
            Key::Up => p.at = (p.at + n - 1) % n,
            Key::Down => p.at = (p.at + 1) % n,
            Key::Escape => {
                tx.instant();
                self.close_palette(tx);
                return true;
            }
            Key::Enter => {
                tx.instant();
                self.accept(tx);
                return true;
            }
            _ => return false,
        }
        tx.instant();
        tx.scroll_into_view(format!("palette-row:{}", p.at));
        true
    }

    fn accept(&mut self, tx: &mut Tx) {
        let Some(p) = &self.palette else { return };
        let row = p.rows.get(p.at).map(|r| r.0);
        match p.mode() {
            Mode::Files => {
                // "src/app.rs:40" goes to the line too.
                let line = p.query().rsplit_once(':').and_then(|x| x.1.parse::<usize>().ok());
                let file = row.and_then(|i| p.files.as_ref()?.get(i).cloned());
                let Some(file) = file else { return };
                self.close_palette(tx);
                self.go(&file, line.map(|l| l.saturating_sub(1)), false);
            }
            Mode::Commands => {
                let Some(action) = row.and_then(|i| commands(p.served).nth(i)).map(|d| d.action) else { return };
                self.close_palette(tx);
                self.perform(action, tx);
            }
            Mode::Themes => {
                let Some(name) = row.and_then(|i| p.themes.as_ref()?.get(i).cloned()) else { return };
                if let (_, Some(wrong)) = theme::load(&name, &config::dir().join("themes")) {
                    return self.say(wrong);
                }
                self.close_palette(tx);
                self.choose("appearance.theme", json!(name));
            }
            Mode::Branches => {
                let Some((side, name)) = row.and_then(|i| p.branches.as_ref().and_then(|(s, b)| Some((*s, b.get(i)?.clone())))) else { return };
                let root = p.switch_root.clone();
                self.close_palette(tx);
                if side == Side::Switch {
                    if self.ws().map(|w| w.root()) == root.as_ref() {
                        self.switch_branch(name);
                    }
                    return;
                }
                let Some(Against::Branch { base, target }) = self.ws().and_then(|w| w.review(Kind::Branch)).map(|r| r.against.clone()) else { return };
                let against = if side == Side::Base {
                    Against::Branch { base: Some(name), target }
                } else {
                    Against::Branch { base, target: (name != WORKTREE).then_some(name) }
                };
                self.open_review(against, tx);
            }
            Mode::Name => {
                let (Some(naming), typed) = (p.naming.clone(), p.edit.text.clone()) else { return };
                self.close_palette(tx);
                self.name_path(naming, &typed);
            }
            Mode::Lines => {
                let line = p.query().parse::<usize>().ok();
                let rel = self.doc().map(|d| d.rel.clone());
                let (Some(line), Some(rel)) = (line, rel) else { return };
                self.close_palette(tx);
                self.go(&rel, Some(line.saturating_sub(1)), false);
            }
            Mode::Symbols => {
                let line = row.and_then(|i| p.symbols.as_ref()?.get(i)).map(|s| s.line);
                let rel = self.doc().map(|d| d.rel.clone());
                let (Some(line), Some(rel)) = (line, rel) else { return };
                self.close_palette(tx);
                self.go(&rel, Some(line), false);
            }
        }
    }
}

/// `t` with the matched characters standing out.
fn marked(t: &str, places: &[usize], th: &Theme, rest: rune::Color) -> El {
    let spans = places.iter().filter_map(|&p| Some(Span::new(p, p + t.get(p..)?.chars().next()?.len_utf8()).color(th.accent).weight(650.0))).collect();
    rich(t, spans).color(rest).nowrap()
}

pub fn view(a: &App, th: &Theme, p: &Palette) -> El {
    let k = &th.kit;
    let input = text_input(&p.edit, k.ty.body).key(INPUT).label("Go to").single_line().w_full().color(th.fg).caret(th.fg, th.selection)
        .placeholder(if p.naming.is_some() { "Path in the project" } else if p.themes.is_some() { "Choose a theme" } else if let Some((side, _)) = &p.branches {
            match side { Side::Switch => "Switch to a local branch", Side::Base => "Compare with a branch", Side::Target => "Review a branch" }
        } else if p.served { "Go to a file, or type  > command   : line   @ symbol" } else { "Go to a file, or type  > command   : line" }, k.c.text_faint)
        .on_edit(|a: &mut App| &mut a.palette.get_or_insert_default().edit)
        .on_input_key(|a: &mut App, ev, tx: &mut Tx| !ev.mods.cmd && a.palette_key(&ev.key, tx));
    let mut list = col().key("palette-list").w_full().max_h(400.0).min_h(0.0).shrink().scroll(ScrollSpec::default()).px(ui::M).py(ui::M);
    let mode = p.mode();
    for (n, (i, places)) in p.rows.iter().enumerate() {
        let on = n == p.at;
        let mut line = ui::item(th, on, ui::ROW_LARGE).key(format!("palette-row:{n}")).role("option")
            .on_press(move |a: &mut App, tx: &mut Tx| {
                tx.instant();
                if let Some(p) = &mut a.palette {
                    p.at = n;
                }
                a.accept(tx);
            });
        line = match mode {
            Mode::Files => {
                let Some(path) = p.files.as_ref().and_then(|f| f.get(*i)) else { continue };
                let base = path.rfind('/').map_or(0, |i| i + 1);
                let (dir, name) = (path[..base].trim_end_matches('/'), &path[base..]);
                let (in_dir, in_name): (Vec<usize>, Vec<usize>) = places.iter().partition(|p| **p < base);
                let in_name: Vec<usize> = in_name.iter().map(|p| p - base).collect();
                let color = a.ws().and_then(|w| w.status(path, false)).map_or(th.fg, |s| th.status_color(s));
                line.child(rune::icon(crate::file_icons::file_icon(name, k.dark), ui::ICON).color(k.c.icon_muted))
                    .child(marked(name, &in_name, th, color).font(k.ty.ui_compact))
                    .child(marked(dir, &in_dir, th, k.c.text_faint).font(k.ty.small).grow(1.0).min_w(0.0).truncate())
            }
            Mode::Commands => {
                let Some(d) = commands(p.served).nth(*i) else { continue };
                line.child(marked(d.title, places, th, th.fg).font(k.ty.ui_compact).grow(1.0))
                    .child(text(a.keys.label(d.action).unwrap_or_default()).font(k.ty.small_medium).color(k.c.text_faint))
            }
            Mode::Symbols => {
                let Some(s) = p.symbols.as_ref().and_then(|s| s.get(*i)) else { continue };
                let indent = if p.query().is_empty() { s.depth as f32 * 14.0 } else { 0.0 };
                line.pl(ui::M + indent).child(text(s.kind).font(k.ty.small).color(th.accent).w(64.0))
                    .child(marked(&s.name, places, th, th.fg).font(k.ty.ui_compact).grow(1.0).min_w(0.0).truncate())
                    .child(text((s.line + 1).to_string()).font(k.ty.small).color(k.c.text_faint))
            }
            Mode::Themes => {
                let Some(name) = p.themes.as_ref().and_then(|t| t.get(*i)) else { continue };
                let note = match &p.wrong {
                    Some(e) if on => e.as_str(),
                    _ if *name == a.cfg.theme => "In use",
                    _ => "",
                };
                line.child(marked(name, places, th, th.fg).font(k.ty.ui_compact).grow(1.0).min_w(0.0).truncate())
                    .child(text(note).font(k.ty.small).color(if on && p.wrong.is_some() { th.warning } else { k.c.text_faint }).max_w(420.0).truncate())
            }
            Mode::Branches => {
                let (base, target) = a.reviewed_branches();
                let Some((side, name)) = p.branches.as_ref().and_then(|(s, b)| Some((*s, b.get(*i)?))) else { continue };
                let note = match side {
                    Side::Switch if a.ws().is_some_and(|w| w.changes.branch == *name) => "Current",
                    Side::Base if *name == base => "In use",
                    Side::Target if *name == target => "In use",
                    _ => "",
                };
                line.child(marked(name, places, th, th.fg).font(k.ty.ui_compact).grow(1.0).min_w(0.0).truncate())
                    .child(text(note).font(k.ty.small).color(k.c.text_faint))
            }
            Mode::Lines | Mode::Name => continue,
        };
        list = list.child(line);
    }
    let said = match mode {
        Mode::Lines => match (p.query().parse::<usize>(), a.doc().and_then(|d| d.content.as_ref())) {
            (_, None) => Some("Open a file first".to_owned()),
            (Ok(n), Some(_)) => Some(format!("Go to line {n}")),
            (_, Some(c)) => Some(format!("A line from 1 to {}", c.lines.len())),
        },
        Mode::Name => Some(match (crate::files::checked(&p.edit.text), &p.naming) {
            (Err(e), _) => e,
            (Ok(rel), Some(Naming::Rename(from))) if rel == *from => "Type another name".into(),
            (Ok(rel), Some(Naming::Rename(from))) => format!("Rename {from} to {rel}"),
            (Ok(rel), Some(Naming::Folder)) => format!("Make the folder {rel}"),
            (Ok(rel), _) => format!("Make the file {rel}"),
        }),
        Mode::Branches if p.switch_root.is_some() && p.branches.as_ref().is_some_and(|(_, b)| b.is_empty()) =>
            Some(p.wrong.clone().unwrap_or_else(|| "Listing local branches…".into())),
        Mode::Files if p.files.is_none() && a.ws().is_some() => Some("Listing files".into()),
        Mode::Symbols if p.served && p.symbols.is_none() => Some("No symbols yet".into()),
        _ if p.rows.is_empty() => Some("Nothing matches".into()),
        _ => None,
    };
    if let Some(s) = said {
        list = list.child(row().h(ui::ROW_LARGE).px(ui::M).center_y().child(text(s).font(k.ty.ui_compact).color(k.c.text_faint)));
    }
    // What the keys do, quietly.
    let (enter, escape) = match mode {
        Mode::Themes => ("keep", "undo"),
        Mode::Commands => ("run", "close"),
        Mode::Branches => ("choose", "close"),
        Mode::Name => (if matches!(p.naming, Some(Naming::Rename(_))) { "rename" } else { "make" }, "close"),
        _ => ("go", "close"),
    };
    let foot = row().w_full().h(ui::BAR).px(ui::XL).gap(ui::XL).center_y().border_sides([1.0, 0.0, 0.0, 0.0], th.border)
        .child(ui::key_hint(th, "↑↓", "choose")).child(ui::key_hint(th, "↩", enter)).child(ui::key_hint(th, "esc", escape));
    let card = ui::card(th).key("palette").w_full().max_w(640.0).min_h(0.0).shrink()
        .on_press(|_: &mut App| ())
        .child(row().w_full().h(48.0).px(ui::XL).center_y().child(input))
        .child(el().w_full().h(1.0).fill(th.border))
        .child(list.scroll_bar(k))
        .child(foot);
    col().key("palette-scrim").absolute(0.0, 0.0).w_full().h_full().pt(84.0).pb(ui::XL).px(ui::XL).items_center()
        .on_press(|a: &mut App, tx: &mut Tx| { tx.instant(); a.close_palette(tx) })
        .child(card)
}
