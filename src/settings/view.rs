//! The settings view: a section's options as controls, or the file itself as text.

use std::collections::HashMap;

use rune::{Cursor, El, el, Key, KeyEvent, ScrollSpec, Span, TextEdit, Tx, col, row, rule, spacer, text, text_input};
use rune_kit::{ScrollBar, Switch, TextInput, syntax};
use serde_json::{Value, json};

use super::schema::{Kind, Opt, Section};
use super::{FILE, File, keymap};
use crate::app::{App, EditorTab};
use crate::theme::{self, Theme};
use crate::ui::{self, button};

pub const EDITOR: &str = "settings-editor";

#[derive(Clone, Copy, PartialEq)]
enum Reset {
    Section,
    All,
}

#[derive(Default)]
pub struct Settings {
    section: usize,
    /// The file's text being edited, in the editor view.
    pub editor: Option<TextEdit>,
    /// What the editor's text started from.
    base: String,
    /// The option whose key is being recorded.
    recording: Option<String>,
    /// An option and why what was last entered for it was refused.
    refused: Option<(String, String)>,
    /// What is being typed in text fields, by option, each with the text it started from: a
    /// field losing the keyboard is touched once more, and that must not count as typing.
    typing: HashMap<String, (TextEdit, String)>,
    /// Shows only options with this in their names.
    filter: TextEdit,
    /// The reset that was pressed once.
    sure: Option<Reset>,
}

impl Settings {
    pub fn dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.text != self.base)
    }

    fn calm(&mut self) {
        (self.recording, self.refused, self.sure) = (None, None, None);
    }
}

impl App {
    pub fn open_settings(&mut self, tx: &mut Tx) {
        // Where the `ina` command stands may have changed in a shell meanwhile.
        if self.editor_tab != EditorTab::Settings {
            self.shell_command(None);
        }
        let editing = self.settings.get_or_insert_with(Settings::default).editor.is_some();
        if self.editor_tab != EditorTab::Settings {
            self.show_editor(EditorTab::Settings);
            if editing { tx.focus_when_shown(EDITOR, false) } else { tx.blur() }
        }
        tx.scroll_into_view("tab-settings");
    }

    pub fn pause_settings(&mut self) {
        self.commit_all();
        if let Some(s) = &mut self.settings {
            s.calm();
        }
    }

    pub fn close_settings(&mut self) {
        self.commit_all();
        if !self.save_settings() {
            return;
        }
        self.settings = None;
        if self.editor_tab == EditorTab::Settings {
            self.after_close_editor();
        }
    }

    /// Reads the file again, and applies it if it changed.
    pub fn reload_settings(&mut self) {
        if self.file.reload() {
            self.apply_settings();
        }
    }

    pub fn apply_settings(&mut self) {
        self.apply_config();
        // The editor follows the file until something is typed in it.
        let text = self.file.text();
        if let Some(s) = &mut self.settings
            && !s.dirty()
        {
            // The same field, so it keeps the keyboard.
            if let Some(e) = &mut s.editor
                && e.text != text
            {
                e.text.clone_from(&text);
            }
            s.base = text;
        }
    }

    fn edit_settings(&mut self, f: impl FnOnce(&mut File) -> Result<(), String>) {
        if let Some(s) = &mut self.settings {
            s.calm();
        }
        if let Err(e) = f(&mut self.file) {
            self.say(e);
        }
        self.apply_settings();
    }

    /// Writes the editor's text; true unless it couldn't be.
    pub fn save_settings(&mut self) -> bool {
        let Some(s) = self.settings.as_mut().filter(|s| s.dirty()) else { return true };
        let text = s.editor.as_ref().map(|e| e.text.clone()).unwrap_or_default();
        self.file.reload();
        let on_disk = self.file.text();
        if on_disk != s.base && on_disk != text {
            s.base = on_disk;
            self.say(format!("{FILE} was changed elsewhere meanwhile. Save again to replace it with this text"));
            return false;
        }
        if let Err(e) = self.file.save(&text) {
            self.say(e);
            return false;
        }
        if let Some(s) = &mut self.settings {
            s.base = text;
        }
        self.apply_settings();
        true
    }

    fn settings_mode(&mut self, editor: bool, tx: &mut Tx) {
        self.commit_all();
        if !self.save_settings() {
            return;
        }
        let text = self.file.text();
        if let Some(s) = &mut self.settings {
            s.calm();
            s.typing.clear();
            s.editor = editor.then(|| {
                let mut e = TextEdit::new(text.clone());
                // At the top, where it shows: a new field's is at the end.
                e.set_caret(0);
                e
            });
            s.base = text;
        }
        if editor { tx.focus_when_shown(EDITOR, false) } else { tx.blur() }
    }

    fn reset_settings(&mut self, what: Reset) {
        // Text typed and not saved goes in the file first, so the backup has it.
        if !self.save_settings() {
            return;
        }
        let Some(s) = &mut self.settings else { return };
        if s.sure.replace(what) != Some(what) {
            return;
        }
        s.calm();
        s.typing.clear();
        let Some(id) = self.file.schema.sections.get(s.section).map(|s| s.id) else { return };
        let had = !self.file.values.is_empty() || self.file.broken.is_some();
        let kept = self.file.backup().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let done = match what {
            Reset::Section => self.file.reset_section(id),
            Reset::All => self.file.reset_all(),
        };
        match done {
            Err(e) => self.say(e),
            Ok(()) if had => self.say(format!("Reset. The file as it was is in {kept}")),
            Ok(()) => self.say("Reset"),
        }
        self.apply_settings();
    }

    /// Why setting `id` to `value` would be refused when read, or would spoil another choice.
    fn refusal(&self, id: &str, value: &Value) -> Option<String> {
        let mut values = self.file.values.clone();
        values.insert(id.to_owned(), value.clone());
        let mut issues = self.file.schema.check(&values);
        if let Some(e) = issues.remove(id) {
            return Some(e.replace(". The default is used", ""));
        }
        // Taking a key from a default is fine.
        let spoilt = issues.keys().find(|k| self.file.values.contains_key(*k) && !self.file.issues.contains_key(*k))?;
        Some(format!("It is already set for “{}”", self.file.schema.option(spoilt).map_or("", |o| &o.title)))
    }

    /// Sets an option from a control, unless it would be refused.
    pub fn choose(&mut self, id: &str, value: Value) -> bool {
        match self.refusal(id, &value) {
            Some(e) => {
                if let Some(s) = &mut self.settings {
                    s.refused = Some((id.to_owned(), e));
                }
                false
            }
            None => {
                self.edit_settings(|f| f.set(id, &value));
                true
            }
        }
    }

    /// Takes what was typed for an option.
    fn commit(&mut self, id: &str) {
        let Some(typed) = self.settings.as_ref().and_then(|s| s.typing.get(id)).filter(|(e, from)| e.text != *from).map(|(e, _)| e.text.trim().to_owned()) else {
            if let Some(s) = &mut self.settings {
                s.typing.remove(id);
            }
            return;
        };
        let Some(o) = self.file.schema.option(id) else { return };
        let value = match o.kind {
            Kind::Number { .. } => match typed.parse::<i64>() {
                Ok(n) => json!(n),
                Err(_) => typed.parse::<f64>().map_or(json!(typed), |n| json!(n)),
            },
            _ => json!(typed),
        };
        if (self.file.schema.value(&self.file.values, id) == value || self.choose(id, value))
            && let Some(s) = &mut self.settings {
                s.typing.remove(id);
                if s.refused.as_ref().is_some_and(|r| r.0 == id) {
                    s.refused = None;
                }
            }
    }

    fn commit_all(&mut self) {
        let ids: Vec<String> = self.settings.iter().flat_map(|s| s.typing.keys().cloned()).collect();
        for id in ids {
            self.commit(&id);
        }
    }

    pub fn recording(&self) -> bool {
        self.settings.as_ref().is_some_and(|s| s.recording.is_some())
    }

    /// A key press while a key is being recorded.
    pub fn record(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(id) = self.settings.as_ref().and_then(|s| s.recording.clone()) else { return false };
        let m = ev.mods;
        if ev.key == Key::Escape && !(m.cmd || m.ctrl || m.alt || m.shift) {
            if let Some(s) = &mut self.settings {
                s.calm();
            }
            return true;
        }
        if let Some(chord) = keymap::pressed(ev, tx) {
            self.choose(&id, json!(keymap::spec(&chord)));
        }
        true
    }
}

fn belongs(id: &str, section: &str) -> bool {
    id == section || id.strip_prefix(section).is_some_and(|r| r.starts_with('.'))
}

pub fn view(a: &App, th: &Theme, s: &Settings, code: rune::TextStyle) -> El {
    let editing = s.editor.is_some();
    let (mut left, mut bar) = (row().key("settings-sections").h(ui::BAR).min_w(0.0).shrink().gap(ui::XS).center_y().scroll_x(), row().h(ui::BAR).grow(1.0).min_w(280.0).gap(ui::XS).center_y().justify_end());
    if editing {
        left = left.child(text(FILE).font(th.kit.ty.ui_medium).color(th.fg).pl(ui::M));
    } else {
        for (i, sec) in a.file.schema.sections.iter().enumerate() {
            let mut tab = button(th, format!("section:{}", sec.id), sec.title, i == s.section, move |a, _| {
                a.commit_all();
                if let Some(s) = &mut a.settings {
                    s.calm();
                    s.section = i;
                }
            });
            if a.file.issues.keys().any(|id| belongs(id, sec.id)) {
                tab = tab.gap(ui::S).child(ui::dot(th.warning).key(format!("wrong:{}", sec.id)));
            }
            left = left.child(tab);
        }
    }
    let reset = |what: Reset, label: &str| if s.sure == Some(what) { format!("Press again: {}", label.to_lowercase()) } else { label.to_owned() };
    if !editing {
        bar = bar.child(row().w(180.0).min_w(40.0).shrink().pr(ui::M).child(ui::frame(th, s.filter.focused, false).key("settings-filter").w_full().px(ui::M)
            .child(ui::typed(th, "settings-filter-input", &s.filter, "Find a setting").on_edit(|a: &mut App| &mut a.settings.get_or_insert_default().filter))));
    }
    // It must not reset what isn't shown, so a section with hidden options has none.
    if !editing && a.file.broken.is_none() && a.file.schema.sections.get(s.section).is_some_and(|x| x.options.iter().all(|o| !o.hidden)) {
        bar = bar.child(button(th, "reset-section".into(), &reset(Reset::Section, "Reset section"), s.sure == Some(Reset::Section), |a, _| a.reset_settings(Reset::Section)));
    }
    bar = bar.child(button(th, "reset-all".into(), &reset(Reset::All, "Reset all"), s.sure == Some(Reset::All), |a, _| a.reset_settings(Reset::All)))
        .child(if editing {
            button(th, "settings-ui".into(), if s.dirty() { "Settings (save) •" } else { "Settings" }, false, |a, tx| a.settings_mode(false, tx))
        } else {
            button(th, "settings-file".into(), FILE, false, |a, tx| a.settings_mode(true, tx))
        });
    let body = match &s.editor {
        Some(e) => editor(th, e, code),
        None => options(a, th, s),
    };
    // In a narrow window the sections have a line of their own.
    let bar = ui::bar(th).gap(0.0).flex_wrap().child(left).child(bar);
    col().key("settings").w_full().h_full().fill(th.bg).child(bar).child(col().w_full().grow(1.0).min_h(0.0).child(body))
}

fn editor(th: &Theme, e: &TextEdit, code: rune::TextStyle) -> El {
    let spans: Vec<Span> = th.syntax.spans(&syntax::Highlighter::builtin().highlight(Some("json5"), &e.text), 0);
    let field = text_input(e, code).key(EDITOR).label("Settings file").spans(spans).color(th.fg).caret(th.fg, th.selection).line_home_end(true)
        .w_full().min_h(400.0).px(ui::XL).py(ui::M)
        .on_edit(|a: &mut App| a.settings.get_or_insert_default().editor.get_or_insert_with(|| TextEdit::new("")))
        .on_submit(|a: &mut App, _: &mut Tx| {
            if let Some(e) = a.settings.as_mut().and_then(|s| s.editor.as_mut()) {
                e.insert("\n");
            }
        })
        .on_input_key(|a: &mut App, ev, _: &mut Tx| {
            let tab = ev.key == Key::Tab && !ev.mods.shift && !ev.mods.ctrl;
            if let Some(e) = a.settings.as_mut().and_then(|s| s.editor.as_mut()).filter(|_| tab) {
                e.insert("  ");
            }
            tab
        });
    col().key("settings-text").w_full().h_full().scroll(ScrollSpec::default()).child(field).scroll_bar(&th.kit)
}

fn options(a: &App, th: &Theme, s: &Settings) -> El {
    let (k, f) = (&th.kit, &a.file);
    let mut list = col().w_full().max_w(ui::PAGE).pb(60.0);
    let say = |t: String, c: rune::Color| text(t).font(k.ty.small).color(c);
    if let Some(e) = &f.broken {
        list = list.child(col().key("settings-broken").w_full().px(12.0).py(10.0).gap(4.0).radius(6.0).border(1.0, th.error)
            .child(text(format!("{FILE} can't be read, so every default is in use")).font(k.ty.ui_medium).color(th.error))
            .child(say(e.clone(), th.fg))
            .child(say("Fix it in the file, or reset everything.".into(), k.c.text_muted)));
    }
    // What is in the file and means nothing: here whatever the section, if it's in none.
    let section = f.schema.sections.get(s.section);
    let mut stray: Vec<(&String, &String)> = f.issues.iter().filter(|(id, _)| {
        f.schema.option(id).is_none() && (section.is_some_and(|x| belongs(id, x.id)) || !f.schema.sections.iter().any(|x| belongs(id, x.id)))
    }).collect();
    stray.sort();
    for (id, e) in stray {
        let gone = id.clone();
        list = list.child(row().key(format!("set:{id}")).w_full().h(34.0).gap(10.0).center_y()
            .child(text(id.clone()).font(k.ty.ui_compact).color(th.fg)).child(say(e.clone(), th.warning)).child(spacer())
            .child(button(th, format!("reset:{id}"), "Remove", false, move |a, _| a.edit_settings(|f| f.reset(&gone)))));
    }
    let Some(section): Option<&Section> = section else { return list };
    // A key for what no plugin does yet isn't offered, unless the file has one.
    let serving = a.registry.all::<dyn ina_plugin::LanguageServer>().next().is_some();
    let shown = |o: &&Opt| f.issues.contains_key(&o.id)
        || !o.hidden && (serving || f.values.contains_key(&o.id) || !keymap::served_only(&o.id));
    let wanted = s.filter.text.trim().to_lowercase();
    if !wanted.is_empty() {
        let mut none = true;
        for sec in &f.schema.sections {
            let found: Vec<&Opt> = sec.options.iter().filter(shown).filter(|o| {
                let all = format!("{} {} {}", o.id.replace(['_', '.'], " "), format_args!("{} {}", o.title, o.about), a.keys.chords(o.key()).iter().map(keymap::spec).collect::<Vec<_>>().join(" ")).to_lowercase();
                wanted.split_whitespace().all(|w| all.contains(w))
            }).collect();
            if !found.is_empty() {
                none = false;
                list = list.child(text(sec.title).font(k.ty.small_medium).color(k.c.text_faint).pt(ui::XL).pb(ui::S));
            }
            for o in found {
                list = list.child(option(a, th, s, o)).child(rule(1.0, th.border.alpha(0.5)));
            }
        }
        if wanted.split_whitespace().all(|w| SHELL_WORDS.contains(w)) {
            none = false;
            list = list.child(text("Shell").font(k.ty.small_medium).color(k.c.text_faint).pt(ui::XL).pb(ui::S)).child(shell_command(a, th));
        }
        if none {
            list = list.child(say(format!("No setting matches “{}”", s.filter.text.trim()), k.c.text_faint));
        }
        return page(th, "settings-list:found".into(), list);
    }
    let mut group = "";
    for o in section.options.iter().filter(shown) {
        if o.group != group {
            group = o.group;
            list = list.child(text(group).font(k.ty.small_medium).color(k.c.text_faint).pt(ui::XL).pb(ui::S));
        }
        list = list.child(option(a, th, s, o)).child(rule(1.0, th.border.alpha(0.5)));
    }
    if section.id == "editor" {
        list = list.child(text("Shell").font(k.ty.small_medium).color(k.c.text_faint).pt(ui::XL).pb(ui::S)).child(shell_command(a, th));
    }
    page(th, format!("settings-list:{}", section.id), list)
}

/// What finds the shell command in a search of the settings.
const SHELL_WORDS: &str = "ina command shell terminal path install open folder code";

/// The `ina` command: where it is, and a button to install or remove it. It isn't in the file.
fn shell_command(a: &App, th: &Theme) -> El {
    use crate::shell::Status;
    let (k, sh) = (&th.kit, &a.shell);
    let link = sh.place.as_ref().map_or_else(|| "~/.local/bin/ina".into(), |p| p.link.display().to_string());
    let say = |t: String, c: rune::Color| text(t).font(k.ty.small).color(c).wrap().w_full();
    let mut what = col().grow(1.0).min_w(90.0).gap(3.0)
        .child(text("Open folders with “ina .” in a shell").font(k.ty.ui_compact).color(th.fg).wrap().w_full())
        .child(say(match sh.status {
            None => "Looking…".into(),
            Some(Status::Unbundled) => "Only Ina.app has the command. Install Ina with install.sh, or from its disk image".into(),
            Some(Status::Missing) => format!("As “code .” does. Links {link}"),
            Some(Status::Installed) => format!("Linked at {link}"),
            Some(Status::Other) => format!("{link} is something else, so Ina leaves it alone"),
        }, k.c.text_muted).key("shell-command-status"));
    if sh.status == Some(Status::Installed) && !sh.on_path
        && let Some(bin) = sh.place.as_ref().and_then(|p| p.link.parent())
    {
        what = what.child(say(format!("{} isn't on your shell's PATH: add it there to use ina", bin.display()), th.warning));
    }
    if let Some(e) = &sh.error {
        what = what.child(say(e.clone(), th.warning).key("shell-command-error"));
    }
    let mut line = row().key("set:shell-command").w_full().min_h(44.0).py(ui::M).gap(ui::M).center_y().child(what);
    line = line.child(match (sh.busy, sh.status) {
        (true, _) => say("…".into(), k.c.text_muted).w(20.0),
        (false, Some(Status::Missing)) => button(th, "shell-command-install".into(), "Install", false, |a, _| a.shell_command(Some(true))),
        (false, Some(Status::Installed)) => button(th, "shell-command-remove".into(), "Remove", false, |a, _| a.shell_command(Some(false))),
        _ => el(),
    });
    line
}

/// Options no wider than can be read across, from the bar's own edge.
fn page(th: &Theme, key: String, list: El) -> El {
    ui::scrolls(th, key, col().w_full().px(ui::XL).pt(ui::S).child(list)).h_full()
}

fn option(a: &App, th: &Theme, s: &Settings, o: &Opt) -> El {
    let (k, f) = (&th.kit, &a.file);
    let usable = f.broken.is_none();
    let wrong = s.refused.as_ref().filter(|r| r.0 == o.id).map(|r| &r.1).or_else(|| f.issues.get(&o.id));
    let mut what = col().grow(1.0).min_w(90.0).gap(3.0).child(text(o.title.clone()).font(k.ty.ui_compact).color(th.fg).wrap().w_full());
    if !o.about.is_empty() {
        what = what.child(text(o.about).font(k.ty.small).color(k.c.text_muted).wrap().w_full());
    }
    if o.id == "appearance.font_family" {
        what = what.child(text("Aa 0O 1Il  {} => !=").font(k.ty.mono.family(a.mono)).color(th.fg).truncate());
    }
    if let Some(e) = wrong {
        what = what.child(text(e.clone()).font(k.ty.small).color(th.warning).wrap().w_full().key(format!("issue:{}", o.id)));
    }
    // A plugin that is on, and lacks what it can install.
    let missing = o.id.strip_prefix("plugins.").and_then(|p| a.missing.get_key_value(p));
    if let Some((_, m)) = missing {
        what = what.child(text(format!("It can install {}", m.about)).font(k.ty.small).color(k.c.text_muted).wrap().w_full());
        if let Some(e) = &m.error {
            what = what.child(text(format!("Installing failed: {e}")).font(k.ty.small).color(th.warning).wrap().w_full().key(format!("install-error:{}", o.id)));
        }
    }
    let mut line = row().key(format!("set:{}", o.id)).w_full().min_h(44.0).py(ui::M).gap(ui::M).center_y().child(what);
    if let Some((&plugin, m)) = missing {
        line = line.child(match m.installing {
            true => text("Installing…").font(k.ty.small).color(k.c.text_muted).key(format!("installing:{}", o.id)),
            false => button(th, format!("install:{}", o.id), "Install", false, move |a, _| a.install(plugin)),
        });
    }
    // A switch is its own way back.
    if usable && f.values.contains_key(&o.id) && (o.kind != Kind::Bool || wrong.is_some()) {
        let id = o.id.clone();
        line = line.child(button(th, format!("reset:{id}"), "Reset", false, move |a, _| {
            if let Some(s) = &mut a.settings {
                s.typing.remove(&id);
            }
            a.edit_settings(|f| f.reset(&id));
        }));
    }
    let value = f.schema.value(&f.values, &o.id);
    let id = o.id.clone();
    match &o.kind {
        Kind::Keys => keys(a, th, s, o, line, usable),
        Kind::Bool => {
            let on = value == true;
            let mut switch = Switch::new(on).label(o.title.clone()).hide_label();
            if usable {
                switch = switch.on_toggle_tx(move |a: &mut App, tx| { tx.instant(); a.choose(&id, json!(!on)); });
            }
            line.child(switch.build(k).key(format!("switch:{}", o.id)))
        }
        Kind::Theme => {
            let all = f.schema.previews();
            let mut grid = col().w_full().gap(ui::M).pb(ui::M);
            for (heading, light) in [("Dark", false), ("Light", true)] {
                let group: Vec<_> = all.iter().filter(|p| p.light == light).collect();
                if group.is_empty() {
                    continue;
                }
                grid = grid.child(ui::heading(th, heading)).child(row().w_full().flex_wrap().gap(ui::M).children(group.into_iter().map(|p| {
                    let (id, name, on) = (id.clone(), p.name.clone(), value == p.name.as_str());
                    swatch(th, p, on, move |a: &mut App| {
                        if a.file.broken.is_none() {
                            a.choose(&id, json!(name));
                        }
                    })
                })));
            }
            col().w_full().child(line).child(grid)
        }
        Kind::Text | Kind::Number { .. } => {
            let shown = match &value {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let edit = s.typing.get(&id).map_or_else(|| TextEdit::new(shown.clone()), |t| t.0.clone());
            let (one, two, three) = (id.clone(), id.clone(), id.clone());
            let width = match (id.as_str(), &o.kind) {
                ("appearance.font_family", _) => 340.0,
                (_, Kind::Text) => 240.0,
                _ => 100.0,
            };
            let mut input = TextInput::new(&edit).label(o.title.clone()).width(None).invalid(wrong.is_some());
            if id == "appearance.font_family" {
                input = input.placeholder("'JetBrains Mono', 'Fira Code', Menlo");
            }
            if usable {
                input = input
                    .on_edit(move |a: &mut App| &mut a.settings.get_or_insert_default().typing.entry(one.clone()).or_insert_with(|| (TextEdit::new(shown.clone()), shown.clone())).0)
                    .on_submit(move |a: &mut App, _: &mut Tx| a.commit(&two))
                    .on_blur(move |a: &mut App, _: &mut Tx| a.commit(&three));
            }
            line.child(ui::frame(th, edit.focused, wrong.is_some()).key(format!("input:{id}")).w(width).min_w(80.0).shrink().child(input.plain().build(k)))
        }
        Kind::Words => {
            let words: Vec<&str> = value.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let shown = if words.is_empty() { "Found by the plugin".to_owned() } else { words.join(" ") };
            line.child(text(shown).font(k.ty.small).color(k.c.text_muted).max_w(300.0).truncate())
                .child(button(th, format!("edit:{id}"), "Edit in file", false, |a, tx| a.settings_mode(true, tx)))
        }
    }
}

/// A theme as a card: its sidebar and a few lines of code in its own colours, then its name.
fn swatch(th: &Theme, p: &theme::Preview, on: bool, press: impl Fn(&mut App) + 'static) -> El {
    const W: f32 = 132.0;
    let bar = |c: rune::Color, w: f32| el().size(w, 4.0).radius(2.0).fill(c);
    let [keyword, string, function] = p.code;
    let code = col().grow(1.0).px(ui::M).py(ui::M).gap(5.0)
        .child(row().gap(ui::S).child(bar(keyword, 14.0)).child(bar(function, 26.0)).child(bar(p.fg.alpha(0.5), 10.0)))
        .child(row().gap(ui::S).pl(ui::M).child(bar(p.fg.alpha(0.7), 18.0)).child(bar(string, 34.0)))
        .child(row().gap(ui::S).pl(ui::M).child(bar(keyword, 10.0)).child(bar(p.fg.alpha(0.5), 24.0)))
        .child(row().gap(ui::S).child(bar(p.fg.alpha(0.5), 6.0)).child(spacer()).child(el().size(10.0, 10.0).radius(5.0).fill(p.accent)));
    let face = row().w_full().h(64.0).radius(ui::ROUND).clip_rounded(ui::ROUND).fill(p.bg).border(1.0, p.border.mix(p.fg, 0.08))
        .child(el().w(18.0).h_full().fill(p.sidebar).border_sides([0.0, 1.0, 0.0, 0.0], p.border))
        .child(code);
    let k = &th.kit;
    let e = col().key(format!("theme:{}", p.name)).role("radio").label(p.name.clone()).focus_selected(on).w(W).px(6.0).py(6.0).gap(ui::S)
        .radius(ui::ROUND + ui::XS).border(1.5, if on { th.accent } else { rune::Color::TRANSPARENT }).hover_fill(th.hover)
        .on_press(move |a: &mut App, tx: &mut Tx| { tx.instant(); press(a) })
        .child(face)
        .child(text(p.name.clone()).font(k.ty.small_medium).color(if on { th.fg } else { k.c.text_muted }).truncate().w_full());
    if on { e.fill(th.sidebar_selected) } else { e }
}

fn keys(a: &App, th: &Theme, s: &Settings, o: &Opt, mut line: El, usable: bool) -> El {
    let k = &th.kit;
    let recording = s.recording.as_ref() == Some(&o.id);
    let chords: Vec<String> = a.keys.chords(o.key()).iter().map(rune::Chord::label).collect();
    let shown = match recording {
        true => "Press the keys, or Esc".to_owned(),
        false if chords.is_empty() => "None".to_owned(),
        false => chords.join("  "),
    };
    if usable && !chords.is_empty() {
        let id = o.id.clone();
        line = line.child(button(th, format!("unset:{id}"), "Unset", false, move |a, _| a.edit_settings(|f| f.set(&id, &Value::Null))));
    }
    let color = if recording { th.accent } else if chords.is_empty() { k.c.text_faint } else { th.fg };
    let mut key = row().key(format!("keys:{}", o.id)).role("button").label(format!("{}: {shown}", o.title)).focusable(true).h(ui::ROW).w(150.0).min_w(90.0).shrink().px(ui::M).radius(ui::ROUND).center()
        .fill(th.fg.alpha(0.04)).border(1.0, if recording { th.accent } else { ui::edge(th) })
        .child(text(shown).font(k.ty.ui_compact).color(color).min_w(0.0).truncate());
    if usable {
        let id = o.id.clone();
        key = key.hover_fill(th.hover).cursor(Cursor::Pointer).on_press(move |a: &mut App, tx: &mut Tx| {
            tx.instant();
            if let Some(s) = &mut a.settings {
                s.calm();
                s.recording = Some(id.clone());
            }
        });
    }
    line.child(key)
}
