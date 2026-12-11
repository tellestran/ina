//! What the window shows.

use rune::{Cursor, Cx, Drag, El, GrowthSpec, Icon, PointerEvent, ScrollSpec, Span, TextStyle, Tx, WheelEvent, col, el, icon, rich, row, spacer, text};
use rune_kit::syntax::Syntax;
use rune_kit::diff::DiffView;
use rune_kit::{Markdown, ScrollBar, Tree, TreeItem};

use crate::app::{App, EditorTab, SidebarTab};
use crate::doc::{self, Doc, MAX_COLUMNS, Mark};
use crate::lsp;
use crate::review::{Against, Kind, Review};
use crate::settings;
use crate::settings::keymap::Action;
use crate::terminal;
use crate::theme::Theme;
use crate::ui::{self, icon_button as button};
use crate::palette::Side;
use crate::paths::Row;
use crate::workspace::{Node, ServerState, Workspace};

macro_rules! icons {
    ($($name:ident $body:literal)*) => { $(static $name: Icon = Icon { name: stringify!($name), view: 16.0, body: $body };)* };
}
icons! {
    SIDEBAR r#"<path d="M2.5 3h11v10h-11zM6.5 3v10" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    PANEL r#"<path d="M2.5 3h11v10h-11zM2.5 9.5h11" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    GEAR r#"<path d="M2.5 5h6M12 5h1.5M2.5 11h1.5M7.5 11h6" stroke="currentColor" stroke-width="1.2"/><circle cx="10.2" cy="5" r="1.7" fill="none" stroke="currentColor" stroke-width="1.2"/><circle cx="5.7" cy="11" r="1.7" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    LENS r#"<circle cx="7" cy="7" r="4" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M10 10l3.5 3.5" stroke="currentColor" stroke-width="1.2" fill="none"/>"#
    BRANCH r#"<circle cx="5" cy="4" r="1.6" fill="none" stroke="currentColor" stroke-width="1.2"/><circle cx="5" cy="12" r="1.6" fill="none" stroke="currentColor" stroke-width="1.2"/><circle cx="11.5" cy="5.5" r="1.6" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M5 5.6v4.8M11.5 7.1c0 2.4-3 2.4-6.2 3.4" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    CHEVRON r#"<path d="M6 3.5l4.5 4.5L6 12.5" fill="none" stroke="currentColor" stroke-width="1.5"/>"#
    CHEVRON_DOWN r#"<path d="M3.5 6l4.5 4.5L12.5 6" fill="none" stroke="currentColor" stroke-width="1.5"/>"#
    TERM r#"<path d="M3 4.5l3.5 3.5L3 11.5M8 12h5" fill="none" stroke="currentColor" stroke-width="1.3"/>"#
    PLUS r#"<path d="M8 3.5v9M3.5 8h9" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    MINUS r#"<path d="M3.5 8h9" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    SPLIT r#"<rect x="2.5" y="3.5" width="11" height="9" rx="1" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M8 3.5v9" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
    CLOSE r#"<path d="M4.5 4.5l7 7M11.5 4.5l-7 7" fill="none" stroke="currentColor" stroke-width="1.2"/>"#
}

pub fn code_font(a: &App) -> TextStyle {
    TextStyle::new(a.code_size(), 400.0).family(a.mono).lh(a.line_height())
}

fn term_font(a: &App) -> TextStyle {
    let s = (a.cfg.terminal_font_size + a.zoom).clamp(6.0, 48.0);
    let mut f = TextStyle::new(s, 400.0).family(a.mono).lh((s * 1.3).round());
    f.features = "'calt' 0, 'liga' 0";
    f
}

pub fn view(a: &App, cx: &mut Cx<App>) -> El {
    let th = &a.theme;
    let mut body = row().w_full().grow(1.0).min_h(0.0);
    if a.saved.sidebar {
        body = body.child(sidebar(a, th)).child(grip(th, "sidebar-grip", true, |a| a.saved.sidebar_width, |a, w, dx, _| a.saved.sidebar_width = (w + dx).clamp(160.0, 640.0)));
    }
    body = body.child(main(a, th, cx.titlebar_inset()));
    let root = col().w_full().h_full().fill(th.bg).child(body).child(status(a, th));
    let card = a.hover.as_ref().filter(|h| a.shown_code().is_some_and(|d| d.path == h.path)).and_then(|h| Some((h, h.text.as_ref()?))).map(|(h, t)| {
        // Touching the line, so that the pointer gets in without crossing another.
        let room = h.at.room.clamp(60.0, 320.0);
        let card = ui::card(th).key("hover-card").w_full().max_h(room)
            .preserve_focus_on_press(true).on_press(|_: &mut App| ())
            .on_hover_change(|a: &mut App, inside: bool, tx: &mut Tx| a.in_card(inside, tx))
            .child(col().key("hover-text").w_full().max_h(room).scroll(ScrollSpec::default()).px(ui::L).py(ui::M)
                .child(Markdown::new(t.as_str()).selectable(true).build(&th.kit)).scroll_bar(&th.kit));
        let y = if h.at.above { h.at.top - room } else { h.at.bottom };
        let at = col().key("hover-at").absolute(h.at.x, y).w(520.0);
        if h.at.above { at.h(room).justify_end().child(card) } else { at.child(card) }
    });
    // Always through `root`: with another element at the top everything under it would remount.
    // Before the focused element, so Tab and the like can be shortcuts anywhere.
    let palette = a.palette.as_ref().map(|p| crate::palette::view(a, th, p));
    rune_kit::root(root, palette.into_iter().chain(card))
        .on_drop_files(|a: &mut App, paths, _: &mut Tx| a.dropped(paths)).on_key_preview(|a: &mut App, ev, tx: &mut Tx| a.key(ev, tx))
}

/// A line to drag. `size` is what it changes, and `moved` the new size from it and the drag so far.
fn grip(th: &Theme, key: &'static str, vertical: bool, size: fn(&App) -> f32, moved: fn(&mut App, f32, f32, f32)) -> El {
    let g = el().key(key).fill(th.border).cursor(if vertical { Cursor::ResizeColumn } else { Cursor::ResizeRow });
    let hit = el().key(format!("{key}-hit")).cursor(if vertical { Cursor::ResizeColumn } else { Cursor::ResizeRow })
        .on_drag(move |a: &mut App, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            match d.phase {
                rune::Phase::Down => d.data = size(a),
                rune::Phase::Move => moved(a, d.data, d.dx, d.dy),
                rune::Phase::Up => a.save(),
            }
        });
    if vertical {
        g.w(1.0).h_full().child(hit.absolute(-3.0, 0.0).w(7.0).h_full())
    } else {
        g.h(1.0).w_full().child(hit.absolute(0.0, -3.0).h(7.0).w_full())
    }
}

fn sidebar(a: &App, th: &Theme) -> El {
    let top = row().w_full().h(ui::TITLE).window_drag().center_y().pr(ui::M).gap(ui::XS).child(spacer())
        .child(button(th, "quick-open".into(), &LENS, &a.keys.hint("Go to a file", Action::QuickOpen), |a, tx| a.open_palette("", tx)))
        .child(button(th, "open-project".into(), &PLUS, &a.keys.hint("Open a project", Action::OpenProject), |a, tx| a.pick_project(tx)));
    let mut trees = col().key("worktrees").w_full().px(ui::M).pb(ui::M);
    let blocks = project_blocks(a);
    let lift = a.lift.as_ref().map(|(m, dy)| (m, *dy, landing(&blocks, m, *dy)));
    // Only the worktrees shown take ⌘1 to ⌘9, so folding a project frees its numbers.
    let mut number = 0;
    for (b, (main, spaces, _)) in blocks.iter().enumerate() {
        let folded = a.saved.folded.contains(main);
        let name = main.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let (fold, drag, close) = (main.clone(), main.clone(), main.clone());
        let head = ui::item(th, false, ui::ROW).key(format!("project:{}", main.display())).role("button").label(name.clone())
            .help(format!("{}\nDrag to reorder", main.display()))
            .on_press_tx(move |a: &mut App, tx: &mut Tx| {
                tx.instant();
                match a.saved.folded.iter().position(|p| *p == fold) {
                    Some(i) => { a.saved.folded.remove(i); }
                    None => a.saved.folded.push(fold.clone()),
                }
                a.save();
            })
            // Past a click's slop a press is no longer a click, so the same row folds and drags.
            .on_drag(move |a: &mut App, d: &mut Drag, tx: &mut Tx| match d.phase {
                rune::Phase::Down => {}
                rune::Phase::Move => {
                    if a.lift.is_some() || d.dy.abs() > 4.0 {
                        tx.animated();
                        a.lift = Some((drag.clone(), d.dy));
                    }
                }
                rune::Phase::Up => {
                    if let Some((m, dy)) = a.lift.take() {
                        tx.animated();
                        if !d.cancelled() && let Some((_, to)) = landing(&project_blocks(a), &m, dy) {
                            a.move_project(&m, to);
                        }
                    }
                }
            })
            .child(ui::lead(icon(if folded { &CHEVRON } else { &CHEVRON_DOWN }, 10.0).color(th.kit.c.icon_faint)))
            .child(ui::heading(th, name.clone()).grow(1.0).min_w(0.0).truncate())
            .child(button(th, format!("close-{name}-{b}"), &CLOSE, "Remove from Ina", move |a, _| a.close_project(&close)).opacity(0.5));
        let mut block = col().key(format!("block:{}", main.display())).w_full().child(head);
        if !folded {
            for i in spaces.clone() {
                number += 1;
                block = block.child(worktree(th, &a.keys, &a.spaces[i], number, i == a.active));
            }
        }
        // The one held follows the pointer; those it passes step aside by its height.
        block = match lift {
            Some((m, dy, _)) if m == main => th.kit.elevate(block.offset(0.0, dy).offset_motion(rune::Anim::INSTANT).raise().fill(th.sidebar).radius(ui::ROUND), &th.kit.elevation.raised),
            Some((_, _, Some((from, to)))) => {
                let h = blocks[from].2;
                let shift = if b > from && b <= to { -h } else if b < from && b >= to { h } else { 0.0 };
                block.offset(0.0, shift)
            }
            _ => block,
        };
        trees = trees.child(block);
    }
    let trees = trees.h(worktrees_height(a)).scroll(ScrollSpec::default());
    let n = a.ws().map_or(0, |w| w.changes.files.len());
    let seg = |t: SidebarTab, key: &'static str, label: &str, n: Option<usize>| -> (&'static str, String, Option<usize>, bool, ui::Press) {
        (key, label.into(), n, a.tab == t, Box::new(move |a, tx| if t == SidebarTab::Search { a.open_search(tx) } else { a.tab = t }))
    };
    let tabs = col().w_full().px(ui::M).py(ui::M).child(ui::counted_segments(th, vec![
        seg(SidebarTab::Files, "tab-files", "Files", None),
        seg(SidebarTab::Changes, "tab-changes", "Changes", (n > 0).then_some(n)),
        seg(SidebarTab::Search, "tab-search", "Search", None),
    ]).w_full());
    let list = match a.tab {
        SidebarTab::Files => files(a, th),
        SidebarTab::Changes => changes(a, th),
        SidebarTab::Search => found(a, th),
    };
    col().key("sidebar").w(a.saved.sidebar_width).h_full().fill(th.sidebar).child(top).child(trees)
        .child(grip(th, "worktrees-grip", false, worktrees_height, |a, h, _, dy| a.saved.worktrees_height = (h + dy).clamp(ui::ROW, 1200.0)))
        .child(tabs)
        .child(col().w_full().grow(1.0).min_h(0.0).child(list))
}

/// Each project in the sidebar: its folder, the places in `spaces` of its worktrees, and how tall it is drawn.
pub fn project_blocks(a: &App) -> Vec<(std::path::PathBuf, std::ops::Range<usize>, f32)> {
    let mut out: Vec<(std::path::PathBuf, std::ops::Range<usize>, f32)> = Vec::new();
    for (i, w) in a.spaces.iter().enumerate() {
        match out.last_mut() {
            Some(b) if b.0 == w.tree.main => b.1.end = i + 1,
            _ => out.push((w.tree.main.clone(), i..i + 1, 0.0)),
        }
    }
    for b in &mut out {
        let rows = if a.saved.folded.contains(&b.0) { 0 } else { b.1.len() };
        b.2 = (1 + rows) as f32 * ui::ROW;
    }
    out
}

/// Where project `main`, dragged `dy` from its place, would land: its place and the place among
/// the others its middle has passed the middles of.
pub fn landing(blocks: &[(std::path::PathBuf, std::ops::Range<usize>, f32)], main: &std::path::Path, dy: f32) -> Option<(usize, usize)> {
    let from = blocks.iter().position(|b| b.0 == main)?;
    let tops: Vec<f32> = blocks.iter().scan(0.0, |y, b| { let t = *y; *y += b.2; Some(t) }).collect();
    let middle = tops[from] + blocks[from].2 / 2.0 + dy;
    let to = (0..blocks.len()).filter(|&j| j != from && tops[j] + blocks[j].2 / 2.0 < middle).count();
    Some((from, to))
}

/// How tall the projects and their worktrees are, all shown.
fn content_height(a: &App) -> f32 {
    let mut rows = 0;
    let mut last = None;
    for w in &a.spaces {
        rows += usize::from(last != Some(&w.tree.main)) + usize::from(!a.saved.folded.contains(&w.tree.main));
        last = Some(&w.tree.main);
    }
    ui::M + rows as f32 * ui::ROW
}

/// Only as tall as what it holds, and no taller than it was dragged to.
fn worktrees_height(a: &App) -> f32 {
    content_height(a).min(a.saved.worktrees_height)
}

/// A worktree's row; `number` is its place among those shown, from 1, which ⌘1 to ⌘9 go by.
fn worktree(th: &Theme, keys: &settings::keymap::Keymap, w: &Workspace, number: usize, on: bool) -> El {
    let k = &th.kit;
    let root = w.root().clone();
    let label = if w.changes.branch.is_empty() || w.changes.branch.starts_with('(') { w.tree.label.clone() } else { w.changes.branch.clone() };
    let mut e = ui::item(th, on, ui::ROW).key(format!("worktree:{}", root.display())).role("button").label(label.clone()).help(root.display().to_string())
        .on_press_tx(move |a: &mut App, tx| {
            tx.instant();
            if let Some(i) = a.spaces.iter().position(|w| *w.root() == root) {
                a.activate(i);
            }
        })
        .child(ui::lead(icon(&BRANCH, ui::ICON_SMALL).color(if on { th.accent } else { k.c.icon_faint })))
        .child(text(label).font(k.ty.ui_compact).color(if on { th.fg } else { th.sidebar_fg }).grow(1.0).min_w(0.0).truncate());
    // A bell says more than something running: it wants you.
    if w.terms.iter().any(|t| t.bell) {
        e = e.child(ui::dot(th.warning).help("A terminal here rang its bell"));
    } else if w.busy_terms() > 0 {
        e = e.child(ui::dot(th.added).help("Something is running here"));
    }
    if !w.changes.files.is_empty() {
        e = e.child(ui::pill(th, w.changes.files.len().to_string(), th.modified));
    }
    if let Some(key) = (number <= 9).then(|| keys.label(Action::Worktree(number as u8))).flatten() {
        e = e.child(ui::note(th, key));
    }
    e
}

/// A file's colour, by what it holds, from the theme's own.
pub fn file_color(th: &Theme, name: &str) -> rune::Color {
    let kind = match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "ts" | "tsx" | "mts" | "cts" | "go" | "c" | "h" | "cpp" | "py" | "css" | "scss" => Syntax::Function,
        "js" | "jsx" | "mjs" | "cjs" | "json" | "json5" | "jsonc" => Syntax::Attribute,
        "rs" | "html" | "svelte" | "vue" | "swift" | "rb" | "java" | "kt" => Syntax::Number,
        "md" | "mdx" | "txt" | "toml" | "yaml" | "yml" | "ini" => Syntax::Type,
        "sh" | "zsh" | "bash" | "fish" | "sql" | "csv" => Syntax::String,
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" | "icns" | "pdf" | "mp4" => Syntax::Keyword,
        _ => return th.kit.c.icon_muted,
    };
    th.syntax.color(kind)
}

fn files(a: &App, th: &Theme) -> El {
    if !a.ws().is_some_and(|w| w.listed) {
        return el();
    }
    let t = a.theme.clone();
    // The row callback gets no state: what it needs of the changes comes along.
    let (changes, ignored): (std::collections::HashMap<String, _>, Vec<String>) = a.ws().map(|w| {
        let shown = (0..w.files.visible_len()).filter_map(|i| w.files.row(i));
        let (mut c, mut g) = (std::collections::HashMap::new(), Vec::new());
        for (n, r) in shown {
            if let Some(s) = w.status(r.id, n.dir) {
                c.insert(r.id.to_owned(), s);
            } else if w.ignored(r.id) {
                g.push(r.id.to_owned());
            }
        }
        (c, g)
    }).unwrap_or_default();
    let ignored: std::collections::HashSet<String> = ignored.into_iter().collect();
    let mut style = rune_kit::TreeStyle::from_kit(&th.kit).hover(th.hover).radius(ui::ROUND).gap(ui::M).chevron_only_folders(true);
    style.row_height = 24.0;
    style.padding = ui::M;
    style.selected = th.sidebar_selected;
    let tree = Tree::new(
        |a: &App| &a.spaces[a.active].files,
        |a: &mut App| { let i = a.active; &mut a.spaces[i].files },
        |n: &Node| n.name.as_str(),
    )
    .row(move |n, r| {
        let mut item = TreeItem::new(n.name.clone());
        if !n.dir {
            item = item.icon(rune_kit::file_icon(&n.name)).icon_color(file_color(&t, &n.name));
        }
        match changes.get(r.id) {
            Some(&s) => {
                let c = t.status_color(s);
                item = item.label_color(c);
                let end = if n.dir { ui::dot(c.alpha(0.8)) } else { text(s.letter()).font(t.kit.ty.small_medium).color(c) };
                item.trailing(end)
            }
            None if ignored.contains(r.id) => item.label_color(t.ignored),
            None => item.label_color(t.sidebar_fg),
        }
    })
    .style(style)
    .name("Files")
    .scroll_bar(true)
    .on_toggle(|a: &mut App, id, open, tx| {
        tx.instant();
        if let Some(w) = a.ws_mut() {
            w.toggled(id, open);
        }
    })
    .on_select(|a: &mut App, id, tx| {
        tx.instant();
        let file = a.ws().is_some_and(|w| w.files.get(id).is_some_and(|n| !n.dir));
        if file {
            a.open(id, true, false);
            // Going through the tree with the arrows goes on.
            a.take_caret &= !tx.by_keys();
        }
    })
    .on_menu(|a: &mut App, id, at, tx| a.path_menu(id, at, tx))
    .on_open(|a: &mut App, id, tx| {
        tx.instant();
        a.open(id, false, false);
    })
    .build(a, &th.kit)
    .h_full();
    col().w_full().h_full().px(ui::M).child(tree)
}

/// Where a row of the changes tab is: the staged, then the rest, then the commits.
#[derive(Clone, Copy)]
enum Slot { Heading(bool), Change(bool, usize), Nothing, Commits, Commit(usize) }

fn slot(w: &Workspace, commits: bool, i: usize) -> Slot {
    let (s, u) = (w.staged_shown.rows.len(), w.changes_shown.rows.len());
    let mut sections = Vec::with_capacity(2);
    if s > 0 { sections.push((true, s)); }
    if u > 0 { sections.push((false, u)); }
    let mut at = i;
    for (staged, n) in sections.iter().copied() {
        if at == 0 { return Slot::Heading(staged) }
        if at <= n { return Slot::Change(staged, at - 1) }
        at -= n + 1;
    }
    if sections.is_empty() {
        if at == 0 { return Slot::Nothing }
        at -= 1;
    }
    match at {
        0 if !w.commits.is_empty() => Slot::Commits,
        k if commits && k <= w.commits.len() => Slot::Commit(k - 1),
        _ => Slot::Nothing,
    }
}

fn changes(a: &App, th: &Theme) -> El {
    let Some(w) = a.ws() else { return el() };
    let t = a.theme.clone();
    let (s, u) = (w.staged_shown.rows.len(), w.changes_shown.rows.len());
    let top = match (s, u) { (0, 0) => 1, (0, n) | (n, 0) => n + 1, (s, u) => s + u + 2 };
    let shown = if a.saved.commits { w.commits.len() } else { 0 };
    let count = top + if w.commits.is_empty() { 0 } else { 1 + shown };
    let rows = col().key("change-rows").w_full().pb(ui::L).growth(GrowthSpec::default()).virtual_rows(count, ui::ROW,
        move |a: &App, i| {
            let Some(w) = a.ws() else { return format!("row{i}").into() };
            match slot(w, a.saved.commits, i) {
                Slot::Heading(staged) => if staged { "staged-heading" } else { "changes-heading" }.into(),
                Slot::Change(staged, k) => {
                    let pre = if staged { "staged:" } else { "" };
                    match &section(w, staged).rows[k] {
                        Row::Dir { id, .. } => format!("{pre}dir:{id}").into(),
                        Row::File { path, .. } => format!("{pre}{path}").into(),
                        Row::Hit { i, .. } => format!("{pre}row{i}").into(),
                    }
                }
                Slot::Commits => "commits-heading".into(),
                Slot::Commit(k) => w.commits.get(k).map_or(format!("row{i}"), |c| c.id.clone()).into(),
                Slot::Nothing => format!("row{i}").into(),
            }
        },
        move |a: &App, i| {
            let Some(w) = a.ws() else { return el() };
            match slot(w, a.saved.commits, i) {
                Slot::Heading(staged) => section_heading(&t, w, staged),
                Slot::Change(staged, k) => change(a, &t, w, staged, k),
                Slot::Commits => commits_heading(&t, a.saved.commits, w.commits.len()),
                Slot::Commit(k) => commit(a, &t, w, k),
                Slot::Nothing if i == 0 => row().w_full().h(ui::ROW).px(ui::XL).center_y().child(ui::heading(&t, "Nothing uncommitted")),
                Slot::Nothing => el(),
            }
        });
    let message = ui::typed(th, "commit-message", &w.commit_message, "Commit message")
        .on_edit(|a: &mut App| a.spaces.get_mut(a.active).map_or(&mut a.detached_edit, |w| &mut w.commit_message))
        .on_input_key(|a: &mut App, ev, _: &mut Tx| {
            if ev.key == rune::Key::Enter { a.commit_staged(); true } else { false }
        });
    let composer = row().w_full().px(ui::M).py(ui::S).gap(ui::S).center_y()
        .child(ui::frame(th, w.commit_message.focused, false).grow(1.0).min_w(0.0).px(ui::M).child(message))
        .child(ui::action(th, "commit-staged", "Commit", |a, _| a.commit_staged()));
    col().w_full().h_full().child(composer).child(ui::scrolls(th, "changes", rows))
}

fn section(w: &Workspace, staged: bool) -> &crate::paths::Shown {
    if staged { &w.staged_shown } else { &w.changes_shown }
}

/// Over the staged changes or the rest, with a button that moves them all to the other.
fn section_heading(t: &Theme, w: &Workspace, staged: bool) -> El {
    let (label, n) = if staged { ("Staged Changes", w.changes.staged.len()) } else { ("Changes", w.changes.unstaged.len()) };
    let all = if staged { button(t, "unstage-all".into(), &MINUS, "Unstage all changes", |a, _| {
        let paths = a.ws().map(|w| w.changes.staged.keys().cloned().collect()).unwrap_or_default();
        a.stage(paths, false);
    }) } else { button(t, "stage-all".into(), &PLUS, "Stage all changes", |a, _| {
        let paths = a.ws().map(|w| w.changes.unstaged.keys().cloned().collect()).unwrap_or_default();
        a.stage(paths, true);
    }) };
    row().w_full().h(ui::ROW).pl(ui::M + ui::M).pr(ui::M).gap(ui::M).center_y()
        .child(ui::heading(t, label).grow(1.0).min_w(0.0))
        .child(ui::note(t, n.to_string()))
        .child(all)
}

/// A folder in the changes or a search's results; pressing it opens or closes it.
fn folder(t: &Theme, key: String, id: &str, name: &str, depth: u16, open: bool, color: rune::Color, toggle: fn(&mut App, &str)) -> El {
    let id = id.to_owned();
    let e = ui::item(t, false, ui::ROW).key(key).role("button").label(name.to_owned()).pl(ui::M + f32::from(depth) * ui::INDENT)
        .on_press_tx(move |a: &mut App, tx: &mut Tx| { tx.instant(); toggle(a, &id) })
        .child(ui::lead(icon(if open { &CHEVRON_DOWN } else { &CHEVRON }, 10.0).color(t.kit.c.icon_faint)))
        .child(text(name.to_owned()).font(t.kit.ty.ui_compact).color(color).grow(1.0).min_w(0.0).truncate());
    row().w_full().px(ui::M).child(e.grow(1.0).min_w(0.0))
}

/// Stages what a row of the changes holds, or takes it out of the index.
fn move_button(t: &Theme, staged: bool, path: &str) -> El {
    let paths = vec![path.to_owned()];
    if staged {
        button(t, format!("unstage:{path}"), &MINUS, "Unstage changes", move |a, _| a.stage(paths.clone(), false))
    } else {
        button(t, format!("stage:{path}"), &PLUS, "Stage changes", move |a, _| a.stage(paths.clone(), true))
    }
}

fn change(a: &App, t: &Theme, w: &Workspace, staged: bool, i: usize) -> El {
    let (path, depth) = match section(w, staged).rows.get(i) {
        Some(Row::File { path, depth, .. }) => (path, *depth),
        Some(Row::Dir { id, name, depth, open }) => {
            let c = w.changes.folders.get(id).map_or(t.sidebar_fg, |&s| t.status_color(s));
            let toggle: fn(&mut App, &str) = if staged {
                |a, id| { let tree = a.cfg.changes_tree; if let Some(w) = a.ws_mut() { w.staged_shown.toggle(id); w.show_changes(tree); } }
            } else {
                |a, id| { let tree = a.cfg.changes_tree; if let Some(w) = a.ws_mut() { w.changes_shown.toggle(id); w.show_changes(tree); } }
            };
            let key = format!("{}dir:{id}", if staged { "staged:" } else { "" });
            return folder(t, key, id, name, *depth, *open, c, toggle).center_y().pr(ui::M).child(move_button(t, staged, id));
        }
        _ => return el(),
    };
    let side = if staged { &w.changes.staged } else { &w.changes.unstaged };
    let Some(&s) = side.get(path) else { return el() };
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let dir = if a.cfg.changes_tree { "" } else { dir };
    let on = a.doc().is_some_and(|d| d.rel == *path);
    let (c, p, kept, menu) = (t.status_color(s), path.clone(), path.clone(), path.clone());
    let e = ui::item(t, on, ui::ROW).role("button").label(path.clone()).pl(ui::M + f32::from(depth) * ui::INDENT)
        .on_press_tx(move |a: &mut App, tx| { tx.instant(); a.open(&p, true, true) })
        // Twice keeps it, as in the files.
        .on_double_press_tx(move |a: &mut App, tx| { tx.instant(); a.open(&kept, false, true) })
        .on_secondary_press(move |a: &mut App, at, tx: &mut Tx| a.path_menu(&menu, at, tx))
        .child(icon(rune_kit::file_icon(name), ui::ICON).color(file_color(t, name)))
        .child(text(name).font(t.kit.ty.ui_compact).color(c).truncate())
        .child(text(dir).font(t.kit.ty.small).color(t.kit.c.text_faint).grow(1.0).min_w(0.0).truncate())
        .child(text(s.letter()).font(t.kit.ty.small_medium).color(c));
    row().w_full().px(ui::M).center_y().child(e.grow(1.0).min_w(0.0)).child(move_button(t, staged, path))
}

/// Over the commits, set apart from the changes; pressing it shows or hides them.
fn commits_heading(t: &Theme, open: bool, n: usize) -> El {
    let e = ui::item(t, false, ui::ROW).key("commits").role("button").label("Commits")
        .on_press_tx(|a: &mut App, tx: &mut Tx| { tx.instant(); a.saved.commits = !a.saved.commits; a.save() })
        .child(ui::lead(icon(if open { &CHEVRON_DOWN } else { &CHEVRON }, 10.0).color(t.kit.c.icon_faint)))
        .child(ui::heading(t, "Commits").grow(1.0))
        .child(ui::note(t, n.to_string()));
    col().w_full().pt(ui::S).child(col().w_full().px(ui::M).pt(ui::S).border_sides([1.0, 0.0, 0.0, 0.0], t.border).child(e))
}

fn commit(a: &App, t: &Theme, w: &Workspace, i: usize) -> El {
    let Some(c) = w.commits.get(i) else { return el() };
    let on = a.editor_tab == EditorTab::Review(Kind::Commit) && w.review(Kind::Commit).is_some_and(|r| matches!(&r.against, Against::Commit(id, _) if *id == c.id));
    let what = Against::Commit(c.id.clone(), format!("{}, {} {}", c.subject, c.author, c.when));
    let e = ui::item(t, on, ui::ROW).key(format!("commit:{i}")).role("button").label(c.subject.clone())
        .help(format!("{}\n{}, {}", c.subject, c.author, c.when));
    // What isn't on the upstream yet stands out.
    let ahead = (i as u32) < w.changes.ahead_behind.0;
    row().w_full().px(ui::M).child(e
        .on_press_tx(move |a: &mut App, tx: &mut Tx| { tx.instant(); a.open_review(what.clone(), tx) })
        .child(ui::lead(ui::dot(if ahead { t.accent } else { t.kit.c.icon_faint })))
        .child(text(c.subject.clone()).font(t.kit.ty.ui_compact).color(t.sidebar_fg).grow(1.0).min_w(0.0).truncate())
        .child(ui::note(t, c.when.replace(" ago", "")).nowrap()))
}

/// The results of a search of the project.
fn found(a: &App, th: &Theme) -> El {
    let (k, s) = (&th.kit, &a.search);
    let input = ui::frame(th, s.edit.focused, false).w_full().px(ui::M).gap(ui::M)
        .child(ui::lead(icon(&LENS, ui::ICON_SMALL).color(k.c.icon_faint)))
        .child(ui::typed(th, "search-input", &s.edit, "Search the project")
            .on_edit(|a: &mut App| &mut a.search.edit)
            .on_input_key(|a: &mut App, ev, tx: &mut Tx| match ev.key {
                rune::Key::Enter => { a.search_now(); true }
                rune::Key::Escape => { tx.blur(); true }
                _ => false,
            }));
    let files = s.results.iter().zip(s.results.iter().skip(1)).filter(|(a, b)| a.path != b.path).count() + usize::from(!s.results.is_empty());
    let said = if s.busy {
        "Searching".to_owned()
    } else if s.title.is_empty() {
        String::new()
    } else if s.results.is_empty() {
        format!("Nothing for “{}”", s.title)
    } else {
        let more = if s.more { "The first " } else { "" };
        format!("{}{more}{} in {files} file{}", if s.edit.text == s.title { String::new() } else { format!("{}: ", s.title) }, s.results.len(), if files == 1 { "" } else { "s" })
    };
    let t = a.theme.clone();
    let rows = col().key("found-rows").w_full().growth(GrowthSpec::default()).virtual_rows(s.shown.rows.len(), 24.0,
        |a: &App, i| match a.search.shown.rows.get(i) {
            Some(Row::Dir { id, .. }) => format!("D{id}").into(),
            Some(Row::File { path, .. }) => format!("P{path}").into(),
            Some(Row::Hit { i, .. }) => format!("F{i}").into(),
            None => format!("R{i}").into(),
        },
        move |a: &App, i| {
            let k = &t.kit;
            let indent = |depth: u16| ui::M + f32::from(depth) * ui::INDENT;
            match a.search.shown.rows.get(i) {
                Some(Row::Dir { id, name, depth, open }) => folder(&t, format!("dir:{id}"), id, name, *depth, *open, t.sidebar_fg, |a, id| {
                    a.search.shown.toggle(id);
                    a.search.show(a.cfg.search_tree);
                }),
                Some(Row::File { path, depth, .. }) => {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    let dir = if a.cfg.search_tree { "" } else { path[..path.len() - name.len()].trim_end_matches('/') };
                    row().w_full().px(ui::M).child(row().w_full().h(ui::ROW).pl(indent(*depth)).pr(ui::M).gap(ui::M).center_y()
                        .child(icon(rune_kit::file_icon(name), ui::ICON).color(file_color(&t, name)))
                        .child(text(name).font(k.ty.ui_compact).color(t.fg).nowrap())
                        .child(text(dir).font(k.ty.small).color(k.c.text_faint).grow(1.0).min_w(0.0).truncate()))
                }
                Some(&Row::Hit { i, depth }) => {
                    let Some(f) = a.search.results.get(i) else { return el() };
                    // Where the match is in what's shown of its line.
                    let len = f.hit.end - f.hit.start;
                    let spans = (len > 0).then(|| Span::new(f.at, f.at + len).bg(t.accent.alpha(0.28), 0.0).color(t.fg)).into_iter().collect();
                    let (path, line) = (f.path.clone(), f.hit.line);
                    let mut mono = k.ty.mono;
                    mono.family = a.mono;
                    row().w_full().px(ui::M).child(ui::item(&t, false, ui::CONTROL).key(format!("found:{i}")).role("button").label(format!("{}:{}", f.path, line + 1)).pl(indent(depth))
                        .on_press_tx(move |a: &mut App, tx| { tx.instant(); a.go(&path, Some(line), true) })
                        .child(row().w(34.0).justify_end().child(text((line + 1).to_string()).font(k.ty.small).color(k.c.text_faint).nowrap()))
                        .child(rich(f.text.clone(), spans).font(mono).color(t.sidebar_fg).grow(1.0).min_w(0.0).truncate()))
                }
                None => el(),
            }
        }).virtual_rows_version((s.shown.version, s.title.clone()));
    col().w_full().h_full()
        .child(col().w_full().px(ui::M).gap(ui::M).pb(ui::M).child(input).children((!said.is_empty()).then(|| ui::note(th, said).px(ui::M))))
        .child(ui::scrolls(th, "found", rows.pb(ui::L)))
}

fn main(a: &App, th: &Theme, inset: f32) -> El {
    let mut body = col().w_full().grow(1.0).min_h(160.0);
    if let Some(r) = a.shown_review() {
        body = body.child(review_bar(a, th, r));
    } else if let Some(d) = a.doc() {
        body = body.child(crumbs(a, th, d));
    }
    let mut out = col().grow(1.0).min_w(0.0).h_full().child(tabs(a, th, inset)).child(body.child(col().w_full().grow(1.0).min_h(0.0).child(editor(a, th))));
    if a.saved.panel && a.ws().is_some() {
        out = out.child(grip(th, "panel-grip", false, |a| a.saved.panel_height, |a, h, _, dy| a.saved.panel_height = (h - dy).clamp(80.0, 1200.0))).child(panel(a, th));
    }
    out
}

struct Tab<'a> {
    key: String,
    label: &'a str,
    icon: Option<(&'static Icon, rune::Color)>,
    on: bool,
    italic: bool,
    color: rune::Color,
    /// Something to notice in it.
    dot: Option<rune::Color>,
}

fn tab(th: &Theme, t: Tab, press: impl Fn(&mut App, &mut Tx) + 'static, close: impl Fn(&mut App, &mut Tx) + Clone + 'static) -> El {
    let mut font = th.kit.ty.ui_compact;
    font.italic = t.italic;
    let middle = close.clone();
    let mut e = row().key(t.key.clone()).role("tab").focus_selected(t.on).label(t.label).h_full().pl(ui::L).pr(ui::S).gap(ui::M).center_y().max_w(230.0)
        // The open tab is part of the pane under it; the others keep the bar's line.
        .fill(if t.on { th.tab_active } else { th.tab }).border_sides([0.0, 1.0, if t.on { 0.0 } else { 1.0 }, 0.0], th.border)
        .on_press_tx(move |a: &mut App, tx| { tx.instant(); press(a, tx) })
        .on_middle_press(move |a: &mut App, tx| { tx.instant(); middle(a, tx) });
    if t.on {
        e = e.child(el().pin(Some(0.0), Some(0.0), Some(0.0), None).h(2.0).fill(th.accent).inert());
    }
    e.children(t.icon.map(|(i, c)| icon(i, ui::ICON).color(c)))
        .child(text(t.label).font(font).color(t.color).min_w(0.0).truncate())
        .children(t.dot.map(ui::dot))
        .child(button(th, format!("{}-close", t.key), &CLOSE, "Close", close).opacity(if t.on { 0.9 } else { 0.4 }))
}

fn tabs(a: &App, th: &Theme, inset: f32) -> El {
    let mut strip = row().key("tabs").w_full().h_full().scroll_x();
    let mut inner = row().h_full();
    if let Some(w) = a.ws() {
        for (i, d) in w.docs.iter().enumerate() {
            let on = i == w.doc && a.editor_tab == EditorTab::File;
            let color = w.status(&d.rel, false).map_or(if on { th.fg } else { th.tab_fg }, |s| th.status_color(s));
            let dot = d.diagnostics.iter().any(|x| x.error).then_some(th.error).or(d.edit.dirty().then_some(th.fg));
            inner = inner.child(tab(th, Tab { key: format!("doc:{}", d.rel), label: d.name(), icon: Some((rune_kit::file_icon(d.name()), file_color(th, d.name()))), on, italic: d.preview, color, dot },
                move |a, _| a.select_doc(i), move |a, tx| a.ask_close_doc(i, tx))
                // Twice keeps a preview, so the next file opens beside it.
                .on_double_press_tx(move |a: &mut App, tx: &mut Tx| {
                    tx.instant();
                    if let Some(d) = a.ws_mut().and_then(|w| w.docs.get_mut(i)) {
                        d.preview = false;
                    }
                }));
        }
        for r in &w.reviews {
            let kind = r.kind();
            let label = match &r.against {
                Against::Head => "Uncommitted".into(),
                Against::Branch { .. } => "Branch".into(),
                Against::Commit(id, _) => format!("Commit {}", id.get(..7).unwrap_or(id)),
            };
            let on = a.editor_tab == EditorTab::Review(kind);
            let dot = r.comments.unsaved.then_some(th.fg);
            inner = inner.child(tab(th, Tab { key: kind.key().into(), label: &label, icon: Some((&BRANCH, th.accent)), on, italic: false, color: if on { th.fg } else { th.tab_fg }, dot },
                move |a, tx| a.select_review(kind, tx), move |a, tx| a.ask_close_review(kind, tx)));
        }
    }
    if let Some(s) = &a.settings {
        let on = a.editor_tab == EditorTab::Settings;
        inner = inner.child(tab(th, Tab { key: "tab-settings".into(), label: "Settings", icon: Some((&GEAR, th.kit.c.icon_faint)), on, italic: false, color: if on { th.fg } else { th.tab_fg }, dot: s.dirty().then_some(th.fg) },
            |a, tx| a.open_settings(tx), |a, _| a.close_settings()));
    }
    strip = strip.child(inner);
    let mut bar = row().w_full().h(ui::TITLE).fill(th.tab).center_y().window_drag().border_sides([0.0, 0.0, 1.0, 0.0], th.border);
    if !a.saved.sidebar {
        bar = bar.pl(inset.max(ui::M));
    }
    bar = bar.child(row().px(6.0).child(button(th, "toggle-sidebar".into(), &SIDEBAR, &a.keys.hint("Toggle sidebar", Action::ToggleSidebar), |a, tx| a.toggle_sidebar(tx))))
        .child(row().grow(1.0).min_w(0.0).h_full().child(strip));
    bar = bar.child(row().pl(ui::M).child(button(th, "open-settings".into(), &GEAR, &a.keys.hint("Settings", Action::Settings), |a, tx| a.open_settings(tx))));
    bar.child(row().pl(ui::XS).pr(ui::M).child(button(th, "toggle-panel".into(), &PANEL, &a.keys.hint("Toggle terminal", Action::ToggleTerminal), |a, tx| a.toggle_panel(tx))))
}

/// Where the open file is, and what can be done with it.
fn crumbs(a: &App, th: &Theme, d: &Doc) -> El {
    let k = &th.kit;
    let mut bar = ui::bar(th).key("crumbs").pl(ui::XL);
    let mut path = row().grow(1.0).min_w(0.0).gap(ui::S).center_y();
    let parts: Vec<&str> = d.rel.split('/').filter(|p| !p.is_empty()).collect();
    for (i, p) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        path = path.child(text(*p).font(k.ty.small).color(if last { th.fg } else { k.c.text_faint }).nowrap());
        if !last {
            path = path.child(icon(&CHEVRON, 10.0).color(k.c.icon_faint));
        }
    }
    bar = bar.child(path.clip_soft(0.0));
    if let Some(f) = &a.find {
        return bar.child(find_bar(th, f));
    }
    if d.markdown() && !d.show_diff {
        let on = d.rendered;
        let set = |on: bool| -> ui::Press {
            Box::new(move |a, _| if let Some(d) = a.ws_mut().and_then(Workspace::current_mut) { d.rendered = on })
        };
        bar = bar.child(ui::segments(th, vec![("show-source", "Source".into(), !on, set(false)), ("show-read", "Read".into(), on, set(true))]));
    }
    if d.has_diff() {
        let set = |diff: bool| -> ui::Press {
            Box::new(move |a, _| if let Some(d) = a.ws_mut().and_then(Workspace::current_mut) { d.show_diff = diff })
        };
        if d.show_diff {
            let split = a.split;
            bar = bar.child(ui::segments(th, vec![
                ("diff-unified", "Unified".into(), !split, Box::new(|a, _| a.split = false)),
                ("diff-split", "Split".into(), split, Box::new(|a, _| a.split = true)),
            ]));
        }
        bar = bar.child(ui::segments(th, vec![("show-file", "File".into(), !d.show_diff, set(false)), ("toggle-diff", "Diff".into(), d.show_diff, set(true))]));
    }
    bar
}

/// The review's title, and how it shows.
fn review_bar(a: &App, th: &Theme, r: &Review) -> El {
    let split = a.split;
    let mut bar = ui::bar(th).key("review-bar").pl(ui::XL).child(ui::note(th, r.said.clone()).grow(1.0).min_w(0.0).truncate());
    if let Against::Branch { base, target } = &r.against {
        let base = base.clone().unwrap_or_else(|| if r.base.is_empty() { "Main branch".into() } else { r.base.clone() });
        let target_label = target.clone().unwrap_or_else(|| "This worktree".into());
        bar = bar
            .child(branch_picker(th, "review-target", target_label, "What to review", |a, tx| a.open_branches(Side::Target, tx)))
            .child(ui::note(th, "since").nowrap())
            .child(branch_picker(th, "review-base", base, "What to compare it with", |a, tx| a.open_branches(Side::Base, tx)));
    }
    let n = r.comments.list.len();
    if n > 0 {
        bar = bar.child(ui::note(th, format!("{n} comment{}", if n == 1 { "" } else { "s" })).nowrap())
            .child(ui::action(th, "review-copy", "Copy review as Markdown", |a, tx| a.copy_review_markdown(tx)))
            .child(ui::action(th, "review-save", "Save review", |a, tx| a.save_review(tx)));
    }
    bar
        .child(ui::segments(th, vec![
            ("review-unified", "Unified".into(), !split, Box::new(|a, _| a.split = false)),
            ("review-split", "Split".into(), split, Box::new(|a, _| a.split = true)),
        ]))
}

/// A branch's name, which opens a list of the others to choose from.
fn branch_picker(th: &Theme, key: &'static str, label: String, about: &str, open: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    let k = &th.kit;
    row().key(key).role("button").label(label.clone()).help(about.to_owned()).h(ui::CONTROL).px(ui::M).gap(ui::S).radius(ui::INNER).center_y()
        .min_w(0.0).shrink().border(1.0, ui::edge(th)).hover_fill(th.hover)
        .on_press_tx(move |a: &mut App, tx| { tx.instant(); open(a, tx) })
        .child(icon(&BRANCH, ui::ICON_SMALL).color(k.c.icon_faint))
        .child(text(label).font(k.ty.small_medium).color(th.fg).min_w(0.0).truncate())
        .child(icon(&CHEVRON_DOWN, 10.0).color(k.c.icon_faint))
}

/// A Markdown file as it reads.
fn rendered(th: &Theme, d: &Doc, c: &doc::Loaded) -> El {
    let page = col().w_full().items_center().px(ui::XL * 2.0).pt(ui::XL * 1.5).pb(120.0)
        .child(col().w_full().max_w(ui::PAGE).child(Markdown::new(&*c.text).selectable(true).build(&th.kit)));
    col().key(format!("read:{}", d.rel)).w_full().h_full().fill(th.bg).scroll(ScrollSpec::default()).child(page).scroll_bar(&th.kit)
}

fn find_bar(th: &Theme, f: &crate::search::Find) -> El {
    let k = &th.kit;
    let n = f.hits.len();
    let said = if f.edit.text.is_empty() { String::new() } else if n == 0 { "None".into() } else { format!("{} of {n}", f.at + 1) };
    ui::frame(th, f.edit.focused, n == 0 && !f.edit.text.is_empty()).key("find").min_w(0.0).shrink().pl(ui::M).pr(ui::XS).gap(ui::S)
        .child(icon(&LENS, ui::ICON_SMALL).color(k.c.icon_faint))
        .child(row().w(190.0).min_w(40.0).shrink().child(ui::typed(th, "find-input", &f.edit, "Find")
            .on_edit(|a: &mut App| &mut a.find.get_or_insert_default().edit)
            .on_input_key(|a: &mut App, ev, tx: &mut Tx| match ev.key {
                rune::Key::Enter => { tx.instant(); a.find_step(!ev.mods.shift); true }
                rune::Key::Escape => { tx.instant(); a.close_find(tx); true }
                _ => false,
            })))
        .child(row().w(64.0).justify_end().child(text(said).font(k.ty.small).color(if n == 0 { th.warning } else { k.c.text_faint }).nowrap()))
        .children(f.replace.as_ref().map(|r| {
            row().min_w(0.0).shrink().gap(ui::S).center_y()
                .child(row().w(150.0).min_w(40.0).shrink().child(ui::typed(th, "replace-input", r, "Replace")
                    .on_edit(|a: &mut App| a.find.get_or_insert_default().replace.get_or_insert_with(|| rune::TextEdit::new("")))
                    .on_input_key(|a: &mut App, ev, tx: &mut Tx| match ev.key {
                        rune::Key::Enter if ev.mods.cmd => { tx.instant(); a.replace_all(tx); true }
                        rune::Key::Enter => { tx.instant(); a.replace_one(tx); true }
                        rune::Key::Escape => { tx.instant(); a.close_find(tx); true }
                        _ => false,
                    })))
                .child(ui::action(th, "replace-one", "Replace", |a, tx| a.replace_one(tx)))
                .child(ui::action(th, "replace-all", "All", |a, tx| a.replace_all(tx)))
        }))
        .child(button(th, "find-close".into(), &CLOSE, "Close", |a, tx| a.close_find(tx)))
}

/// Ina's jellyfish, the same drawing as the app icon.
const LOGO: &str = include_str!("../assets/logo.svg");

/// The `d` of the logo's path with this id.
fn logo_path(id: &str) -> &'static str {
    let at = LOGO.find(&format!("id=\"{id}\"")).expect("the logo has the path");
    let d = &LOGO[at..][LOGO[at..].find(" d=\"").expect("with a d") + 4..];
    &d[..d.find('"').unwrap_or(d.len())]
}

/// Nothing is open: Ina's mark, and what to press.
fn welcome(a: &App, th: &Theme) -> El {
    let k = &th.kit;
    // The bell alone, as on the smallest icons: x 14 to 286 and y 32 to 258 of the logo, line included.
    let (w, h, scale) = (272.0, 226.0, 112.0 / 272.0);
    let line = 16.0 * scale;
    let shape = rune::Shape::new()
        .fill_svg(logo_path("bell"), th.accent.alpha(0.10))
        .stroke_svg(logo_path("bell"), line, rune::LineCap::Round, th.accent.alpha(0.85))
        .stroke_svg(logo_path("eyes"), line, rune::LineCap::Round, th.syntax.color(Syntax::Attribute));
    let mark = col().key("mark").size(w * scale, h * scale)
        .child(rune::canvas(shape.view_box(300.0, 260.0)).absolute(-14.0 * scale, -32.0 * scale).size(300.0 * scale, 260.0 * scale))
        .a11y_hidden();
    let list: &[(&str, Action)] = if a.ws().is_none() { &[("Open a project", Action::OpenProject), ("Settings", Action::Settings)] } else {
        &[("Go to a file", Action::QuickOpen), ("Search the project", Action::SearchProject), ("Run a command", Action::Commands), ("Terminal", Action::ToggleTerminal), ("Settings", Action::Settings)]
    };
    let mut keys = col().w(300.0);
    for &(what, action) in list {
        keys = keys.child(ui::item(th, false, ui::ROW_LARGE).key(format!("welcome:{what}")).role("button").label(what)
            .on_press_tx(move |a: &mut App, tx| { tx.instant(); a.perform(action, tx); })
            .child(text(what).font(k.ty.ui_compact).color(k.c.text_muted).grow(1.0)).child(ui::keycaps(th, a.keys.first(action))));
    }
    // The keys matter more than the mark: it goes when there isn't room for both.
    let room = a.welcome_height >= list.len() as f32 * ui::ROW_LARGE + h * scale + 32.0 + 24.0;
    let page = col().w_full().min_h(a.welcome_height).py(ui::M).center().gap(ui::XL * 2.0).children(room.then_some(mark)).child(keys);
    col().key("welcome").w_full().h_full().fill(th.bg).scroll(ScrollSpec::default()).child(page)
        .on_layout(|a: &mut App, r: [f32; 4]| a.welcome_height = r[3])
}

fn editor(a: &App, th: &Theme) -> El {
    if a.editor_tab == EditorTab::Settings && let Some(s) = &a.settings {
        return settings::view::view(a, th, s, code_font(a));
    }
    if let Some(r) = a.shown_review() {
        return match &r.diff {
            None => ui::empty(th, "Reading the changes", None),
            Some(d) if d.files().is_empty() => ui::empty(th, "Nothing has changed", Some(ui::note(th, r.said.clone()))),
            Some(_) => DiffView::new(
                |a: &App| a.shown_review().and_then(|r| r.diff.as_ref()).unwrap_or(&a.detached_diff),
                |a: &mut App| {
                    let EditorTab::Review(kind) = a.editor_tab else { return &mut a.detached_diff };
                    let shown = a.spaces.get_mut(a.active).and_then(|w| w.reviews.iter_mut().find(|r| r.kind() == kind)).and_then(|r| r.diff.as_mut());
                    shown.unwrap_or(&mut a.detached_diff)
                },
            )
            .on_comment(|a: &mut App, lines, tx| a.start_comment(lines, tx))
            .annotation(|a: &App, ann| crate::comments::card(a, &a.theme, ann))
            // Each kind keeps its own place.
            .key(format!("review-{}", r.kind().key())).syntax_theme(th.syntax).code_font(code_font(a)).scroll_bar(true).build(a, &th.kit).w_full().h_full(),
        };
    }
    let Some(d) = a.doc() else { return welcome(a, th) };
    let Some(c) = &d.content else { return el() };
    if d.show_diff && d.has_diff() {
        if d.editable_diff() { return code(a, th, d, c); }
        if d.diff.is_none() { return el(); }
        let path = d.path.clone();
        let mutable_path = path.clone();
        return DiffView::new(
            move |a: &App| a.doc().filter(|d| d.path == path).and_then(|d| d.diff.as_ref()).unwrap_or(&a.detached_diff),
            move |a: &mut App| a.spaces.get_mut(a.active).and_then(Workspace::current_mut)
                .filter(|d| d.path == mutable_path).and_then(|d| d.diff.as_mut()).unwrap_or(&mut a.detached_diff),
        ).key(format!("diff:{}", d.rel)).syntax_theme(th.syntax).code_font(code_font(a)).scroll_bar(true).build(a, &th.kit).w_full().h_full();
    }
    if let Some(n) = &c.note {
        return ui::empty(th, n, None);
    }
    if d.rendered && d.markdown() && a.find.is_none() {
        return rendered(th, d, c);
    }
    code(a, th, d, c)
}

/// How wide the line numbers, and who wrote each line, are.
pub fn gutter(a: &App, c: &doc::Loaded, adv: f32) -> f32 {
    let who = if a.blame { 190.0 } else { 0.0 };
    (c.lines.len().to_string().len().max(3) as f32 * adv + 34.0).ceil() + who
}

pub fn diff_half(d: &Doc) -> f32 {
    d.width.get() * 0.5
}

fn diff_line(a: &App, t: &Theme, visual: usize, font: TextStyle, adv: f32, gutter: f32) -> El {
    let Some(d) = a.doc() else { return el() };
    let (index, left, right) = d.wraps(a.cfg.wrap_column).segment(visual);
    let Some(r) = d.diff_rows.get(index) else { return el() };
    let mut row_view = row().w_full().h(font.line_height);
    if a.split || r.new.is_none() {
        let original = d.old_line(r);
        let (from, to) = (left.start.min(original.len()), left.end.min(original.len()));
        let content = &original[from..to];
        // The words taken out, more strongly than the line.
        let spans = d.diff_words(index, false).map(|w| (w.start.clamp(from, to) - from, w.end.clamp(from, to) - from))
            .filter(|(a, b)| a < b).map(|(a, b)| { let mut s = Span::new(a, b); s.bg = Some(t.deleted.alpha(WORDS_ALPHA)); s });
        let mut old = row().h(font.line_height)
            .child(row().w(gutter).pr(20.0).justify_end().child(text(r.old.filter(|_| left.start == 0).map_or(String::new(), |n| n.to_string())).font(font).color(t.gutter)))
            .child(rich(content, spans.into_iter().collect()).font(font).color(t.fg).nowrap()
                .selectable(r.old.is_some()).selection_color(t.selection));
        if r.removed.is_some() { old = old.fill(t.deleted.alpha(0.15)); }
        if a.split { old = old.w(diff_half(d)).clip_soft(0.0); } else { old = old.w_full(); }
        row_view = row_view.child(old);
    }
    if let Some(i) = r.new.filter(|_| right.start != usize::MAX) {
        // The diff's tint says what changed, from the gutter on, as the removed line's does.
        let tint = r.added.then(|| t.added.alpha(0.15));
        let words = d.diff_words(index, true);
        let mut working = line(a, t, i, right.clone(), font, adv, gutter, Some((tint, words))).key(if right.start == 0 { format!("working-line-{i}") } else { format!("working-line-{i}-{}", right.start) }).grow(1.0).min_w(0.0);
        if let Some(c) = tint { working = working.fill(c); }
        if a.split { working = working.w(diff_half(d)); }
        row_view = row_view.child(working.on_drag(move |a: &mut App, g: &mut Drag, tx: &mut Tx| {
            let Some(d) = a.doc() else { return };
            let [sx, sy] = d.scroll.get();
            g.x += if a.split { diff_half(d) - sx } else { -sx };
            g.y += visual as f32 * font.line_height - sy;
            a.code_drag(g, tx);
        }));
    }
    row_view
}

fn code(a: &App, th: &Theme, d: &Doc, c: &doc::Loaded) -> El {
    let font = code_font(a);
    let adv = rune::text::advance("MMMMMMMMMM", font) / 10.0;
    let gutter = gutter(a, c, adv);
    let t = a.theme.clone();
    let diff = d.editable_diff();
    let count = if diff { d.diff_rows.len() } else { c.lines.len() };
    let wraps = d.wraps(a.cfg.wrap_column);
    let count = wraps.count(count);
    let widest = if a.cfg.wrap_column > 0 { c.widest.min(a.cfg.wrap_column * 4) } else { c.widest };
    let width = if diff && a.split { diff_half(d) + (gutter + (widest as f32 + 4.0) * adv).max(diff_half(d)) } else { gutter + (widest as f32 + 4.0) * adv };
    let rows = col().selection_group(diff).key(format!("lines:{}", d.rel)).w_full().min_w(width.max(d.width.get())).pb(120.0)
        .growth(GrowthSpec::default())
        .virtual_rows(count, font.line_height, |_: &App, i| format!("L{i}").into(), move |a: &App, i| if diff { diff_line(a, &t, i, font, adv, gutter) } else { let (n, _, part) = wraps.segment(i); line(a, &t, n, part, font, adv, gutter, None) })
        .virtual_rows_version((count, d.edit.version, diff, a.split, a.cfg.wrap_column, if diff && a.split { d.width.get().to_bits() } else { 0 }))
        .virtual_overscan(0.75, 0.4);
    let (scroll, height, width) = (d.scroll.clone(), d.height.clone(), d.width.clone());
    let view = col().key(format!("code:{}", d.rel)).w_full().h_full().fill(th.bg).scroll_xy()
        .on_layout(move |_: &mut App, rect| width.set(rect[2]))
        .on_scroll_offset(move |p| { scroll.set(p.offset); height.set(p.viewport[1]); })
        .role("textbox").label(d.rel.clone()).focusable(true).no_focus_ring().cursor(Cursor::Text)
        .on_key(|a: &mut App, ev, tx: &mut Tx| a.code_key(ev, tx))
        .on_focus_change(|a: &mut App, on: bool, _: &mut Tx| a.code_focused = on)
        .child(rows);
    let view = if diff { view } else { view.on_drag(|a: &mut App, g: &mut Drag, tx: &mut Tx| a.code_drag(g, tx)) }.scroll_bars_xy(&th.kit);
    // The whole file's changes, problems and matches, along the edge.
    let n = c.lines.len().max(1) as f32;
    let mut ticks: Vec<(f32, rune::Color)> = c.marks.iter().map(|(l, m)| (*l as f32 / n, match m {
        Mark::Added => th.added,
        Mark::Modified => th.modified,
        Mark::Removed => th.deleted,
    })).collect();
    ticks.extend(a.find.iter().flat_map(|f| &f.hits).map(|h| (h.line as f32 / n, th.accent)));
    ticks.extend(d.diagnostics.iter().map(|x| (x.line as f32 / n, if x.error { th.error } else { th.warning })));
    let out = col().w_full().h_full().fill(th.bg).child(el().h(6.0)).child(view.grow(1.0).min_h(0.0));
    if ticks.is_empty() {
        return out;
    }
    // One for each place on screen is all that can be seen.
    ticks.dedup_by(|a, b| a.1 == b.1 && (a.0 * 1000.0) as i32 == (b.0 * 1000.0) as i32);
    out.child(rune::canvas_with(move |[w, h], _| ticks.iter().fold(rune::Shape::new(), |s, (y, c)| {
        let y = (y * (h - 4.0)).round();
        s.fill(vec![[0.0, y], [w, y], [w, y + 3.0], [0.0, y + 3.0]], c.alpha(0.85))
    })).pin(None, Some(0.0), Some(0.0), Some(0.0)).w(4.0).a11y_hidden().inert())
}

/// How strongly the words changed on a line show, over the line's own tint.
const WORDS_ALPHA: f32 = 0.38;

/// `diff` is the row's tint in a diff, where the tint shows the change instead of a mark, and the
/// bytes of the line its words changed in.
#[allow(clippy::too_many_arguments)]
fn line(a: &App, t: &Theme, i: usize, part: std::ops::Range<usize>, font: TextStyle, adv: f32, gutter: f32, diff: Option<(Option<rune::Color>, Option<std::ops::Range<usize>>)>) -> El {
    let Some((d, c)) = a.doc().and_then(|d| Some((d, d.content.as_ref()?))) else { return el() };
    let raw = c.line(i);
    let offset = part.start.min(raw.len());
    let last = part.end >= raw.len();
    let full = &raw[offset..part.end.min(raw.len())];
    let end = full.char_indices().nth(MAX_COLUMNS).map_or(full.len(), |(b, _)| b);
    let s = &full[..end];
    let mut spans: Vec<Span> = Vec::new();
    for (r, k) in c.tokens_of(i) {
        let (from, to) = (r.start.saturating_sub(offset).min(end), r.end.saturating_sub(offset).min(end));
        if from < to {
            spans.push(Span::new(from, to).color(t.syntax.color(k)));
        }
    }
    let mut dot = None;
    let mut problems = Vec::new();
    for x in d.diagnostics.iter().filter(|x| x.line == i) {
        let color = if x.error { t.error } else { t.warning };
        if dot.is_none() || x.error {
            dot = Some(color);
        }
        let (from, to) = (s.floor_char_boundary(x.start.saturating_sub(offset).min(end)), s.floor_char_boundary(x.end.saturating_sub(offset).min(end)));
        if from < to {
            let x = doc::columns(&s[..from]) as f32 * adv;
            let w = (doc::columns(&s[..to]) as f32 * adv - x).max(adv);
            problems.push(el().absolute(x, font.line_height - 3.0).size(w, 2.0).radius(1.0).fill(color.alpha(0.9)).inert());
        }
    }
    if let Some((_, Some(w))) = &diff {
        let color = t.added.alpha(WORDS_ALPHA);
        spans = over(spans, w.start.saturating_sub(offset).min(end), w.end.saturating_sub(offset).min(end), |s| s.bg = Some(color));
    }
    if let Some(f) = &a.find {
        for (n, h) in f.on(i).take_while(|(_, h)| h.start < offset + end) {
            let color = t.accent.alpha(if n == f.at { 0.55 } else { 0.22 });
            spans = over(spans, h.start.saturating_sub(offset), h.end.saturating_sub(offset).min(end), |s| s.bg = Some(color));
        }
    }
    let lh = font.line_height;
    let mark = c.mark(i).filter(|_| diff.is_none()).map(|m| match m {
        Mark::Added => el().absolute(gutter - 10.0, 0.0).size(3.0, lh).fill(t.added),
        Mark::Modified => el().absolute(gutter - 10.0, 0.0).size(3.0, lh).fill(t.modified),
        Mark::Removed => el().absolute(gutter - 10.0, -2.0).size(6.0, 4.0).radius(2.0).fill(t.deleted),
    });
    let here = d.marked == Some(i);
    let mut number = row().w(gutter).h(lh).fill(t.bg).justify_end().pr(20.0).sticky_left(0.0);
    // Opaque, to cover the code scrolled under it, so the tint is laid on top.
    if let Some((Some(c), _)) = diff {
        number = number.child(el().absolute(0.0, 0.0).size(gutter, lh).fill(c));
    }
    if here {
        number = number.child(el().absolute(0.0, 0.0).size(gutter, lh).fill(t.accent.alpha(0.10)));
    }
    // Said once for each run of lines, with the column shown: inline blame keeps it otherwise.
    if a.blame
        && let Some(b) = &d.blame
        && let Some(at) = b.lines.get(i).filter(|at| i == 0 || b.lines.get(i - 1) != Some(at))
        && let Some((said, id)) = b.who.get(usize::from(*at))
    {
        let mut e = row().absolute(20.0, 0.0).w(170.0).h(lh).center_y().child(text(said.clone()).font(t.kit.ty.small).color(t.kit.c.text_faint).truncate());
        if let Some(id) = id.clone() {
            let said = said.clone();
            e = e.cursor(Cursor::Pointer).on_press_tx(move |a: &mut App, tx: &mut Tx| { tx.instant(); a.open_review(Against::Commit(id.clone(), said.clone()), tx) });
        }
        number = number.child(e);
    }
    let number = number.children(dot.map(|c| el().absolute(6.0, lh / 2.0 - 3.0).size(6.0, 6.0).radius(3.0).fill(c)))
        .child(text(if offset == 0 { (i + 1).to_string() } else { String::new() }).font(font).color(if here { t.fg } else { t.gutter }).nowrap())
        .children(mark);
    // Guides down the indent, stopping short of the code.
    let depth = if offset == 0 && c.indent > 0 { c.guides(i) / c.indent } else { 0 };
    let guides = (1..depth.min(12)).map(|g| el().absolute((g * c.indent) as f32 * adv, 0.0).size(1.0, lh).fill(t.fg.alpha(0.07)).inert());
    // The selection, the caret, and what an input method is composing at it.
    let start = offset + c.lines.get(i).map_or(0, |l| l.start);
    let line_end = start + full.len();
    let (mut under, mut caret) = (Vec::new(), Vec::new());
    for (k, main) in d.edit.within(start, line_end) {
        let sel = k.range();
        if !sel.is_empty() && sel.start <= line_end && sel.end > start {
            let x = |at: usize| crate::edit::x_of(full, at.saturating_sub(start), adv, font);
            let (from, to) = (x(sel.start.max(start)), x(sel.end.min(line_end)));
            // A selected line end shows as a little more.
            let to = if sel.end > line_end { to + adv * 0.6 } else { to };
            under.push(el().absolute(from, 0.0).size((to - from).max(0.0), lh).fill(t.selection).inert());
        }
        if !(k.head >= start && (k.head < line_end || last && k.head == line_end)) {
            continue;
        }
        let x = crate::edit::x_of(full, k.head - start, adv, font);
        let bar = el().absolute((x - 1.0).max(0.0), 1.0).size(2.0, lh - 2.0).fill(t.fg.alpha(if a.code_focused { 1.0 } else { 0.4 })).inert();
        if !main {
            caret.push(bar);
            continue;
        }
        if d.edit.preedit.is_empty() {
            caret.push(bar.key("caret"));
        } else {
            caret.push(row().absolute(x, 0.0).h(lh).fill(t.bg).border_sides([0.0, 0.0, 1.0, 0.0], t.fg).inert()
                .child(text(d.edit.preedit.clone()).font(font).color(t.fg).nowrap()));
        }
        if a.code_focused {
            caret.push(el().key("code-ime").absolute(x, 0.0).size(adv, lh).a11y_hidden().ime_cursor().inert());
        }
    }
    let link = a.link.as_ref().filter(|l| l.0 == i).map(|(_, r)| {
        let x = |b: usize| crate::edit::x_of(full, b.saturating_sub(offset), adv, font);
        el().key("link").absolute(x(r.start), lh - 3.0).size(x(r.end) - x(r.start), 1.0).fill(t.accent).inert()
    });
    let linked = link.is_some();
    // The commit that last changed the caret's line, faint after it; pointed at, what it changed.
    let blamed = inline_blame(a, d, c, i).filter(|_| last && diff.is_none());
    let note = blamed.as_ref().map(|(said, _)| {
        let x = crate::edit::x_of(s, s.len(), adv, font) + 4.0 * adv;
        (x, x + rune::text::advance(said, font))
    });
    let hot = note.filter(|_| blamed.as_ref().is_some_and(|b| b.1));
    let note = blamed.zip(note).map(|((said, _), (x, _))| {
        row().key("inline-blame").absolute(x, 0.0).h(lh).center_y().inert()
            .child(text(said).font(font).color(t.kit.c.text_faint).nowrap())
    });
    let mut body = row().grow(1.0).h(lh).children(guides).children(under)
        .child(rich(s, spans).font(font).color(t.fg).nowrap())
        .children(note).children(problems).children(link).children(caret);
    if here {
        body = body.fill(t.accent.alpha(0.10));
    }
    let at = move |a: &App, x: f32| a.doc().and_then(|d| d.content.as_ref()).and_then(|c| doc::byte_at(c.line(i).get(offset..offset + end)?, x / adv).map(|b| b + offset));
    body = body.on_pointer_move_local(move |a: &mut App, p: PointerEvent, tx: &mut Tx| {
        let spot = card_spot(a, i, p, gutter, font.line_height);
        if hot.is_some_and(|(from, to)| (from..=to).contains(&p.x)) {
            return a.blame_hover(i, spot, tx);
        }
        let byte = at(a, p.x);
        a.hover_at(byte.map(|b| (i, b)), spot, tx);
    }).on_hover_change(move |a: &mut App, inside: bool, tx: &mut Tx| {
        if !inside && a.pointer.is_some_and(|p| p.0 == i) {
            a.hover_at(None, Default::default(), tx);
        } else {
            tx.live_only();
        }
    }).on_secondary_press_local(move |a: &mut App, p: PointerEvent, tx: &mut Tx| {
        let byte = at(a, p.x);
        a.code_menu(i, byte, p.window(), tx);
    }).cursor(if linked { Cursor::Pointer } else { Cursor::Text });
    row().w_full().h(lh).child(number).child(body)
}

/// Longest subject shown after a line, in characters.
const BLAME_SUBJECT: usize = 60;

/// What to say after line `i`, if it has the caret and inline blame is on, and whether it is a
/// commit: "who, when • subject".
fn inline_blame(a: &App, d: &Doc, c: &doc::Loaded, i: usize) -> Option<(String, bool)> {
    if !a.cfg.inline_blame || d.edit.dirty() || !d.edit.preedit.is_empty() || c.place(d.edit.head).0 != i {
        return None;
    }
    let b = d.blame.as_ref()?;
    let at = usize::from(*b.lines.get(i)?);
    let (said, id) = b.who.get(at)?;
    let subject = b.about.get(at).map_or("", |x| x.0.as_str());
    if id.is_none() || subject.is_empty() {
        return Some((said.clone(), id.is_some()));
    }
    let short: String = subject.chars().take(BLAME_SUBJECT).collect();
    let more = if short.len() < subject.len() { "…" } else { "" };
    Some((format!("{said} • {short}{more}"), true))
}

/// Where a card for line `i` goes, by where in it the pointer is: where the pane has room.
fn card_spot(a: &App, i: usize, p: PointerEvent, gutter: f32, lh: f32) -> crate::app::Spot {
    let Some(d) = a.doc() else { return Default::default() };
    let ([sx, sy], top) = (d.scroll.get(), p.window_y - p.y);
    let in_pane = i as f32 * lh - sy;
    let (over, under) = (in_pane, d.height.get() - in_pane - lh);
    let above = under < 160.0 && over > under;
    let right = p.window_x - p.x + sx - gutter + d.width.get();
    crate::app::Spot { x: p.window_x.min(right - 528.0).max(8.0), top, bottom: top + lh, above, room: if above { over } else { under } }
}

/// `spans` with `from..to` changed by `f`, keeping what else is there.
fn over(spans: Vec<Span>, from: usize, to: usize, f: impl Fn(&mut Span)) -> Vec<Span> {
    let (from, to) = (from as u32, to as u32);
    let mut out: Vec<Span> = Vec::new();
    let mut at = from;
    for s in spans {
        if s.end <= from || s.start >= to {
            out.push(s);
            continue;
        }
        if s.start > at {
            let mut gap = Span::new(at as usize, s.start as usize);
            f(&mut gap);
            out.push(gap);
        }
        let cut = [s.start, s.start.max(from), s.end.min(to), s.end];
        for (n, w) in cut.windows(2).enumerate() {
            if w[0] < w[1] {
                let mut part = s.clone();
                (part.start, part.end) = (w[0], w[1]);
                if n == 1 {
                    f(&mut part);
                }
                out.push(part);
            }
        }
        at = s.end.min(to).max(at);
    }
    if at < to {
        let mut rest = Span::new(at as usize, to as usize);
        f(&mut rest);
        out.push(rest);
    }
    out.sort_by_key(|s| s.start);
    out
}

fn panel(a: &App, th: &Theme) -> El {
    let Some(w) = a.ws() else { return el() };
    let group = a.term().map(|t| t.group);
    let mut strip = row().h_full();
    for (i, t) in w.terms.iter().enumerate() {
        let (on, id) = (i == w.term, t.id);
        let shown = Some(t.group) == group;
        strip = strip.child(tab(th, Tab { key: format!("term:{id}"), label: &t.title, icon: Some((&TERM, if on { th.accent } else { th.kit.c.icon_faint })), on: shown, italic: false,
            color: if shown { th.fg } else { th.tab_fg }, dot: if t.bell { Some(th.warning) } else { t.busy().then_some(th.added) } },
            move |a, tx| a.select_terminal(i, tx), move |a, tx| a.close_terminal(id, tx)));
    }
    let bar = row().w_full().h(32.0).fill(th.tab).center_y().border_sides([0.0, 0.0, 1.0, 0.0], th.border)
        .child(row().min_w(0.0).h_full().child(row().key("term-tabs").h_full().scroll_x().child(strip)))
        .child(row().px(ui::S).child(button(th, "new-terminal".into(), &PLUS, &a.keys.hint("New terminal", Action::NewTerminal), |a, tx| {
            a.new_terminal();
            a.focus_term_when_shown(tx);
        })).child(button(th, "split-terminal".into(), &SPLIT, &a.keys.hint("Split the terminal", Action::SplitTerminal), |a, tx| {
            a.split_terminal();
            a.focus_term_when_shown(tx);
        })));
    let font = term_font(a);
    let shown = a.shown_terms();
    let n = shown.len().max(1) as f32;
    let cell = move |a: &App| terminal::cell(term_font(a), a.scale);
    // Each pane has an equal share of the group's.
    let share = move |(w, h): (f32, f32)| (w / n, h);
    let screen = if shown.is_empty() {
        ui::empty(th, "No terminal is open here", Some(row().key("open-terminal").gap(ui::M).center_y()
            .child(ui::action(th, "first-terminal", "New terminal", |a, tx| { a.new_terminal(); a.focus_term_when_shown(tx) }))
            .child(ui::keycaps(th, a.keys.first(Action::NewTerminal))))).fill(th.term.bg.to_rune())
    } else {
        let mut panes = row().key("terminals").w_full().h_full()
            .on_layout_tx(move |a: &mut App, r: [f32; 4], tx: &mut Tx| {
                a.scale = tx.scale();
                a.pane = Some((r[2], r[3]));
                let (c, (w, h)) = (cell(a), share((r[2], r[3])));
                for t in a.shown_terms() {
                    t.fit(w, h, c, a.scale);
                }
            });
        for (i, t) in shown.into_iter().enumerate() {
            // A switch keeps the element, so its size isn't reported again.
            t.refit(a.pane.map(share), terminal::cell(font, a.scale), a.scale);
            let mut pane = term_pane(a, th, t, font);
            if i > 0 {
                pane = pane.border_sides([0.0, 0.0, 0.0, 1.0], th.border);
            }
            panes = panes.child(pane);
        }
        panes
    };
    col().key("panel").w_full().h(a.saved.panel_height).min_h(60.0).shrink().child(bar)
        .child(col().w_full().grow(1.0).min_h(0.0).fill(th.term.bg.to_rune()).child(screen))
}

/// One terminal of those shown.
fn term_pane(a: &App, th: &Theme, t: &terminal::Terminal, font: TextStyle) -> El {
    let id = t.id;
    let cell = move |a: &App| terminal::cell(term_font(a), a.scale);
    col().key(terminal::key(id)).role("terminal").grow(1.0).min_w(0.0).h_full().focusable(true).no_focus_ring().clip_soft(0.0).cursor(Cursor::Text)
        .on_key(move |a: &mut App, ev, tx: &mut Tx| {
            tx.instant();
            a.term_by(id).is_some_and(|t| t.key(ev, tx))
        })
        .on_drag(move |a: &mut App, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            if d.phase == rune::Phase::Down {
                tx.focus(terminal::key(id), false);
            }
            let c = cell(a);
            // ⌘-click opens what is written there.
            if tx.mods().cmd {
                if d.phase == rune::Phase::Up && d.dx.hypot(d.dy) < 4.0
                    && let Some(word) = a.term_by(id).and_then(|t| t.link(d.x, d.y, c))
                {
                    a.open_link(&word, tx);
                }
                return;
            }
            if let Some(t) = a.term_by_mut(id) {
                t.drag(d, c, tx);
            }
        })
        .on_wheel(move |a: &mut App, e: WheelEvent, tx: &mut Tx| {
            let c = cell(a);
            if let Some(t) = a.term_by_mut(id) {
                t.wheel(e, c, tx);
            }
            tx.live_only();
            true
        })
        .on_focus_change(move |a: &mut App, on: bool, _: &mut Tx| {
            if on {
                a.term_focused = Some(id);
                // The keyboard is where the terminal's shortcuts go.
                if let Some(w) = a.ws_mut()
                    && let Some(i) = w.terms.iter().position(|t| t.id == id)
                {
                    w.term = i;
                }
            } else if a.term_focused == Some(id) {
                a.term_focused = None;
            }
        })
        .on_drop_files(move |a: &mut App, paths, tx: &mut Tx| {
            // As a path to type, quoted for the shell.
            let quoted: Vec<String> = paths.iter().map(|p| format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))).collect();
            if let Some(t) = a.term_by(id) {
                t.paste(&(quoted.join(" ") + " "));
            }
            tx.focus(terminal::key(id), false);
        })
        .child(t.view(th, a.look, font, a.scale, a.term_focused == Some(id)))
}

fn status(a: &App, th: &Theme) -> El {
    let f = th.kit.ty.small;
    let say = |s: String, c: rune::Color| text(s).font(f).color(c).nowrap();
    let mut bar = row().key("status").w_full().h(26.0).px(ui::L).gap(ui::L).center_y().fill(th.status).border_sides([1.0, 0.0, 0.0, 0.0], th.border);
    if let Some(w) = a.ws() {
        let branch = if w.changes.branch.is_empty() { w.tree.label.clone() } else { w.changes.branch.clone() };
        bar = bar.child(row().gap(ui::S).center_y().child(icon(&BRANCH, ui::ICON_SMALL).color(th.status_fg)).child(say(branch, th.status_fg)));
        let (ahead, behind) = w.changes.ahead_behind;
        if !w.changes.branch.is_empty() && w.changes.branch != "(detached)" {
            let sync = |key: &'static str, label: String, what: &'static str, f: fn(&mut App)| row().key(key).role("button").label(what).help(what)
                .px(ui::S).h(22.0).center().radius(ui::ROUND).hover_fill(th.hover).cursor(Cursor::Pointer)
                .on_press_tx(move |a: &mut App, _| f(a))
                .child(say(label, th.status_fg));
            if w.changes.upstream.is_some() {
                bar = bar.child(sync("pull-origin", format!("↓{behind}"), "Pull from origin", App::pull_branch))
                    .child(sync("push-origin", format!("↑{ahead}"), "Push to origin", App::push_branch));
            } else {
                bar = bar.child(sync("push-origin", "↑ Publish branch".into(), "Publish the branch to origin", App::push_branch));
            }
        }
    }
    if let Some((n, _)) = &a.note {
        bar = bar.child(text(n.clone()).font(f).color(th.warning).grow(1.0).min_w(0.0).truncate());
    } else {
        bar = bar.child(spacer());
    }
    if let Some((w, d)) = a.ws().zip(a.doc()) {
        let errors = d.diagnostics.iter().filter(|x| x.error).count();
        let warnings = d.diagnostics.len() - errors;
        if errors > 0 {
            bar = bar.child(say(format!("{errors} error{}", if errors == 1 { "" } else { "s" }), th.error));
        }
        if warnings > 0 {
            bar = bar.child(say(format!("{warnings} warning{}", if warnings == 1 { "" } else { "s" }), th.warning));
        }
        let mut served = false;
        for s in w.servers_of(&d.path) {
            served = true;
            bar = bar.child(match &s.state {
                ServerState::Running { client, label } if client.state == lsp::State::Ready => say(label.clone(), th.status_fg),
                ServerState::Running { label, .. } => say(format!("{label} starting"), th.status_fg),
                ServerState::Finding => say(s.kind.name().to_owned(), th.status_fg),
                ServerState::Failed(e) => text(e.clone()).font(f).color(th.warning).truncate(),
            });
        }
        if let Some(c) = d.content.as_ref().filter(|c| c.note.is_none()) {
            bar = bar.child(say(format!("{} lines", c.lines.len()), th.status_fg));
            // A server's name says it already.
            if let Some(l) = rune_kit::syntax::lang_for_path(&d.rel).filter(|_| !served) {
                bar = bar.child(say(l.to_string(), th.status_fg));
            }
        }
    }
    bar
}
