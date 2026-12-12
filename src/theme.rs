//! Themes: VS Code colour theme JSON, onto Rune's kit, the highlighter and the terminal.

use std::path::{Path, PathBuf};

use ghostty::{Rgb, TerminalTheme};
use rune::Color;
use rune::color::hex;
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, PaletteSeed};
use serde_json::{Map, Value};

use crate::git::Status;
use crate::settings::json5;

/// Ina's own, the first of them the default, then others' with their colours as their authors made them (all MIT).
const BUILT_IN: [(&str, &str); 17] = [
    ("Ina Ink", include_str!("../assets/themes/ina-ink.json")),
    ("Ina Dark", include_str!("../assets/themes/ina-dark.json")),
    ("Ina Dusk", include_str!("../assets/themes/ina-dusk.json")),
    ("Ina Midnight", include_str!("../assets/themes/ina-midnight.json")),
    ("Ina Paper", include_str!("../assets/themes/ina-paper.json")),
    ("Ina Light", include_str!("../assets/themes/ina-light.json")),
    ("Catppuccin Latte", include_str!("../assets/themes/catppuccin-latte.json")),
    ("Catppuccin Mocha", include_str!("../assets/themes/catppuccin-mocha.json")),
    ("Dracula", include_str!("../assets/themes/dracula.json")),
    ("Everforest Dark", include_str!("../assets/themes/everforest-dark.json")),
    ("Gruvbox Dark", include_str!("../assets/themes/gruvbox-dark.json")),
    ("Nord", include_str!("../assets/themes/nord.json")),
    ("One Dark", include_str!("../assets/themes/one-dark.json")),
    ("Rosé Pine", include_str!("../assets/themes/rose-pine.json")),
    ("Solarized Dark", include_str!("../assets/themes/solarized-dark.json")),
    ("Solarized Light", include_str!("../assets/themes/solarized-light.json")),
    ("Tokyo Night", include_str!("../assets/themes/tokyo-night.json")),
];

pub struct Theme {
    pub name: String,
    pub kit: Kit,
    pub syntax: SyntaxTheme,
    pub bg: Color,
    pub fg: Color,
    pub gutter: Color,
    pub selection: Color,
    pub sidebar: Color,
    pub sidebar_fg: Color,
    pub sidebar_selected: Color,
    pub hover: Color,
    pub tab: Color,
    pub tab_active: Color,
    pub tab_fg: Color,
    pub status: Color,
    pub status_fg: Color,
    pub border: Color,
    pub accent: Color,
    pub added: Color,
    pub modified: Color,
    pub deleted: Color,
    pub untracked: Color,
    pub conflict: Color,
    pub ignored: Color,
    pub error: Color,
    pub warning: Color,
    pub term: TerminalTheme,
}

impl Theme {
    pub fn status_color(&self, s: Status) -> Color {
        match s {
            Status::Added => self.added,
            Status::Modified | Status::Renamed => self.modified,
            Status::Deleted => self.deleted,
            Status::Untracked => self.untracked,
            Status::Conflict => self.conflict,
        }
    }
}

/// The themes there are: the built-in ones, then the user's.
pub fn names(dir: &Path) -> Vec<String> {
    let mut user: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json" || x == "jsonc"))
        .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .collect();
    user.sort();
    BUILT_IN.iter().map(|b| b.0.to_owned()).chain(user).collect()
}

/// What a theme looks like, for choosing it: its own colours, a few of them.
#[derive(Clone)]
pub struct Preview {
    pub name: String,
    pub light: bool,
    pub bg: Color,
    pub fg: Color,
    pub sidebar: Color,
    pub border: Color,
    pub accent: Color,
    /// Keyword, string, function.
    pub code: [Color; 3],
}

impl Preview {
    fn of(t: &Theme) -> Preview {
        let code = [Syntax::Keyword, Syntax::String, Syntax::Function].map(|k| t.syntax.color(k));
        Preview { name: t.name.clone(), light: !t.kit.dark, bg: t.bg, fg: t.fg, sidebar: t.sidebar, border: t.border, accent: t.accent, code }
    }
}

/// Every theme's preview, in the order of `names`. A theme is parsed once, and again only
/// when its file changes; one that can't be loaded is left out.
pub fn previews(dir: &Path) -> Vec<Preview> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::SystemTime;
    static SEEN: Mutex<Option<HashMap<String, (Option<SystemTime>, Option<Preview>)>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_default();
    names(dir).into_iter().filter_map(|name| {
        let built_in = BUILT_IN.iter().any(|b| b.0 == name);
        let changed = if built_in {
            None
        } else {
            ["json", "jsonc"].iter().find_map(|x| std::fs::metadata(dir.join(format!("{name}.{x}"))).ok()?.modified().ok())
        };
        if let Some((at, p)) = seen.get(&name)
            && *at == changed
        {
            return p.clone();
        }
        let p = source(&name, dir).and_then(|(v, path)| parse(&name, v, path.as_deref())).ok().map(|t| Preview::of(&t));
        seen.insert(name, (changed, p.clone()));
        p
    }).collect()
}

/// The theme `name`, or the default and why it couldn't be loaded.
pub fn load(name: &str, dir: &Path) -> (Theme, Option<String>) {
    match source(name, dir).and_then(|(v, path)| parse(name, v, path.as_deref())) {
        Ok(t) => (t, None),
        Err(e) => {
            let v = serde_json::from_str(BUILT_IN[0].1).unwrap_or(Value::Null);
            let t = parse(BUILT_IN[0].0, v, None).expect("the built-in theme parses");
            (t, Some(format!("theme \"{name}\": {e}")))
        }
    }
}

fn read(path: &Path) -> Result<Value, String> {
    let src = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    json5::value(&src)
}

fn source(name: &str, dir: &Path) -> Result<(Value, Option<PathBuf>), String> {
    if let Some(b) = BUILT_IN.iter().find(|b| b.0 == name) {
        return serde_json::from_str(b.1).map(|v| (v, None)).map_err(|e| e.to_string());
    }
    for ext in ["json", "jsonc"] {
        let path = dir.join(format!("{name}.{ext}"));
        if path.is_file() {
            return read(&path).map(|v| (v, Some(path)));
        }
    }
    Err("not found among the built-in ones or in the themes folder".into())
}

/// A theme's colours and token rules over those of the theme it includes.
fn flatten(v: &Value, path: Option<&Path>, depth: u32) -> (Map<String, Value>, Vec<Value>) {
    let (mut colors, mut tokens) = (Map::new(), Vec::new());
    if let (Some(inc), Some(dir)) = (v["include"].as_str(), path.and_then(Path::parent))
        && depth < 8
    {
        let inc = dir.join(inc);
        if let Ok(base) = read(&inc) {
            (colors, tokens) = flatten(&base, Some(&inc), depth + 1);
        }
    }
    if let Some(c) = v["colors"].as_object() {
        colors.extend(c.clone());
    }
    if let Some(t) = v["tokenColors"].as_array() {
        tokens.extend(t.iter().cloned());
    }
    (colors, tokens)
}

fn color(s: &str) -> Option<Color> {
    // Rune's `hex` has no #rgba.
    let h = s.strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    if h.len() == 4 {
        return hex(&format!("#{}", h.chars().flat_map(|c| [c, c]).collect::<String>()));
    }
    hex(s)
}

/// How well a rule's selector matches `scope`: the length of the prefix it names.
fn specificity(selector: &str, scope: &str) -> Option<usize> {
    // Descendant selectors need a scope stack; the highlighter gives one scope.
    let sel = selector.trim();
    if sel.contains(' ') {
        return None;
    }
    (scope == sel || scope.strip_prefix(sel).is_some_and(|r| r.starts_with('.'))).then_some(sel.len())
}

fn token(tokens: &[Value], scopes: &[&str]) -> Option<Color> {
    scopes.iter().find_map(|scope| {
        let mut best: Option<(usize, Color)> = None;
        for t in tokens {
            let Some(c) = t["settings"]["foreground"].as_str().and_then(color) else { continue };
            let selectors: Vec<&str> = match &t["scope"] {
                Value::String(s) => s.split(',').collect(),
                Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                _ => continue,
            };
            for n in selectors.iter().filter_map(|s| specificity(s, scope)) {
                if best.is_none_or(|b| n >= b.0) {
                    best = Some((n, c));
                }
            }
        }
        best.map(|b| b.1)
    })
}

fn parse(name: &str, v: Value, path: Option<&Path>) -> Result<Theme, String> {
    let (colors, tokens) = flatten(&v, path, 0);
    if colors.is_empty() && tokens.is_empty() {
        return Err("it has no \"colors\" or \"tokenColors\"".into());
    }
    let get = |keys: &[&str]| keys.iter().find_map(|k| colors.get(*k)?.as_str().and_then(color));
    let light = match v["type"].as_str() {
        Some(t) => t.contains("light"),
        None => get(&["editor.background"]).is_some_and(|c| c.luminance() > 0.4),
    };
    let or = |keys: &[&str], d: Color| get(keys).unwrap_or(d);
    let h = |s: &str| hex(s).unwrap_or(Color::WHITE);
    let (bg0, fg0) = if light { ("#ffffff", "#24292f") } else { ("#1e1e1e", "#d4d4d4") };
    let bg = Color { a: 1.0, ..or(&["editor.background"], h(bg0)) };
    let plain = tokens.iter().find(|t| t["scope"].is_null()).and_then(|t| t["settings"]["foreground"].as_str()).and_then(color);
    let fg = Color { a: 1.0, ..or(&["editor.foreground", "foreground"], plain.unwrap_or(h(fg0))) };
    let accent = or(&["button.background", "focusBorder", "activityBarBadge.background"], h(if light { "#0969da" } else { "#4c8dff" }));
    // An opaque colour for what sits on the window itself.
    let solid = |c: Color, over: Color| Color { a: 1.0, ..over.mix(Color { a: 1.0, ..c }, c.a) };

    let mut kit = Kit::from_palette(PaletteSeed { bg, fg, accent: solid(accent, bg) });
    // UI labels use the kit's 13px UI family. Keep secondary text one step below.
    kit.ty.small = kit.ty.text_xsmall.lh(16.0);
    kit.ty.small_medium = kit.ty.text_xsmall_medium.lh(16.0);
    let sidebar = solid(or(&["sideBar.background"], kit.c.layer_01), bg);
    let border = or(&["sideBar.border", "panel.border", "editorGroup.border"], kit.c.border_muted);
    kit.c.border_focus = solid(or(&["focusBorder"], accent), bg);

    let mut syntax = SyntaxTheme::from_kit(&kit);
    for (kind, scopes) in SCOPES {
        if let Some(c) = token(&tokens, scopes) {
            syntax = syntax.with(*kind, c);
        } else if matches!(kind, Syntax::Variable | Syntax::Parameter | Syntax::Property | Syntax::Punctuation | Syntax::Operator) && !tokens.is_empty() {
            syntax = syntax.with(*kind, fg);
        }
    }

    let added = or(&["gitDecoration.addedResourceForeground", "editorGutter.addedBackground"], h(if light { "#1a7f37" } else { "#73c991" }));
    let modified = or(&["gitDecoration.modifiedResourceForeground", "editorGutter.modifiedBackground"], h(if light { "#9a6700" } else { "#e2c08d" }));
    let deleted = or(&["gitDecoration.deletedResourceForeground", "editorGutter.deletedBackground"], h(if light { "#cf222e" } else { "#f2777a" }));
    let rgb = |c: Color| Rgb::from_rune(solid(c, bg));
    let mut term = if light { TerminalTheme::opencode_light() } else { TerminalTheme::opencode_dark() };
    term.bg = rgb(or(&["terminal.background", "panel.background"], bg));
    term.fg = rgb(or(&["terminal.foreground"], fg));
    term.cursor = rgb(or(&["terminalCursor.foreground", "editorCursor.foreground"], fg));
    const NAMES: [&str; 8] = ["Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White"];
    for (i, n) in NAMES.iter().enumerate() {
        for (slot, key) in [(i, format!("terminal.ansi{n}")), (i + 8, format!("terminal.ansiBright{n}"))] {
            if let Some(c) = get(&[&key]) {
                term.ansi_base[slot] = rgb(c);
            }
        }
    }
    let faint = kit.c.text_faint;
    Ok(Theme {
        name: name.to_owned(),
        gutter: or(&["editorLineNumber.foreground"], faint),
        selection: or(&["editor.selectionBackground"], accent.alpha(0.3)),
        sidebar_fg: or(&["sideBar.foreground"], fg),
        sidebar_selected: or(&["list.activeSelectionBackground", "list.inactiveSelectionBackground"], fg.alpha(0.09)),
        hover: or(&["list.hoverBackground"], fg.alpha(0.05)),
        tab: solid(or(&["tab.inactiveBackground", "editorGroupHeader.tabsBackground"], sidebar), bg),
        tab_active: solid(or(&["tab.activeBackground"], bg), bg),
        tab_fg: or(&["tab.inactiveForeground"], kit.c.text_muted),
        status: solid(or(&["statusBar.background"], sidebar), bg),
        status_fg: or(&["statusBar.foreground"], kit.c.text_muted),
        untracked: or(&["gitDecoration.untrackedResourceForeground"], added),
        conflict: or(&["gitDecoration.conflictingResourceForeground"], deleted),
        ignored: or(&["gitDecoration.ignoredResourceForeground"], faint),
        error: or(&["editorError.foreground", "errorForeground"], h("#f14c4c")),
        warning: or(&["editorWarning.foreground"], h("#cca700")),
        kit, syntax, bg, fg, sidebar, border, accent, added, modified, deleted, term,
    })
}

const SCOPES: &[(Syntax, &[&str])] = &[
    (Syntax::Keyword, &["keyword.control", "keyword", "storage.type", "storage"]),
    (Syntax::String, &["string.quoted", "string"]),
    (Syntax::Number, &["constant.numeric", "constant.language", "constant"]),
    (Syntax::Comment, &["comment.line", "comment"]),
    (Syntax::Type, &["entity.name.type.class", "entity.name.type", "support.type", "support.class"]),
    (Syntax::Function, &["entity.name.function", "support.function"]),
    (Syntax::Property, &["variable.other.property", "meta.object-literal.key", "support.type.property-name"]),
    (Syntax::Punctuation, &["punctuation.separator", "punctuation"]),
    (Syntax::Operator, &["keyword.operator"]),
    (Syntax::Parameter, &["variable.parameter"]),
    (Syntax::Variable, &["variable.other.readwrite", "variable.other", "variable"]),
    (Syntax::Attribute, &["entity.other.attribute-name"]),
    (Syntax::Regex, &["string.regexp", "string"]),
    (Syntax::Heading, &["markup.heading", "entity.name.section"]),
    (Syntax::Link, &["markup.underline.link", "string.other.link"]),
    (Syntax::Inserted, &["markup.inserted"]),
    (Syntax::Deleted, &["markup.deleted"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_themes_load() {
        for (name, _) in BUILT_IN {
            assert_eq!(load(name, Path::new("/nonexistent")).1, None, "{name}");
        }
    }

    #[test]
    fn a_vs_code_theme_with_an_include_loads() {
        let dir = std::env::temp_dir().join(format!("ina-theme-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("base.json"), r##"{"colors": {"editor.background": "#101010", "editor.foreground": "#eee"}}"##).unwrap();
        std::fs::write(dir.join("Mine.json"), r##"{ // comment
            "include": "./base.json", "type": "dark",
            "tokenColors": [{"scope": "keyword, storage", "settings": {"foreground": "#ff0000"}},
                            {"scope": ["keyword.control"], "settings": {"foreground": "#00ff00"}},], }"##).unwrap();
        let (t, err) = load("Mine", &dir);
        assert_eq!(err, None);
        assert_eq!(t.bg, hex("#101010").unwrap());
        assert_eq!(t.syntax.color(Syntax::Keyword), hex("#00ff00").unwrap(), "the more specific rule wins");
        assert!(names(&dir).contains(&"Mine".to_owned()));
        assert!(load("Missing", &dir).1.unwrap().contains("not found"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
