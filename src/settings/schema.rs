//! What `config.json5` may say, and what Ina makes of it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use ina_plugin::Plugin;
use serde_json::{Value, json};

use super::keymap::{ACTIONS, Keymap};
use super::{Values, json5};
use crate::theme;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Keys,
    Bool,
    Text,
    /// A number between two, whole or not.
    Number { min: f64, max: f64, whole: bool },
    /// A theme's name.
    Theme,
    /// Text of several words, each its own item.
    Words,
}

pub struct Opt {
    /// "section.key".
    pub id: String,
    pub group: &'static str,
    pub title: String,
    /// A line under the title; may be empty.
    pub about: &'static str,
    /// Only in the file, unless something is wrong with it.
    pub hidden: bool,
    pub kind: Kind,
    pub default: Value,
}

impl Opt {
    pub fn key(&self) -> &str {
        self.id.split_once('.').map_or(&self.id, |x| x.1)
    }
}

pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    help: &'static str,
    pub options: Vec<Opt>,
}

pub struct Schema {
    pub sections: Vec<Section>,
    themes: PathBuf,
}

/// The settings as Ina uses them.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub theme: String,
    /// Ordered CSS font families for code and the terminal. Empty uses system monospace.
    pub font_family: String,
    pub font_size: f32,
    pub wrap_column: usize,
    pub auto_close_brackets: bool,
    /// The next and previous editor tab are the ones used last, not the ones beside it.
    pub tabs_by_recent: bool,
    /// Edited files save themselves once typing pauses for `auto_save_delay` seconds, and when the window loses focus.
    pub auto_save: bool,
    /// The commit that last changed the caret's line, at its end.
    pub inline_blame: bool,
    pub auto_save_delay: f64,
    pub terminal_font_size: f32,
    /// The changes, and a search's results, in their folders rather than as a list.
    pub changes_tree: bool,
    pub search_tree: bool,
    pub terminal_scrollback: usize,
    /// Whether a plugin may run programs that are part of the project being viewed.
    pub project_programs: bool,
    /// How many worktrees keep their language servers, by most recent use.
    pub keep_worktrees: usize,
    pub plugins: BTreeMap<String, PluginConfig>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginConfig {
    pub on: bool,
    /// Its language server's program and arguments; empty lets the plugin find one.
    pub command: Vec<String>,
}

const FONT: Kind = Kind::Number { min: 8.0, max: 32.0, whole: false };

impl Schema {
    /// `themes` is the folder with the user's.
    pub fn new(plugins: &[Box<dyn Plugin>], themes: &Path) -> Schema {
        let opt = |id: &str, title: &str, kind: Kind, default: Value| Opt { id: id.into(), group: "", title: title.into(), about: "", hidden: false, kind, default };
        let hidden = |o: Opt| Opt { hidden: true, ..o };
        // A switch for each plugin; the rest is for the file.
        let mut plugin: Vec<Opt> = plugins.iter()
            .map(|p| Opt { about: p.description(), ..opt(&format!("plugins.{}", p.name()), p.title(), Kind::Bool, json!(false)) }).collect();
        plugin.extend(plugins.iter().map(|p| hidden(opt(&format!("plugins.{}_command", p.name()), &format!("Program for {}, and its arguments", p.title()), Kind::Words, json!([])))));
        plugin.push(hidden(opt("plugins.project_programs", "Run programs that belong to the project being viewed", Kind::Bool, json!(true))));
        plugin.push(hidden(opt("plugins.keep_worktrees", "Worktrees that keep their language servers running", Kind::Number { min: 1.0, max: 20.0, whole: true }, json!(2))));
        Schema {
            themes: themes.to_owned(),
            sections: vec![
                Section { id: "appearance", title: "Appearance", help: "A theme is a built-in one or the name of a VS Code theme's file in themes/", options: vec![
                    opt("appearance.theme", "Theme", Kind::Theme, json!("Ina Ink")),
                    Opt { about: "Editor and terminal. Separate names with commas, preferred font first. Leave blank for system monospace.", ..opt("appearance.font_family", "Monospace font family", Kind::Text, json!("")) },
                    opt("appearance.font_size", "Code size", FONT, json!(13)),
                ] },
                Section { id: "editor", title: "Editor", help: "What typing in a file does", options: vec![
                    Opt { about: "Maximum characters per display line. Set to 0 to turn wrapping off.", ..opt("editor.wrap_column", "Wrap lines at", Kind::Number { min: 0.0, max: crate::doc::MAX_COLUMNS as f64, whole: true }, json!(0)) },
                    Opt { about: "Typing the closing one goes over it", ..opt("editor.auto_close_brackets", "Close brackets as they are opened", Kind::Bool, json!(true)) },
                    Opt { about: "For the next and previous editor tab; hold the modifier and press again to go further back", ..opt("editor.tabs_by_recent", "Switch tabs in the order they were used", Kind::Bool, json!(false)) },
                    Opt { about: "At the end of the caret's line, in a saved file. Point at it for the change", ..opt("editor.inline_blame", "Show the commit that last changed the caret's line", Kind::Bool, json!(true)) },
                    Opt { about: "Once typing pauses, and when Ina loses focus. A file changed on disk is never replaced without a save by hand", ..opt("editor.auto_save", "Save files automatically", Kind::Bool, json!(false)) },
                    Opt { about: "Seconds without typing before a file is saved", ..opt("editor.auto_save_delay", "Auto save after", Kind::Number { min: 0.1, max: 60.0, whole: false }, json!(1)) },
                ] },
                Section { id: "sidebar", title: "Sidebar", help: "How the changes and a search's results are laid out", options: vec![
                    opt("sidebar.changes_as_tree", "Show changes in their folders", Kind::Bool, json!(true)),
                    opt("sidebar.search_as_tree", "Show search results in their folders", Kind::Bool, json!(true)),
                ] },
                Section { id: "terminal", title: "Terminal", help: "Scrollback changes apply to new terminals", options: vec![
                    opt("terminal.font_size", "Text size", FONT, json!(13)),
                    opt("terminal.scrollback", "Lines kept above the screen", Kind::Number { min: 0.0, max: 200_000.0, whole: true }, json!(10_000)),
                ] },
                Section { id: "keymap", title: "Keymap", help: "\"cmd+b\", several as [\"cmd+j\", \"ctrl+`\"], or null for none", options: ACTIONS.iter().map(|d| Opt {
                    id: format!("keymap.{}", d.id), group: d.group, title: d.title.into(), about: "", hidden: false, kind: Kind::Keys,
                    default: if let [one] = d.keys { json!(one) } else { json!(d.keys) },
                }).collect() },
                Section { id: "plugins", title: "Plugins", help: "true turns one on. `ina plugin enable <name>` can also install what it needs", options: plugin },
            ],
        }
    }

    pub fn themes(&self) -> Vec<String> {
        theme::names(&self.themes)
    }

    pub fn previews(&self) -> Vec<theme::Preview> {
        theme::previews(&self.themes)
    }

    pub fn option(&self, id: &str) -> Option<&Opt> {
        self.sections.iter().flat_map(|s| &s.options).find(|o| o.id == id)
    }

    /// What's wrong with one value alone.
    fn wrong(&self, o: &Opt, v: &Value) -> Option<String> {
        let text = |v: &Value| v.as_str().is_some_and(|s| !s.contains('\0'));
        match &o.kind {
            Kind::Keys => None,
            Kind::Bool => (!v.is_boolean()).then(|| "This must be true or false".into()),
            Kind::Text => (!text(v)).then(|| "This must be text in quotes".into()),
            Kind::Words => (!v.as_array().is_some_and(|a| a.iter().all(text))).then(|| "This must be a list of texts: [\"program\", \"argument\"]".into()),
            Kind::Number { min, max, whole } => match v.as_f64() {
                Some(n) if (*min..=*max).contains(&n) && (!whole || n.fract() == 0.0) => None,
                _ => Some(format!("This must be a {}number from {min} to {max}", if *whole { "whole " } else { "" })),
            },
            Kind::Theme => match v.as_str() {
                None => Some("This must be a theme's name in quotes".into()),
                Some(name) => theme::load(name, &self.themes).1,
            },
        }
    }

    /// What's wrong, by option.
    pub fn check(&self, values: &Values) -> HashMap<String, String> {
        let mut out: HashMap<String, String> = Keymap::resolve(values).1.into_iter().map(|(k, e)| (format!("keymap.{k}"), e)).collect();
        for o in self.sections.iter().flat_map(|s| &s.options) {
            if let Some(e) = values.get(&o.id).and_then(|v| self.wrong(o, v)) {
                out.insert(o.id.clone(), format!("{e}. The default is used"));
            }
        }
        out
    }

    /// An option's value as it is used.
    pub fn value(&self, values: &Values, id: &str) -> Value {
        let Some(o) = self.option(id) else { return Value::Null };
        values.get(id).filter(|v| self.wrong(o, v).is_none()).unwrap_or(&o.default).clone()
    }

    pub fn config(&self, values: &Values) -> Config {
        let v = |id: &str| self.value(values, id);
        let text = |id: &str| v(id).as_str().unwrap_or_default().to_owned();
        let number = |id: &str| v(id).as_f64().unwrap_or_default();
        let plugins = self.sections.iter().flat_map(|s| &s.options).filter_map(|o| o.id.strip_prefix("plugins.")?.strip_suffix("_command")).map(|name| {
            let words = v(&format!("plugins.{name}_command"));
            let command = words.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            (name.to_owned(), PluginConfig { on: v(&format!("plugins.{name}")) == true, command })
        }).collect();
        Config {
            theme: text("appearance.theme"),
            font_family: text("appearance.font_family"),
            font_size: number("appearance.font_size") as f32,
            wrap_column: number("editor.wrap_column") as usize,
            auto_close_brackets: v("editor.auto_close_brackets") == true,
            tabs_by_recent: v("editor.tabs_by_recent") == true,
            auto_save: v("editor.auto_save") == true,
            inline_blame: v("editor.inline_blame") == true,
            auto_save_delay: number("editor.auto_save_delay"),
            terminal_font_size: number("terminal.font_size") as f32,
            changes_tree: v("sidebar.changes_as_tree") == true,
            search_tree: v("sidebar.search_as_tree") == true,
            terminal_scrollback: number("terminal.scrollback") as usize,
            project_programs: v("plugins.project_programs") == true,
            keep_worktrees: number("plugins.keep_worktrees") as usize,
            plugins,
        }
    }

    /// Every option at its default, commented out.
    pub fn template(&self) -> String {
        let mut out = String::from("// Ina's settings. What isn't here, or isn't valid, is at its default.\n{\n");
        for (i, s) in self.sections.iter().enumerate() {
            out += &format!("{}  {}: {},\n", if i > 0 { "\n" } else { "" }, s.id, self.section_template(s.id));
        }
        out + "}\n"
    }

    pub fn section_template(&self, section: &str) -> String {
        let Some(s) = self.sections.iter().find(|s| s.id == section) else { return "{}".into() };
        let mut out = format!("{{\n    // {}\n", s.help);
        let mut group = "";
        for o in &s.options {
            if o.group != group {
                group = o.group;
                out += &format!("\n    // {group}\n");
            }
            out += &format!("    // {}: {}, // {}\n", json5::name(o.key()), o.default, o.title);
        }
        out + "  }"
    }
}

#[cfg(test)]
mod tests {
    use super::super::{FILE, File};
    use super::*;

    fn schema(dir: &Path) -> Schema {
        Schema::new(&crate::plugins::built_in(), &dir.join("themes"))
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ina-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_defaults_are_sound() {
        let s = schema(Path::new("/nonexistent"));
        let all: Values = s.sections.iter().flat_map(|s| &s.options).map(|o| (o.id.clone(), o.default.clone())).collect();
        assert!(s.check(&all).is_empty(), "{:?}", s.check(&all));
        assert_eq!(s.config(&all), s.config(&Values::new()));
        // No name needs quotes.
        assert!(s.sections.iter().flat_map(|s| &s.options).all(|o| json5::name(o.key()) == o.key()));
        // The template says nothing, and with its comments taken off says every default.
        assert!(json5::value(&s.template()).unwrap().as_object().unwrap().values().all(|v| *v == json!({})));
        let told: String = s.template().lines().map(|l| match l.trim().strip_prefix("// ") {
            Some(c) if c.contains("\": ") || c.split(':').next().is_some_and(|k| s.sections.iter().flat_map(|s| &s.options).any(|o| o.key() == k)) => c.to_owned() + "\n",
            _ => l.to_owned() + "\n",
        }).collect();
        let v = json5::value(&told).unwrap();
        for o in s.sections.iter().flat_map(|s| &s.options) {
            let (sec, key) = o.id.split_once('.').unwrap();
            assert_eq!(v[sec][key], o.default, "{}", o.id);
        }
    }

    #[test]
    fn each_bad_value_falls_back_alone() {
        let d = folder("values");
        let mut f = File::new(schema(&d), &d);
        f.save("{ appearance: { font_size: 99, theme: 'Nope', font_family: 'Menlo' }, terminal: { scrollback: 1.5, shell: '/bin/sh', font_size: 14.5 },
            plugins: { go: 'yes', typescript: true, typescript_command: ['a', 1], keep_worktrees: 0, project_programs: false }, keymap: 4, extra: {} }").unwrap();
        let c = f.schema.config(&f.values);
        assert_eq!((c.font_size, &*c.theme, &*c.font_family), (13.0, "Ina Ink", "Menlo"));
        assert_eq!((c.terminal_scrollback, c.terminal_font_size), (10_000, 14.5));
        assert!(f.schema.option("terminal.shell").is_none());
        assert_eq!((c.plugins["go"].on, c.plugins["typescript"].on, c.keep_worktrees, c.project_programs), (false, true, 2, false));
        assert!(c.plugins["typescript"].command.is_empty());
        let mut wrong: Vec<_> = f.issues.keys().map(String::as_str).collect();
        wrong.sort();
        assert_eq!(wrong, ["appearance.font_size", "appearance.theme", "extra", "keymap", "plugins.go", "plugins.keep_worktrees", "plugins.typescript_command", "terminal.scrollback", "terminal.shell"]);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_file_is_read_changed_and_reset() {
        let d = folder("file");
        let mut f = File::new(schema(&d), &d);
        assert!(f.broken.is_none() && f.values.is_empty() && !d.join(FILE).exists());
        f.set("appearance.font_size", &json!(15)).unwrap();
        assert!(f.text().contains("\n    font_size: 15,\n") && f.text().contains("// theme: \"Ina Ink\""), "{}", f.text());
        std::fs::remove_file(d.join(FILE)).unwrap();
        // A link is written through.
        std::fs::write(d.join("real"), "{\n  // mine\n  keymap: { toggle_diff: 'cmd+e' }\n}").unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join(FILE)).unwrap();
        f.reload();
        f.set("keymap.close_tab", &json!("cmd+y")).unwrap();
        f.set("terminal.scrollback", &json!(5)).unwrap();
        assert!(d.join(FILE).is_symlink());
        let text = std::fs::read_to_string(d.join("real")).unwrap();
        assert!(text.contains("// mine") && text.contains("'cmd+e'") && text.contains("close_tab: \"cmd+y\"") && text.contains("scrollback: 5"), "{text}");
        f.reset("keymap.toggle_diff").unwrap();
        assert_eq!(f.values.keys().collect::<Vec<_>>(), ["keymap.close_tab", "terminal.scrollback"]);
        // One section, then all of it.
        f.reset_section("keymap").unwrap();
        assert_eq!(f.values.keys().collect::<Vec<_>>(), ["terminal.scrollback"]);
        assert!(std::fs::read_to_string(f.backup()).unwrap().contains("cmd+y") && f.text().contains("// mine"));
        // A broken file is left alone, says where, and leaves the defaults.
        f.save("{ keymap: { close_tab: 'cmd+y' },\n oops }").unwrap();
        assert!(f.broken.as_ref().unwrap().contains("line 2") && f.values.is_empty());
        assert!(f.set("keymap.close_tab", &json!(1)).is_err() && f.reset("keymap").is_err() && f.reset_section("keymap").is_err());
        assert!(f.text().contains("oops"));
        f.reset_all().unwrap();
        assert!(f.broken.is_none() && f.issues.is_empty() && f.values.is_empty());
        assert!(std::fs::read_to_string(f.backup()).unwrap().contains("oops"));
        std::fs::remove_dir_all(d).unwrap();
    }
}
