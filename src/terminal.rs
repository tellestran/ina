//! A terminal tab: a shell, libghostty's screen, and Rune's grid.
//!
//! Key mapping, row building and pointer handling are adapted from OpenCode (Rune)'s
//! `features/terminal-surface` (MIT, see `crates/ghostty/LICENSE`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use ghostty::draw::{draw_cell_art, draw_special_underline};
use ghostty::local::{Program, Pty};
use ghostty::{
    CellFlags, CursorShape, GhosttyKey, GridPoint, KeyAction, KeyInput, MouseBtn, MouseInput, MouseKind, ScrollOp, SelectionOp,
    SessionStatus, TerminalConfig, TerminalRow, TerminalSession, TerminalTheme, UnderlineKind, VtEvent,
};
use rune::{Drag, El, GridRow, Ime, Key, KeyEvent, LineCap, Phase, Shape, Span, TextStyle, Tx, Waker, WheelEvent, col, el, grid};

use crate::app::App;
use crate::settings::keymap::Action;
use crate::theme::Theme;

const KEY: &str = "terminal:";

/// The pane a terminal is shown in.
pub fn key(id: u64) -> String {
    format!("{KEY}{id}")
}

/// Whether the keyboard is in a terminal.
pub fn focused(key: Option<&str>) -> bool {
    key.is_some_and(|k| k.starts_with(KEY))
}
const PAD: f32 = 12.0;

type Rows = HashMap<(u128, u64), Rc<GridRow>>;

pub struct Terminal {
    pub id: u64,
    /// Terminals of one group are shown side by side: the id of the one it was split from first.
    pub group: u64,
    pub title: String,
    /// It rang while it wasn't on screen.
    pub bell: bool,
    pub session: TerminalSession,
    pty: Pty,
    preedit: String,
    anchor: Option<(u16, u32)>,
    wheel: f32,
    size: Cell<(u16, u16)>,
    rows: RefCell<(u64, Rows)>,
}

/// A cell, in points.
pub fn cell(style: TextStyle, scale: f32) -> (f32, f32) {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    let w = rune::text::advance("MMMMMMMMMM", style) / 10.0;
    let w = if w > 1.0 { w } else { style.size * 0.6 };
    ((w * scale).round().max(1.0) / scale, style.line_height)
}

impl Terminal {
    pub fn open(id: u64, cwd: &Path, theme: &TerminalTheme, scrollback: usize, waker: Waker) -> Result<Terminal, String> {
        let shell = PathBuf::from(std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into()));
        let title = shell.file_name().unwrap_or(shell.as_os_str()).to_string_lossy().into_owned();
        // Started from Finder there is no locale, and shells then mangle anything but ASCII.
        let env = if ["LANG", "LC_ALL", "LC_CTYPE"].iter().any(|v| std::env::var_os(v).is_some()) { vec![] } else { vec![("LANG".into(), "en_US.UTF-8".into())] };
        let program = Program { shell, args: vec![], cwd: cwd.to_owned(), env };
        let config = TerminalConfig { scrollback_lines: scrollback, theme: theme.clone(), ..TerminalConfig::default() };
        let (session, pty) = TerminalSession::spawn_local(config, &program, waker)?;
        Ok(Terminal { id, group: id, title, bell: false, session, pty, preedit: String::new(), anchor: None, wheel: 0.0, size: Cell::new((0, 0)), rows: RefCell::default() })
    }

    pub fn busy(&self) -> bool {
        self.pty.busy()
    }

    /// Takes the emulator's events; whether the shell has ended.
    pub fn poll(&mut self) -> bool {
        for e in self.session.drain_events() {
            match e {
                VtEvent::TitleChanged(t) if !t.trim().is_empty() => self.title = t.trim().to_owned(),
                VtEvent::Bell => self.bell = true,
                _ => {}
            }
        }
        matches!(self.session.status(), SessionStatus::Exited { .. } | SessionStatus::Failed(_))
    }

    /// Forgets shaped rows, for a terminal that isn't showing.
    pub fn rest(&self) {
        *self.rows.borrow_mut() = Default::default();
    }

    pub fn fit(&self, w: f32, h: f32, cell: (f32, f32), scale: f32) {
        let n = |len: f32, unit: f32| ((len - 2.0 * PAD) / unit).floor().clamp(2.0, 1000.0) as u16;
        let size = (n(w, cell.0), n(h, cell.1));
        if w > 4.0 * PAD && h > 3.0 * PAD && self.size.replace(size) != size {
            self.session.resize(size.0, size.1, (cell.0 * scale) as u32, (cell.1 * scale) as u32);
        }
    }

    /// Takes the pane's size, when another tab measured it.
    pub fn refit(&self, pane: Option<(f32, f32)>, cell: (f32, f32), scale: f32) {
        if let Some((w, h)) = pane {
            self.fit(w, h, cell, scale);
        }
    }

    fn typed(&self) {
        if self.session.selected_text().is_some() {
            self.session.select(SelectionOp::Clear);
        }
        if !self.session.snapshot().scrollbar.at_bottom {
            self.session.scroll(ScrollOp::Bottom);
        }
    }

    pub fn paste(&self, s: &str) {
        if !s.is_empty() {
            self.typed();
            self.session.paste(s);
        }
    }

    pub fn ime(&mut self, ime: &Ime) -> bool {
        match ime {
            Ime::Preedit(t, ..) => {
                let changed = self.preedit != *t;
                self.preedit = t.clone();
                changed || !t.is_empty()
            }
            Ime::Commit(t) if !t.is_empty() => {
                self.preedit.clear();
                self.typed();
                if t.contains(['\n', '\r']) { self.session.paste(t.clone()) } else { self.session.write_bytes(t.as_bytes()) }
                true
            }
            Ime::Disabled => {
                self.preedit.clear();
                false
            }
            _ => false,
        }
    }

    /// Runs a terminal shortcut; false leaves its key to the program.
    pub fn perform(&self, action: Action, tx: &mut Tx) -> bool {
        let page = isize::from(self.size.get().1.saturating_sub(2).max(1) as i16);
        let id = self.id;
        match action {
            Action::Copy => match self.session.selected_text() {
                Some(t) => tx.copy(t),
                None => return false,
            },
            Action::SelectAll => self.session.select(SelectionOp::All),
            Action::Clear => {
                self.session.clear_scrollback();
                self.session.write_bytes(vec![0x0c]);
            }
            Action::Paste => tx.read_clipboard(move |app: &mut App, c, _| {
                if let Some(t) = app.term_by(id) {
                    t.paste(c.text());
                }
            }),
            Action::KillLine => self.session.write_bytes(vec![0x15]),
            Action::LineStart => self.session.write_bytes(vec![0x01]),
            Action::LineEnd => self.session.write_bytes(vec![0x05]),
            Action::PageUp => self.session.scroll(ScrollOp::Delta(-page)),
            Action::PageDown => self.session.scroll(ScrollOp::Delta(page)),
            Action::Top => self.session.scroll(ScrollOp::Top),
            Action::Bottom => self.session.scroll(ScrollOp::Bottom),
            // Without the Kitty protocol, what agents read as "newline, don't send".
            Action::Newline if self.session.snapshot().kitty_keyboard_flags == 0 => {
                self.typed();
                self.session.write_bytes(b"\x1b\r".to_vec());
            }
            _ => return false,
        }
        true
    }

    pub fn key(&self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let m = ev.mods;
        if m.cmd {
            return false;
        }
        // Option is Meta: the key it's on, with Alt.
        let meta = match (&ev.key, tx.key_base()) {
            (Key::Text(_), Some(c)) if m.alt && !m.ctrl && !c.is_control() => {
                Some(KeyEvent { key: Key::Text(if m.shift { c.to_uppercase().collect() } else { c.to_string() }), mods: m })
            }
            _ => None,
        };
        let Some(k) = key_input(meta.as_ref().unwrap_or(ev)) else { return false };
        self.typed();
        self.session.send_key(k);
        true
    }

    fn mouse(&self, kind: MouseKind, button: MouseBtn, x: f32, y: f32, tx: &Tx) {
        let m = tx.mods();
        // The encoder wants the pixels `resize` gave the cell's size in.
        let s = tx.scale();
        self.session.send_mouse(MouseInput { kind, button, x_px: x * s, y_px: y * s, shift: m.shift, ctrl: m.ctrl, alt: m.alt, cmd: m.cmd });
    }

    /// What is under a place in the pane that could be a link: an address, or a path.
    pub fn link(&self, x: f32, y: f32, cell: (f32, f32)) -> Option<String> {
        let (col, row) = ((x - PAD) / cell.0, (y - PAD) / cell.1);
        if col < 0.0 || row < 0.0 {
            return None;
        }
        let (col, row) = (col as u16, row as u16);
        if let Some(l) = self.session.hyperlink_at(col, row) {
            return Some(l);
        }
        let snap = self.session.snapshot();
        let cells = &snap.screen_rows.get(usize::from(row))?.cells;
        // A character to a cell, so a column is a place in it.
        let line: Vec<char> = cells.iter().map(|c| c.grapheme.chars().next().unwrap_or(' ')).collect();
        word(&line, usize::from(col))
    }

    pub fn drag(&mut self, d: &Drag, cell: (f32, f32), tx: &mut Tx) {
        let (x, y) = ((d.x - PAD).max(0.0), (d.y - PAD).max(0.0));
        let (cols, rows) = self.size.get();
        let (col, row) = (((x / cell.0) as u16).min(cols.max(1) - 1), ((y / cell.1) as u16).min(rows.max(1) - 1));
        let mods = tx.mods();
        if self.session.snapshot().mouse_tracking && !mods.shift {
            let kind = match d.phase {
                Phase::Down => MouseKind::Press,
                Phase::Move => MouseKind::Move,
                Phase::Up => MouseKind::Release,
            };
            return self.mouse(kind, MouseBtn::Left, x, y, tx);
        }
        let at = GridPoint::Viewport { col, row };
        match d.phase {
            Phase::Down if mods.shift && self.session.selected_text().is_some() => {
                self.anchor = None;
                self.session.select(SelectionOp::Extend(at));
            }
            Phase::Down => {
                self.anchor = Some((col, self.session.peek().scrollbar.offset as u32 + u32::from(row)));
                self.session.select(match d.clicks {
                    2 => SelectionOp::Word(at),
                    3.. => SelectionOp::Line(at),
                    _ => SelectionOp::Clear,
                });
            }
            Phase::Move => {
                if d.y < 0.0 || d.y > d.h {
                    self.session.scroll(ScrollOp::Delta(if d.y < 0.0 { -1 } else { 1 }));
                }
                if let Some((col, row)) = self.anchor.filter(|_| d.dx.hypot(d.dy) > 3.0) {
                    self.session.select(SelectionOp::Range { start: GridPoint::Screen { col, row }, end: at, rectangular: mods.alt });
                }
            }
            Phase::Up => self.anchor = None,
        }
    }

    pub fn wheel(&mut self, e: WheelEvent, cell: (f32, f32), tx: &Tx) {
        self.wheel += e.dy;
        let lines = (self.wheel / cell.1).trunc();
        if lines == 0.0 {
            return;
        }
        self.wheel -= lines * cell.1;
        let n = lines.abs().min(50.0) as usize;
        let snap = self.session.snapshot();
        if snap.mouse_tracking && !e.mods.shift {
            let b = if lines > 0.0 { MouseBtn::WheelUp } else { MouseBtn::WheelDown };
            for _ in 0..n {
                self.mouse(MouseKind::Press, b, (e.x - PAD).max(0.0), (e.y - PAD).max(0.0), tx);
            }
        } else if snap.alt_screen {
            let k = if lines > 0.0 { GhosttyKey::ArrowUp } else { GhosttyKey::ArrowDown };
            for _ in 0..n {
                self.session.send_key(KeyInput::press(k));
            }
        } else {
            self.session.scroll(ScrollOp::Delta(-(lines as isize)));
        }
    }

    /// The screen. Rows the emulator hasn't changed keep their shaped layout.
    pub fn view(&self, th: &Theme, version: u64, style: TextStyle, scale: f32, focused: bool) -> El {
        let (cw, ch) = cell(style, scale);
        // The cell is the advance rounded to device pixels: spacing puts glyphs back on it.
        let style = style.tracking(cw - rune::text::advance("MMMMMMMMMM", style) / 10.0);
        let snap = self.session.snapshot();
        let mut cache = self.rows.borrow_mut();
        if cache.0 != version {
            *cache = (version, HashMap::new());
        }
        let mut kept = HashMap::with_capacity(snap.screen_rows.len());
        let rows: Vec<Rc<GridRow>> = snap.screen_rows.iter().map(|r| {
            let key = (r.id, r.content_hash);
            let built = cache.1.get(&key).cloned().unwrap_or_else(|| Rc::new(grid_row(r, th, cw, ch, scale, style)));
            kept.insert(key, built.clone());
            built
        }).collect();
        cache.1 = kept;

        let (w, h) = (f32::from(snap.cols) * cw, f32::from(snap.rows) * ch);
        let c = snap.cursor;
        let mut screen = el().absolute(PAD, PAD).size(w, h);
        let shown = c.visible && c.in_viewport;
        let (x, y) = (f32::from(c.col) * cw, f32::from(c.row) * ch);
        let mut g = grid(snap.cols, cw, ch, rows).absolute(0.0, 0.0).size(w, h);
        if shown {
            g = g.grid_caret(c.col, c.row);
            let w = if c.wide_tail { cw * 2.0 } else { cw };
            let color = snap.cursor_color.to_rune();
            let cur = el().absolute(x, y).size(w, ch);
            screen = screen.child(match c.shape {
                _ if !focused => cur.border(1.0, color.alpha(0.7)),
                CursorShape::HollowBlock => cur.border(1.0, color),
                CursorShape::Bar => el().absolute(x, y).size(2.0, ch).fill(color),
                CursorShape::Underline => el().absolute(x, y + ch - 2.0).size(w, 2.0).fill(color),
                CursorShape::Block => cur.fill(color.alpha(0.55)),
            }.inert());
        }
        screen = screen.child(g);
        if focused && !c.password_input {
            screen = screen.child(el().key("terminal-ime").absolute(x, y).size(cw, ch).a11y_hidden().ime_cursor().ime_option_as_alt(true));
        }
        if !self.preedit.is_empty() {
            let n = self.preedit.chars().count() as u32;
            let label = rune::rich(self.preedit.clone(), vec![Span::new(0, self.preedit.len()).underline(th.accent)]);
            screen = screen.child(label.font(style).color(th.term.fg.to_rune()).nowrap().absolute(x, y).h(ch).min_w(n as f32 * cw).fill(th.term.bg.to_rune()).inert());
        }
        let sb = snap.scrollbar;
        let mut out = col().w_full().h_full().child(screen);
        if sb.total > sb.len && !sb.at_bottom {
            let t = (h * sb.len as f32 / sb.total as f32).max(24.0);
            let top = PAD + (h - t) * sb.offset as f32 / (sb.total - sb.len) as f32;
            out = out.child(el().pin(None, Some(top), Some(2.0), None).size(5.0, t).radius(2.5).fill(th.fg.alpha(0.25)).inert());
        }
        out
    }
}

fn grid_row(r: &TerminalRow, th: &Theme, cw: f32, ch: f32, scale: f32, base: TextStyle) -> GridRow {
    let mut shape = Shape::new();
    let mut line = String::with_capacity(r.cells.len());
    let mut spans: Vec<Span> = Vec::new();
    let mut pinned = Vec::new();
    for (i, c) in r.cells.iter().enumerate() {
        let has = |f| c.flags.contains(f);
        if has(CellFlags::WIDE_SPACER_TAIL) || has(CellFlags::INVISIBLE) {
            line.push(' ');
            continue;
        }
        let fg = if has(CellFlags::FAINT) { c.fg.to_rune().alpha(0.55) } else { c.fg.to_rune() };
        let (x, w) = (i as f32 * cw, f32::from(c.width.max(1)) * cw);
        if has(CellFlags::STRIKETHROUGH) {
            let y = (ch * 0.52).round();
            shape = shape.line([x, y], [x + w, y], 1.0, LineCap::Butt, fg);
        }
        let under = c.underline_color.map_or(fg, |u| u.to_rune());
        if !matches!(c.underline, UnderlineKind::None | UnderlineKind::Single) {
            shape = draw_special_underline(shape, c.underline, x, w, ch, under);
        }
        let mut chars = c.grapheme.chars();
        let single = chars.next().filter(|_| chars.next().is_none());
        if let Some(s) = single
            && draw_cell_art(&mut shape, s, x, cw, ch, scale, fg)
        {
            line.push(' ');
            continue;
        }
        let safe = c.grapheme.is_empty() || single.is_some_and(|s| s == ' ' || s.is_ascii_graphic() || ('\u{a0}'..='\u{24f}').contains(&s));
        if c.width != 1 || !safe {
            line.push(' ');
            let mut style = base;
            style.weight = if has(CellFlags::BOLD) { 700.0 } else { style.weight };
            style.italic = has(CellFlags::ITALIC);
            pinned.push((i as u16, u16::from(c.width.max(1)), c.grapheme.to_string(), style, fg));
            continue;
        }
        let start = line.len();
        if c.grapheme.is_empty() { line.push(' ') } else { line.push_str(&c.grapheme) }
        let mut s = Span::new(start, line.len()).color(fg);
        s.weight = has(CellFlags::BOLD).then_some(700.0);
        s.italic = has(CellFlags::ITALIC);
        s.underline = (c.underline == UnderlineKind::Single).then_some(under);
        match spans.last_mut() {
            Some(l) if l.end == s.start && (l.color, l.weight, l.italic, l.underline) == (s.color, s.weight, s.italic, s.underline) => l.end = s.end,
            _ => spans.push(s),
        }
    }
    let mut row = GridRow::new(line, spans, base).wraps(r.wrapped);
    for b in &r.bg_spans {
        if let Some(c) = b.color {
            row = row.fill(b.start_col, b.end_col, c.to_rune());
        }
        if b.selected {
            row = row.fill(b.start_col, b.end_col, th.selection);
        }
    }
    for (c, w, t, style, fg) in pinned {
        row = row.cell(c, w, t, style, fg);
    }
    row.shape(shape)
}

/// The run of `line` around `at` that an address or a path could be.
fn word(line: &[char], at: usize) -> Option<String> {
    let part = |c: &char| !c.is_whitespace() && !matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '│' | '┃' | '\u{e000}'..='\u{f8ff}');
    line.get(at).filter(|c| part(c))?;
    let start = line[..at].iter().rposition(|c| !part(c)).map_or(0, |i| i + 1);
    let end = line[at..].iter().position(|c| !part(c)).map_or(line.len(), |i| at + i);
    let s: String = line[start..end].iter().collect();
    let s = s.trim_end_matches(['.', ':', '!', '?']);
    (!s.is_empty()).then(|| s.to_owned())
}

/// A path and the line after it, as compilers and agents write them: `src/a.rs:40:7`.
pub fn place(s: &str) -> (&str, Option<usize>) {
    let number = |s: &str| s.parse::<usize>().ok().filter(|n| *n > 0);
    match s.rsplit_once(':').and_then(|(p, n)| Some((p, number(n)?))) {
        Some((p, n)) => match p.rsplit_once(':').and_then(|(q, l)| Some((q, number(l)?))) {
            Some((q, l)) => (q, Some(l)),
            None => (p, Some(n)),
        },
        None => (s, None),
    }
}

fn key_input(ev: &KeyEvent) -> Option<KeyInput> {
    use GhosttyKey as G;
    let m = ev.mods;
    const F: [G; 12] = [G::F1, G::F2, G::F3, G::F4, G::F5, G::F6, G::F7, G::F8, G::F9, G::F10, G::F11, G::F12];
    let (key, text, base) = match &ev.key {
        Key::Enter => (G::Enter, None, Some(13)),
        Key::Backspace => (G::Backspace, None, Some(0x7f)),
        Key::Delete => (G::Delete, None, None),
        Key::Tab => (G::Tab, None, Some(9)),
        Key::Escape => (G::Escape, None, Some(27)),
        Key::Up => (G::ArrowUp, None, None),
        Key::Down => (G::ArrowDown, None, None),
        Key::Left => (G::ArrowLeft, None, None),
        Key::Right => (G::ArrowRight, None, None),
        Key::Home => (G::Home, None, None),
        Key::End => (G::End, None, None),
        Key::PageUp => (G::PageUp, None, None),
        Key::PageDown => (G::PageDown, None, None),
        Key::Function(n @ 1..=12) => (F[usize::from(*n) - 1], None, None),
        Key::Text(s) => {
            let mut chars = s.chars();
            let first = chars.next()?;
            if chars.next().is_some() {
                (G::Unidentified, Some(s.clone()), Some(first as u32))
            } else {
                let (k, b) = char_key(first);
                (k, (!m.ctrl && !m.alt).then(|| s.clone()), Some(b))
            }
        }
        _ => return None,
    };
    Some(KeyInput { key, action: KeyAction::Press, shift: m.shift, ctrl: m.ctrl, alt: m.alt, cmd: false, text, unshifted_codepoint: base })
}

fn char_key(c: char) -> (GhosttyKey, u32) {
    use GhosttyKey as G;
    const LETTERS: [G; 26] = [
        G::A, G::B, G::C, G::D, G::E, G::F, G::G, G::H, G::I, G::J, G::K, G::L, G::M,
        G::N, G::O, G::P, G::Q, G::R, G::S, G::T, G::U, G::V, G::W, G::X, G::Y, G::Z,
    ];
    const REST: [(&str, G); 22] = [
        ("0)", G::Digit0), ("1!", G::Digit1), ("2@", G::Digit2), ("3#", G::Digit3), ("4$", G::Digit4), ("5%", G::Digit5), ("6^", G::Digit6),
        ("7&", G::Digit7), ("8*", G::Digit8), ("9(", G::Digit9), (" ", G::Space), ("-_", G::Minus), ("=+", G::Equal), ("[{", G::BracketLeft),
        ("]}", G::BracketRight), ("\\|", G::Backslash), (";:", G::Semicolon), ("'\"", G::Quote), (",<", G::Comma), (".>", G::Period), ("/?", G::Slash), ("`~", G::Backquote),
    ];
    let low = c.to_ascii_lowercase();
    if low.is_ascii_lowercase() {
        return (LETTERS[(low as u8 - b'a') as usize], low as u32);
    }
    REST.iter().find(|(s, _)| s.contains(c)).map_or((G::Unidentified, c as u32), |(s, k)| (*k, s.as_bytes()[0] as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_where_they_are() {
        let line: Vec<char> = "see (src/a.rs:40:7), or https://x.dev/a?b=1.".chars().collect();
        assert_eq!(word(&line, 8).as_deref(), Some("src/a.rs:40:7"));
        assert_eq!(word(&line, 30).as_deref(), Some("https://x.dev/a?b=1"));
        assert_eq!((word(&line, 3), word(&line, 99)), (None, None));
        assert_eq!(place("src/a.rs:40:7"), ("src/a.rs", Some(40)));
        assert_eq!(place("a.rs:12"), ("a.rs", Some(12)));
        assert_eq!(place("a.rs:x"), ("a.rs:x", None));
    }
}
