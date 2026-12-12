//! The `keymap` section: every shortcut Ina has, and which keys run it.

use std::collections::HashMap;

use rune::{Chord, ChordKey, ChordMod, Key, KeyEvent, KeyPlatform, Tx};
use serde_json::Value;

use super::Values;

/// When a shortcut works. One for a narrower place wins over one for anywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Anywhere,
    Terminal,
    Hover,
    SettingsEditor,
    /// The keyboard is in an open file.
    Editor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Settings, OpenProject, ChooseTheme, CheckForUpdates, InstallShellCommand, RemoveShellCommand,
    NextWorktree, PreviousWorktree, Worktree(u8),
    ToggleSidebar, ShowFiles, ShowChanges,
    NewFile, NewFolder, ToggleDiff, CloseTab, NextTab, PreviousTab, NextEditorTab, PreviousEditorTab, DismissHover,
    ToggleTerminal, NewTerminal, SplitTerminal,
    Copy, Paste, SelectAll, Clear, KillLine, LineStart, LineEnd, PageUp, PageDown, Top, Bottom, Newline,
    SaveSettings,
    Save, Undo, Redo, EditCopy, EditCut, EditPaste, EditSelectAll,
    ToggleComment, MoveLineUp, MoveLineDown, CopyLineUp, CopyLineDown, AddCaretAbove, AddCaretBelow, SelectNext, SelectAllFound,
    QuickOpen, Commands, GoToLine, GoToSymbol, Find, FindReplace, FindNext, FindPrevious, SearchProject,
    Definition, References, Back, Forward, SplitDiff, CopyPath, ZoomIn, ZoomOut, ZoomReset, Review, ReviewBranch, Preview, ToggleBlame,
}

impl Action {
    /// Whether only a language server can do it: until a plugin brings one, there is no such thing.
    pub fn served_only(self) -> bool {
        matches!(self, Action::Definition | Action::GoToSymbol)
    }
}

/// The same, of a setting.
pub fn served_only(id: &str) -> bool {
    ACTIONS.iter().any(|d| d.action.served_only() && id.strip_prefix("keymap.") == Some(d.id))
}

pub struct Def {
    pub action: Action,
    pub id: &'static str,
    pub group: &'static str,
    pub title: &'static str,
    pub when: When,
    pub keys: &'static [&'static str],
}

const fn def(action: Action, id: &'static str, group: &'static str, title: &'static str, when: When, keys: &'static [&'static str]) -> Def {
    Def { action, id, group, title, when, keys }
}

use Action as A;
use When::{Anywhere, Editor, Hover, SettingsEditor, Terminal};

pub static ACTIONS: &[Def] = &[
    def(A::Settings, "settings", "Ina", "Open settings", Anywhere, &["cmd+comma"]),
    def(A::ChooseTheme, "choose_theme", "Ina", "Choose a theme", Anywhere, &["cmd+alt+t"]),
    def(A::InstallShellCommand, "install_shell_command", "Ina", "Install the ina command in PATH", Anywhere, &[]),
    def(A::RemoveShellCommand, "remove_shell_command", "Ina", "Remove the ina command from PATH", Anywhere, &[]),
    def(A::CheckForUpdates, "check_for_updates", "Ina", "Check for Updates", Anywhere, &[]),
    def(A::OpenProject, "open_project", "Projects and worktrees", "Open a project", Anywhere, &["cmd+o"]),
    def(A::NextWorktree, "next_worktree", "Projects and worktrees", "Next worktree", Anywhere, &[]),
    def(A::PreviousWorktree, "previous_worktree", "Projects and worktrees", "Previous worktree", Anywhere, &[]),
    def(A::Worktree(1), "worktree_1", "Projects and worktrees", "Worktree 1", Anywhere, &["cmd+1"]),
    def(A::Worktree(2), "worktree_2", "Projects and worktrees", "Worktree 2", Anywhere, &["cmd+2"]),
    def(A::Worktree(3), "worktree_3", "Projects and worktrees", "Worktree 3", Anywhere, &["cmd+3"]),
    def(A::Worktree(4), "worktree_4", "Projects and worktrees", "Worktree 4", Anywhere, &["cmd+4"]),
    def(A::Worktree(5), "worktree_5", "Projects and worktrees", "Worktree 5", Anywhere, &["cmd+5"]),
    def(A::Worktree(6), "worktree_6", "Projects and worktrees", "Worktree 6", Anywhere, &["cmd+6"]),
    def(A::Worktree(7), "worktree_7", "Projects and worktrees", "Worktree 7", Anywhere, &["cmd+7"]),
    def(A::Worktree(8), "worktree_8", "Projects and worktrees", "Worktree 8", Anywhere, &["cmd+8"]),
    def(A::Worktree(9), "worktree_9", "Projects and worktrees", "Worktree 9", Anywhere, &["cmd+9"]),
    def(A::ToggleSidebar, "toggle_sidebar", "Sidebar", "Show or hide the sidebar", Anywhere, &["cmd+b"]),
    def(A::ShowFiles, "show_files", "Sidebar", "Show files", Anywhere, &["cmd+shift+e"]),
    def(A::ShowChanges, "show_changes", "Sidebar", "Show changes", Anywhere, &["ctrl+shift+g"]),
    def(A::QuickOpen, "quick_open", "Getting around", "Go to a file", Anywhere, &["cmd+p"]),
    def(A::Commands, "commands", "Getting around", "Run a command", Anywhere, &["cmd+shift+p"]),
    def(A::GoToLine, "go_to_line", "Getting around", "Go to a line", Anywhere, &["ctrl+g"]),
    def(A::GoToSymbol, "go_to_symbol", "Getting around", "Go to a symbol in the file", Anywhere, &["cmd+shift+o"]),
    def(A::Definition, "go_to_definition", "Getting around", "Go to the definition of what the pointer is on", Anywhere, &["f12"]),
    def(A::References, "find_references", "Getting around", "Find references to what the pointer is on", Anywhere, &["shift+f12"]),
    def(A::Back, "back", "Getting around", "Back", Anywhere, &["ctrl+-"]),
    def(A::Forward, "forward", "Getting around", "Forward", Anywhere, &["ctrl+shift+-"]),
    def(A::Find, "find", "Finding", "Find in the file", Anywhere, &["cmd+f"]),
    def(A::FindReplace, "find_replace", "Finding", "Find and replace in the file", Anywhere, &["cmd+alt+f"]),
    def(A::FindNext, "find_next", "Finding", "Next match", Anywhere, &["cmd+g"]),
    def(A::FindPrevious, "find_previous", "Finding", "Previous match", Anywhere, &["cmd+shift+g"]),
    def(A::SearchProject, "search_project", "Finding", "Search the project", Anywhere, &["cmd+shift+f"]),
    def(A::NewFile, "new_file", "Files and tabs", "New file", Anywhere, &["cmd+n"]),
    def(A::NewFolder, "new_folder", "Files and tabs", "New folder", Anywhere, &[]),
    def(A::ToggleDiff, "toggle_diff", "Files and tabs", "Show the file or its diff", Anywhere, &[]),
    def(A::Review, "review", "Files and tabs", "Review uncommitted changes", Anywhere, &["cmd+shift+r"]),
    def(A::ReviewBranch, "review_branch", "Files and tabs", "Review the branch", Anywhere, &["cmd+alt+r"]),
    def(A::ToggleBlame, "toggle_blame", "Files and tabs", "Show who wrote each line", Anywhere, &["cmd+shift+b"]),
    def(A::Preview, "preview", "Files and tabs", "Show Markdown as it reads", Anywhere, &["cmd+shift+v"]),
    def(A::SplitDiff, "split_diff", "Files and tabs", "Show diffs side by side or in one column", Anywhere, &["cmd+shift+d"]),
    def(A::CopyPath, "copy_path", "Files and tabs", "Copy the file's path", Anywhere, &["cmd+alt+c"]),
    def(A::ZoomIn, "zoom_in", "Files and tabs", "Larger text", Anywhere, &["cmd+=", "cmd+shift+="]),
    def(A::ZoomOut, "zoom_out", "Files and tabs", "Smaller text", Anywhere, &["cmd+-"]),
    def(A::ZoomReset, "zoom_reset", "Files and tabs", "Text at its own size", Anywhere, &["cmd+0"]),
    def(A::Save, "save", "Files and tabs", "Save the file", Anywhere, &["cmd+s"]),
    def(A::CloseTab, "close_tab", "Files and tabs", "Close the tab", Anywhere, &["cmd+w"]),
    def(A::NextTab, "next_tab", "Files and tabs", "Next tab", Anywhere, &["cmd+shift+]"]),
    def(A::PreviousTab, "previous_tab", "Files and tabs", "Previous tab", Anywhere, &["cmd+shift+["]),
    def(A::NextEditorTab, "next_file", "Files and tabs", "Next editor tab", Anywhere, &["ctrl+tab"]),
    def(A::PreviousEditorTab, "previous_file", "Files and tabs", "Previous editor tab", Anywhere, &["ctrl+shift+tab"]),
    def(A::DismissHover, "dismiss_hover", "Files and tabs", "Dismiss the hover card", Hover, &["escape"]),
    def(A::ToggleTerminal, "toggle_terminal", "Terminal", "Show or hide the terminal", Anywhere, &["cmd+j", "ctrl+`"]),
    def(A::NewTerminal, "new_terminal", "Terminal", "New terminal", Anywhere, &["cmd+t"]),
    def(A::SplitTerminal, "split_terminal", "Terminal", "Split the terminal", Anywhere, &["cmd+\\"]),
    def(A::Copy, "terminal_copy", "In the terminal", "Copy the selection", Terminal, &["cmd+c"]),
    def(A::Paste, "terminal_paste", "In the terminal", "Paste", Terminal, &["cmd+v"]),
    def(A::SelectAll, "terminal_select_all", "In the terminal", "Select everything", Terminal, &["cmd+a"]),
    def(A::Clear, "terminal_clear", "In the terminal", "Clear", Terminal, &["cmd+k"]),
    def(A::Newline, "terminal_newline", "In the terminal", "New line without sending", Terminal, &["shift+enter"]),
    def(A::KillLine, "terminal_kill_line", "In the terminal", "Delete the line", Terminal, &["cmd+backspace"]),
    def(A::LineStart, "terminal_line_start", "In the terminal", "Go to the line's start", Terminal, &["cmd+left"]),
    def(A::LineEnd, "terminal_line_end", "In the terminal", "Go to the line's end", Terminal, &["cmd+right"]),
    def(A::PageUp, "terminal_page_up", "In the terminal", "Scroll up a page", Terminal, &["shift+pageup"]),
    def(A::PageDown, "terminal_page_down", "In the terminal", "Scroll down a page", Terminal, &["shift+pagedown"]),
    def(A::Top, "terminal_top", "In the terminal", "Scroll to the top", Terminal, &["shift+home"]),
    def(A::Bottom, "terminal_bottom", "In the terminal", "Scroll to the bottom", Terminal, &["shift+end"]),
    def(A::Undo, "undo", "Editing", "Undo", Editor, &["cmd+z"]),
    def(A::Redo, "redo", "Editing", "Redo", Editor, &["cmd+shift+z"]),
    def(A::EditCopy, "copy", "Editing", "Copy, or with nothing selected the line", Editor, &["cmd+c"]),
    def(A::EditCut, "cut", "Editing", "Cut, or with nothing selected the line", Editor, &["cmd+x"]),
    def(A::EditPaste, "paste", "Editing", "Paste", Editor, &["cmd+v"]),
    def(A::EditSelectAll, "select_all", "Editing", "Select everything", Editor, &["cmd+a"]),
    def(A::ToggleComment, "toggle_comment", "Editing", "Comment out the lines, or back", Editor, &["cmd+/"]),
    def(A::MoveLineUp, "move_line_up", "Editing", "Move the lines up", Editor, &["alt+up"]),
    def(A::MoveLineDown, "move_line_down", "Editing", "Move the lines down", Editor, &["alt+down"]),
    def(A::CopyLineUp, "copy_line_up", "Editing", "Copy the lines above", Editor, &["alt+shift+up"]),
    def(A::CopyLineDown, "copy_line_down", "Editing", "Copy the lines below", Editor, &["alt+shift+down"]),
    def(A::AddCaretAbove, "add_caret_above", "Editing", "Add a caret on the line above", Editor, &["cmd+alt+up"]),
    def(A::AddCaretBelow, "add_caret_below", "Editing", "Add a caret on the line below", Editor, &["cmd+alt+down"]),
    def(A::SelectNext, "select_next", "Editing", "Select the next one like the selection too", Editor, &["cmd+d"]),
    def(A::SelectAllFound, "select_all_found", "Editing", "Select every one like the selection", Editor, &["cmd+shift+l"]),
    def(A::SaveSettings, "save_settings", "Settings", "Save, in the settings editor", SettingsEditor, &["cmd+s"]),
];

/// The keys that work, after everything wrong has fallen back.
pub struct Keymap {
    bound: Vec<(&'static Def, Chord)>,
}

impl Keymap {
    /// The keymap `values` make, and what was wrong in them.
    pub fn resolve(values: &Values) -> (Keymap, HashMap<String, String>) {
        let mut issues = HashMap::new();
        let mut bound: Vec<(&'static Def, Chord)> = Vec::new();
        let mut settled: Vec<&str> = Vec::new();
        let taken = |bound: &[(&'static Def, Chord)], d: &Def, c: &Chord| {
            bound.iter().find(|(o, b)| o.when == d.when && o.id != d.id && b.same_keys(c, KeyPlatform::current())).map(|(o, _)| o.title)
        };
        // What the user chose comes before any default.
        for d in ACTIONS {
            let Some(v) = values.get(&format!("keymap.{}", d.id)) else { continue };
            let chords = match chords(v, d.when) {
                Ok(c) => c,
                Err(e) => {
                    issues.insert(d.id.to_owned(), format!("{e}. The default is used"));
                    continue;
                }
            };
            if let Some((c, o)) = chords.iter().find_map(|c| Some((c, taken(&bound, d, c)?))) {
                issues.insert(d.id.to_owned(), format!("{} is already set for “{o}”. The default is used", c.label()));
                continue;
            }
            settled.push(d.id);
            bound.extend(chords.into_iter().map(|c| (d, c)));
        }
        for d in ACTIONS.iter().filter(|d| !settled.contains(&d.id)) {
            for c in d.keys.iter().filter_map(|k| Chord::parse(k).ok()) {
                match taken(&bound, d, &c) {
                    Some(o) => {
                        let said = format!("its default, {}, is now “{o}”", c.label());
                        issues.entry(d.id.to_owned()).and_modify(|e| *e = format!("{e}, but {said}")).or_insert(format!("No longer on that key: {said}"));
                    }
                    None => bound.push((d, c)),
                }
            }
        }
        (Keymap { bound }, issues)
    }

    /// What `ev` runs, for the first of `places` that has it.
    pub fn find(&self, ev: &KeyEvent, tx: &Tx, places: &[When]) -> Option<Action> {
        // Rune lets "ctrl+-" match with Shift too, as that may be what types "-": one that says
        // Shift comes before one that doesn't.
        places.iter().find_map(|w| {
            self.bound.iter().filter(|(d, c)| d.when == *w && c.matches_tx(ev, tx)).min_by_key(|(_, c)| c.has(ChordMod::Shift) != ev.mods.shift).map(|(d, _)| d.action)
        })
    }

    pub fn chords(&self, id: &str) -> Vec<Chord> {
        self.bound.iter().filter(|(d, _)| d.id == id).map(|b| b.1).collect()
    }

    /// The first key of an action, as a label: "⌘B".
    pub fn label(&self, a: Action) -> Option<String> {
        self.bound.iter().find(|(d, _)| d.action == a).map(|b| b.1.label())
    }

    pub fn first(&self, a: Action) -> Option<Chord> {
        self.bound.iter().find(|(d, _)| d.action == a).map(|b| b.1)
    }

    /// `what`, with the action's key after it.
    pub fn hint(&self, what: &str, a: Action) -> String {
        self.label(a).map_or_else(|| what.to_owned(), |k| format!("{what} ({k})"))
    }
}

fn chords(v: &Value, when: When) -> Result<Vec<Chord>, String> {
    let one = |v: &Value| match v {
        Value::String(s) => chord(s, when),
        v => Err(format!("{v} isn't a key: write it like \"cmd+b\"")),
    };
    match v {
        Value::Null => Ok(Vec::new()),
        Value::String(s) if s.trim().is_empty() => Ok(Vec::new()),
        Value::Array(a) => a.iter().map(one).collect(),
        v => Ok(vec![one(v)?]),
    }
}

fn chord(s: &str, when: When) -> Result<Chord, String> {
    let c = Chord::parse(s).map_err(|_| format!("“{s}” isn't a key"))?;
    allowed(&c, when).map(|()| c)
}

/// Whether a chord leaves the keyboard usable for typing.
fn allowed(c: &Chord, when: When) -> Result<(), String> {
    let strong = [ChordMod::Primary, ChordMod::Super, ChordMod::Ctrl, ChordMod::Alt].iter().any(|m| c.has(*m));
    match c.key() {
        _ if strong => Ok(()),
        ChordKey::Function(_) => Ok(()),
        ChordKey::Char(_) => Err(format!("“{}” would get in the way of typing: add cmd, ctrl or alt", c.label())),
        // The card is only up while the pointer rests on code.
        _ if when == Hover => Ok(()),
        _ if c.has(ChordMod::Shift) && when == Terminal => Ok(()),
        _ => Err(format!("“{}” needs cmd, ctrl or alt{}", c.label(), if when == Terminal { ", or shift" } else { "" })),
    }
}

/// How the file writes a chord.
pub fn spec(c: &Chord) -> String {
    let key = Chord::new(c.key()).to_string();
    let mods = [(ChordMod::Primary, "cmd+"), (ChordMod::Super, "cmd+"), (ChordMod::Ctrl, "ctrl+"), (ChordMod::Alt, "alt+"), (ChordMod::Shift, "shift+")];
    let mut out = String::new();
    for (m, name) in mods {
        if c.has(m) && !out.contains(name) {
            out += name;
        }
    }
    out + &key
}

/// The chord a key press makes; None for a modifier alone and keys that can't be one.
pub fn pressed(ev: &KeyEvent, tx: &Tx) -> Option<Chord> {
    let key = match &ev.key {
        Key::Command(c) => ChordKey::Char(tx.key_base().unwrap_or(*c)),
        Key::Text(t) => ChordKey::Char(tx.key_base().or_else(|| Some(t.chars().next()?).filter(|_| t.chars().count() == 1))?),
        Key::Enter => ChordKey::Enter,
        Key::Tab => ChordKey::Tab,
        Key::Escape => ChordKey::Escape,
        Key::Backspace => ChordKey::Backspace,
        Key::Delete => ChordKey::Delete,
        Key::Home => ChordKey::Home,
        Key::End => ChordKey::End,
        Key::PageUp => ChordKey::PageUp,
        Key::PageDown => ChordKey::PageDown,
        Key::Left => ChordKey::Left,
        Key::Right => ChordKey::Right,
        Key::Up => ChordKey::Up,
        Key::Down => ChordKey::Down,
        Key::Function(n) => ChordKey::Function(*n),
        _ => return None,
    };
    let m = ev.mods;
    let mods = [(m.cmd, ChordMod::Primary), (m.ctrl, ChordMod::Ctrl), (m.alt, ChordMod::Alt), (m.shift, ChordMod::Shift)];
    Some(mods.into_iter().filter(|x| x.0).fold(Chord::new(key), |c, x| c.with(x.1)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn resolve(v: Value) -> (Keymap, HashMap<String, String>) {
        Keymap::resolve(&v.as_object().unwrap().iter().map(|(k, v)| (format!("keymap.{k}"), v.clone())).collect())
    }

    fn keys(k: &Keymap, id: &str) -> Vec<String> {
        k.chords(id).iter().map(spec).collect()
    }

    #[test]
    fn the_defaults_are_sound() {
        let (k, issues) = resolve(json!({}));
        assert!(issues.is_empty(), "{issues:?}");
        let mut ids: Vec<_> = ACTIONS.iter().map(|d| d.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), ACTIONS.len());
        for d in ACTIONS {
            assert_eq!(k.chords(d.id).len(), d.keys.len(), "{}", d.id);
            for s in d.keys {
                chord(s, d.when).unwrap();
                assert_eq!(Chord::parse(&spec(&Chord::parse(s).unwrap())).unwrap(), Chord::parse(s).unwrap());
            }
        }
    }

    #[test]
    fn a_choice_replaces_its_default() {
        let (k, issues) = resolve(json!({"toggle_sidebar": "cmd+shift+s", "new_terminal": ["cmd+shift+n", "f5"], "toggle_diff": null, "open_project": []}));
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(keys(&k, "toggle_sidebar"), ["cmd+shift+s"]);
        assert_eq!(keys(&k, "new_terminal"), ["cmd+shift+n", "f5"]);
        assert!(keys(&k, "toggle_diff").is_empty() && keys(&k, "open_project").is_empty());
    }

    #[test]
    fn a_bad_value_falls_back_and_spoils_nothing_else() {
        for bad in [json!("cmd+"), json!("b"), json!("shift+b"), json!("enter"), json!(5), json!({}), json!(["cmd+x", "nope+y"]), json!([null])] {
            let (k, issues) = resolve(json!({"toggle_sidebar": bad, "toggle_diff": "cmd+e"}));
            assert_eq!(keys(&k, "toggle_sidebar"), ["cmd+b"], "{bad}");
            assert_eq!(keys(&k, "toggle_diff"), ["cmd+e"]);
            assert_eq!(issues.keys().collect::<Vec<_>>(), ["toggle_sidebar"], "{bad}");
        }
    }

    #[test]
    fn two_choices_of_one_key_keep_the_first() {
        let (k, issues) = resolve(json!({"toggle_sidebar": "cmd+y", "new_terminal": "cmd+y"}));
        assert_eq!((keys(&k, "toggle_sidebar"), keys(&k, "new_terminal")), (vec!["cmd+y".into()], vec!["cmd+t".into()]));
        assert!(issues["new_terminal"].contains("already set"));
    }

    #[test]
    fn a_choice_takes_the_key_from_a_default() {
        let (k, issues) = resolve(json!({"new_terminal": "cmd+b"}));
        assert_eq!(keys(&k, "new_terminal"), ["cmd+b"]);
        assert!(keys(&k, "toggle_sidebar").is_empty());
        assert!(issues["toggle_sidebar"].contains("New terminal"), "{issues:?}");
        // Swapping two keys is no conflict, and neither are different places.
        let (k, issues) = resolve(json!({"new_terminal": "cmd+b", "toggle_sidebar": "cmd+t", "terminal_clear": "cmd+o"}));
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!((keys(&k, "new_terminal"), keys(&k, "toggle_sidebar")), (vec!["cmd+b".into()], vec!["cmd+t".into()]));
    }
}
