//! Drives the real app, headless: real shells, git, files and (with `INA_TEST_LSP`, a TypeScript 7
//! `tsc`) a real language server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ina_plugin::{LanguageServer, Launch, Plugin, Project, Registry, Tool};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use rune_kit::diff::{LineRange, LineRef, Side};

use crate::app::{App, EditorTab, SidebarTab};
use crate::review::{Against, Kind};
use crate::workspace::TabRef;
use crate::git::tests::{repo, sh};
use crate::lsp;
use crate::nav::Ask;
use crate::settings::keymap::Action;
use crate::workspace::ServerState;

struct Ui {
    rt: Runtime<App>,
}

impl Ui {
    fn frame(&mut self) {
        self.rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(8));
    }

    #[track_caller]
    fn until(&mut self, what: &str, f: impl Fn(&App) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f(&self.rt.state) {
            let (note, screen) = (self.rt.state.note.clone(), self.rt.state.term().map(|t| t.session.peek().viewport_text()));
            assert!(Instant::now() < end, "timed out: {what}; note {note:?}; terminal:\n{}", screen.unwrap_or_default());
            self.frame();
        }
        self.frame();
    }

    #[track_caller]
    fn click(&mut self, key: &str) {
        let (x, y) = self.rt.find(key).unwrap_or_else(|| panic!("nothing is keyed {key}"));
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
    }

    /// Clicks the current terminal.
    #[track_caller]
    fn click_term(&mut self) {
        let id = self.rt.state.term().expect("a terminal").id;
        self.click(&crate::terminal::key(id));
    }

    /// Frames go by without the time they would take.
    fn pass(&mut self, n: usize) {
        for _ in 0..n {
            self.rt.frame(1.0 / 60.0);
        }
    }

    /// Clicks what may have to be scrolled to first.
    #[track_caller]
    fn reach(&mut self, key: &str) {
        self.rt.update(|_, tx| tx.scroll_into_view(key.to_owned()));
        self.pass(40);
        self.click(key);
    }

    fn key(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.frame();
    }

    fn cmd(&mut self, c: char) {
        self.key(Key::Command(c), Mods { cmd: true, logo: true, ..Mods::default() });
    }

    fn cmd_shift(&mut self, c: char) {
        self.key(Key::Command(c), Mods { cmd: true, logo: true, shift: true, ..Mods::default() });
    }

    fn run(&mut self, line: &str) {
        for c in line.chars() {
            self.key(Key::Text(c.into()), Mods::default());
        }
        self.key(Key::Enter, Mods::default());
    }

    #[track_caller]
    fn shows(&mut self, s: &str) {
        self.until(&format!("the terminal shows {s:?}"), |a| a.term().is_some_and(|t| t.session.snapshot().viewport_text().contains(s)));
    }

    fn texts(&self) -> Vec<String> {
        self.rt.elements().into_iter().filter_map(|e| e.text).collect()
    }
}

fn start(dir: &Path, cfg: &Path) -> Ui {
    // SAFETY: this is the only test that reads or writes the environment.
    unsafe {
        std::env::set_var("INA_CONFIG_DIR", cfg);
        // Not the shell of whoever runs this, with all that it starts.
        std::env::set_var("SHELL", "/bin/sh");
        std::env::set_var("INA_DATA_DIR", cfg.join("data"));
        // Never the PATH of whoever runs this.
        std::env::set_var("INA_BIN_DIR", cfg.join("bin"));
    }
    let mut app = crate::build();
    let dir = dir.to_owned();
    app = app.init(move || {
        let mut a = App::new();
        a.saved.projects = vec![dir];
        a.available.extend([Box::new(Fake) as Box<dyn Plugin>, Box::new(Polite)]);
        a
    });
    let mut ui = Ui { rt: app.headless_runtime((1280.0, 820.0), Env { system_dark: true, scale: 2.0 }) };
    ui.frame();
    ui
}

/// A language Ina has never heard of. Its server finds fault with line 1 of everything, and fails
/// to start in a file called broken.
struct Fake;

const FAKE: &str = r#"
import sys, json
def send(m):
    b = json.dumps(m); sys.stdout.write(f"Content-Length: {len(b)}\r\n\r\n{b}"); sys.stdout.flush()
while True:
    n = 0
    while (l := sys.stdin.readline().strip()):
        n = int(l.split(":")[1])
    if not n: break
    m = json.loads(sys.stdin.read(n)); p = m.get("params", {})
    if m["method"] == "initialize": send({"id": m["id"], "result": {"capabilities": {"hoverProvider": True}}})
    elif m["method"] == "textDocument/hover": send({"id": m["id"], "result": {"contents": "fake hover"}})
    elif m["method"] == "textDocument/didOpen":
        d = p["textDocument"]
        send({"method": "textDocument/publishDiagnostics", "params": {"uri": d["uri"], "diagnostics": [
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "severity": 1, "message": "fake " + d["languageId"]}]}})
"#;

struct FakeServer(&'static str);

impl Plugin for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn title(&self) -> &'static str {
        "Fake"
    }
    fn description(&self) -> &'static str {
        "A test's"
    }
    fn register(&self, r: &mut Registry) {
        r.add::<dyn LanguageServer>(Arc::new(FakeServer("fake-one")));
        r.add::<dyn LanguageServer>(Arc::new(FakeServer("fake-two")));
        r.add::<dyn Tool>(Arc::new(FakeTool));
    }
}

impl LanguageServer for FakeServer {
    fn name(&self) -> &'static str {
        self.0
    }
    fn language(&self, f: &Path) -> Option<&'static str> {
        (f.extension()? == "fake" && (self.0 == "fake-one" || f.file_stem()? != "solo")).then_some(self.0)
    }
    fn find(&self, p: &Project) -> Result<Launch, String> {
        assert!(!p.file.ends_with("broken.fake"), "a plugin's bug");
        Ok(Launch { program: "/usr/bin/python3".into(), args: vec!["-c".into(), FAKE.into()], label: self.0.into() })
    }
}

struct FakeTool;

impl Tool for FakeTool {
    fn describe(&self) -> String {
        "a file".into()
    }
    fn installed(&self, home: &Path) -> bool {
        home.join("tool").exists()
    }
    fn install(&self, home: &Path) -> Result<(), String> {
        ina_plugin::tools::replace(home, |d| std::fs::write(d.join("tool"), "").map_err(|e| e.to_string()))
    }
}

/// A plugin that has nothing to do with languages, of a kind nothing in Ina knows.
struct Polite;

trait Greeting: Send + Sync {
    fn greet(&self) -> String;
}

impl Greeting for Polite {
    fn greet(&self) -> String {
        "hello".into()
    }
}

impl Plugin for Polite {
    fn name(&self) -> &'static str {
        "polite"
    }
    fn title(&self) -> &'static str {
        "Polite"
    }
    fn description(&self) -> &'static str {
        "Another"
    }
    fn register(&self, r: &mut Registry) {
        r.add::<dyn Greeting>(Arc::new(Polite));
    }
}

fn ready(a: &App, server: &str) -> bool {
    a.ws().is_some_and(|w| w.servers.iter().any(|s| s.kind.name() == server
        && matches!(&s.state, ServerState::Running { client, .. } if client.state == lsp::State::Ready)))
}

fn failed(a: &App, what: &str) -> bool {
    a.ws().is_some_and(|w| w.servers.iter().any(|s| matches!(&s.state, ServerState::Failed(e) if e.contains(what))))
}

/// `ina plugin ...`, answering `input`.
fn cli(args: &str, input: &str) -> (i32, String) {
    let mut all = crate::plugins::built_in();
    all.extend([Box::new(Fake) as Box<dyn Plugin>, Box::new(Polite)]);
    let args: Vec<String> = args.split(' ').map(str::to_owned).collect();
    let mut out = Vec::new();
    let code = crate::plugins::command(&args, &all, &mut input.as_bytes(), &mut out);
    (code, String::from_utf8(out).unwrap())
}

fn rel(a: &App) -> Option<&str> {
    a.doc().filter(|d| d.content.is_some()).map(|d| d.rel.as_str())
}

#[test]
fn the_whole_app() {
    let d = repo("e2e");
    let (other, cfg) = (d.with_extension("other"), d.with_extension("cfg"));
    sh(&d, &format!("mkdir src; printf 'export const a: number = 1;\\nexport const b = a;\\n' > src/a.ts; printf 'one\\nobsolete\\n' > notes.md
        echo '{{\"compilerOptions\":{{\"strict\":true}}}}' > tsconfig.json
        git add -A; git commit -qm x; git worktree add -q -b feat '{}'; printf 'one\\ntwo\\n' > notes.md", other.display()));
    let server = std::env::var("INA_TEST_LSP").ok();
    std::fs::create_dir_all(cfg.join("themes")).unwrap();
    let keymap = cfg.join("config.json5");
    let command = server.as_ref().map_or(String::new(), |s| format!("typescript_command: ['{s}', '--lsp', '--stdio'],"));
    let write_cfg = |theme: &str| std::fs::write(&keymap, format!("{{ terminal: {{ scrollback: 12000 }}, appearance: {{ theme: '{theme}' }}, plugins: {{ {command} }} }}")).unwrap();
    write_cfg("Ina Dark");
    let mut ui = start(&d, &cfg);

    // The project's worktrees, tree and changes come up by themselves, with a terminal.
    ui.until("both worktrees", |a| a.spaces.len() == 2 && a.ws().is_some_and(|w| w.listed));
    ui.until("the change", |a| a.ws().is_some_and(|w| w.changes.files.contains_key("notes.md")));
    assert!(ui.rt.state.term().is_some());

    // Switching from the status bar preserves compatible working-tree edits.
    sh(&d, "git branch feature/status-picker");
    for branch in ["feature/status-picker", "main"] {
        ui.click("switch-branch");
        ui.frame();
        ui.rt.paste(branch);
        for _ in 0..100 {
            ui.frame();
            if ui.texts().iter().any(|s| s == branch) && ui.rt.find("palette-row:0").is_some() { break }
        }
        ui.key(Key::Enter, Mods::default());
        assert!(ui.rt.state.palette.is_none());
        ui.until("branch switch finishes", |a| !a.ws().unwrap().git_busy);
        assert!(ui.rt.state.note.as_ref().is_some_and(|(s, _)| s == &format!("Switched to {branch}")), "{:?}", ui.rt.state.note);
        ui.until("the new branch", |a| a.ws().unwrap().changes.branch == branch);
    }
    // Save all tabs before a switch. A concurrent disk edit must stop the batch.
    for name in ["notes.md", "tsconfig.json"] {
        ui.rt.update(move |a, _| a.open(name, false, false));
        ui.until("ready to type", |a| rel(a) == Some(name) && a.code_focused);
        ui.key(Key::Text("x".into()), Mods::default());
        assert!(ui.rt.state.doc().unwrap().edit.dirty());
    }
    sh(&d, "echo external > notes.md");
    ui.rt.update(|a, _| a.switch_branch("feature/status-picker".into()));
    ui.frame();
    ui.click("switch-save");
    ui.until("save conflict stops the switch", |a| a.switching.is_none());
    sh(&d, r#"test "$(git branch --show-current)" = main; grep -qx external notes.md; printf 'one\ntwo\n' > notes.md"#);
    ui.rt.update(|a, _| a.switch_branch("feature/status-picker".into()));
    ui.frame();
    ui.click("switch-save");
    ui.until("both tabs saved", |a| a.switching.is_none() && a.ws().unwrap().changes.branch == "feature/status-picker");
    sh(&d, "grep -q '^x' notes.md; grep -q '^x' tsconfig.json");
    ui.key(Key::Text("y".into()), Mods::default());
    assert!(ui.rt.state.doc().unwrap().edit.dirty());
    ui.rt.update(|a, _| a.switch_branch("main".into()));
    ui.frame();
    ui.click("switch-stash");
    ui.until("stash and switch", |a| a.switching.is_none() && a.ws().unwrap().changes.branch == "main");
    sh(&d, r#"git show stash:tsconfig.json | grep -q y; git diff --quiet; printf 'one\ntwo\n' > notes.md"#);
    ui.rt.update(|a, _| { a.close_doc(1); a.close_doc(0); });
    sh(&d, "grep -q two notes.md; git branch -d feature/status-picker");

    // Clicking the terminal types in it; it runs in its worktree.
    ui.click_term();
    ui.run("sh -c 'echo in-$(basename \"$PWD\")-$((6*7))'");
    let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
    ui.shows(&format!("in-{}-42", name(&d)));

    // A second tab, and back.
    ui.cmd('t');
    assert_eq!(ui.rt.state.ws().unwrap().terms.len(), 2);
    ui.frame();
    ui.run("sh -c 'echo second-$((1+1))'");
    ui.shows("second-2");
    ui.cmd_shift('[');
    ui.shows("-42");
    let size = |ui: &Ui| ui.rt.state.term().map(|t| (t.session.peek().cols, t.session.peek().rows));
    let wide = size(&ui);
    assert!(wide.unwrap().0 > 80, "the terminal took the pane's size: {wide:?}");

    // ⌘\ splits it: a shell beside it, half as wide, that a click leaves.
    ui.cmd('\\');
    ui.until("a pane beside it", |a| a.shown_terms().len() == 2 && a.shown_terms().iter().all(|t| t.session.peek().cols < wide.unwrap().0 / 2 + 1));
    ui.run("sh -c 'echo beside-$((2+2))'");
    ui.shows("beside-4");
    let first = ui.rt.state.shown_terms()[0].id;
    ui.click(&crate::terminal::key(first));
    assert_eq!(ui.rt.state.term().map(|t| t.id), Some(first), "the click moved the keyboard");
    ui.run("exit");
    ui.until("the split closes with its shell", |a| a.ws().unwrap().terms.len() == 2 && a.shown_terms().len() == 1);
    ui.shows("beside-4");

    // A busy terminal isn't closed by one ⌘W, and other worktrees' terminals live on.
    ui.run("echo up; sleep 600");
    ui.until("it runs", |a| a.term().is_some_and(|t| t.busy()));
    ui.cmd('w');
    assert_eq!(ui.rt.state.ws().unwrap().terms.len(), 2, "it asks first");
    ui.cmd('2');
    ui.until("the other worktree", |a| a.active == 1 && a.ws().is_some_and(|w| w.listed) && a.term().is_some());
    ui.click_term();
    ui.run("sh -c 'echo in-$(basename \"$PWD\").'");
    ui.shows(&format!("in-{}.", name(&other)));
    ui.cmd('1');
    ui.until("back", |a| a.active == 0);
    assert!(ui.rt.state.term().is_some_and(|t| t.busy()), "the program ran on");
    ui.click_term();
    ui.cmd('w');
    assert_eq!(ui.rt.state.ws().unwrap().terms.len(), 2, "it asks again after a switch");
    ui.cmd('w');
    assert_eq!(ui.rt.state.ws().unwrap().terms.len(), 1, "asked twice, it closes");
    ui.run("exit");
    ui.until("the shell's end closes its tab and the panel", |a| a.term().is_none() && !a.saved.panel);

    // Opening a nested file without using the tree loads its ancestors.
    ui.rt.update(|a, _| a.open("src/a.ts", false, false));
    ui.until("tree follows the nested file", |a| a.ws().unwrap().files.is_selected("src/a.ts"));
    ui.rt.update(|a, _| a.open("notes.md", false, false));
    ui.until("tree follows a second tab", |a| a.ws().unwrap().files.is_selected("notes.md"));
    ui.click("src");
    ui.click("doc:src/a.ts");
    ui.until("switching tabs reopens the folder", |a| {
        let w = a.ws().unwrap();
        w.open_dirs.contains("src") && w.files.is_selected("src/a.ts")
    });
    ui.rt.update(|a, _| a.close_doc(0));
    ui.until("closing the tab follows its successor", |a| a.ws().unwrap().files.is_selected("notes.md"));
    ui.rt.update(|a, _| a.close_doc(0));
    ui.frame();
    ui.click("src");

    // The tree opens folders and files; a click previews, the next replaces it.
    ui.click("src");
    ui.until("src lists", |a| a.ws().unwrap().files.contains("src/a.ts"));
    ui.click("src/a.ts");
    ui.until("the file", |a| rel(a) == Some("src/a.ts"));
    assert!(ui.texts().iter().any(|t| t == "export const a: number = 1;"), "{:?}", ui.texts());
    // It has the caret and takes typing.
    for _ in 0..5 {
        ui.frame();
    }
    let place = |ui: &Ui| { let d = ui.rt.state.doc().unwrap(); d.content.as_ref().unwrap().place(d.edit.head) };
    let body = |ui: &Ui| ui.rt.state.doc().unwrap().content.as_ref().unwrap().text.to_string();
    let a_ts = d.join("src/a.ts");
    let on_disk = || std::fs::read_to_string(&a_ts).unwrap();
    assert!(ui.rt.state.code_focused && ui.rt.find("caret").is_some() && place(&ui) == (0, 0));
    ui.key(Key::Down, Mods::default());
    assert_eq!(place(&ui), (1, 0));
    let row = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("export const a: number = 1;")).unwrap().rect;
    let click = |ui: &mut Ui, x: f32, y: f32| { ui.rt.pointer_down(x, y); ui.rt.pointer_up(x, y); for _ in 0..3 { ui.frame(); } };
    let adv = row[2] / 27.0;
    for (x, y, at) in [(600.0, 8.0, (0, 27)), (600.0, 48.0, (2, 0)), (adv * 6.1, 8.0, (0, 6)), (300.0, 160.0, (2, 0)), (-30.0, 28.0, (1, 0))] {
        click(&mut ui, row[0] + x, row[1] + y);
        assert_eq!(place(&ui), at, "a click at {x}, {y}");
    }
    let before = on_disk();
    for c in "hi ".chars() {
        ui.key(Key::Text(c.into()), Mods::default());
    }
    assert!(body(&ui).contains("\nhi export const b") && ui.texts().iter().any(|t| t.starts_with("hi export")), "{}", body(&ui));
    assert!(ui.rt.state.doc().unwrap().edit.dirty() && !ui.rt.state.doc().unwrap().preview && on_disk() == before);
    ui.rt.update(|a, _| a.switch_branch("feat".into()));
    ui.frame();
    assert!(ui.rt.find("switch-save").is_some() && ui.rt.find("switch-stash").is_some());
    ui.click("switch-cancel");
    assert!(ui.rt.state.switching.is_none());
    assert!(!ui.rt.state.ws().unwrap().git_busy && ui.rt.state.doc().unwrap().edit.dirty());
    let mark = |ui: &Ui, i: usize| ui.rt.state.doc().unwrap().content.as_ref().unwrap().mark(i);
    assert_eq!(mark(&ui, 1), Some(crate::doc::Mark::Modified), "marked with the key that did it");
    let coloured = |ui: &Ui| { let c = ui.rt.state.doc().unwrap().content.as_ref().unwrap(); c.tokens.from(0).collect::<Vec<_>>() == crate::doc::tokens("src/a.ts", &c.text) };
    assert!(coloured(&ui), "and coloured with it");
    // Brackets close, unless the settings say not to; text put back by hand isn't unsaved.
    let kept = body(&ui);
    for c in "([".chars() {
        ui.key(Key::Text(c.into()), Mods::default());
    }
    assert!(!body(&ui).contains("()"), "not in front of a word");
    ui.key(Key::Backspace, Mods::default());
    ui.key(Key::Backspace, Mods::default());
    assert_eq!(body(&ui), kept);
    ui.key(Key::End, Mods::default());
    ui.key(Key::Text("(".into()), Mods::default());
    assert!(body(&ui).contains("= a;()"), "{}", body(&ui));
    ui.key(Key::Backspace, Mods::default());
    ui.rt.update(|a, _| a.cfg.auto_close_brackets = false);
    ui.key(Key::Text("(".into()), Mods::default());
    assert!(body(&ui).contains("= a;(\n"));
    ui.key(Key::Backspace, Mods::default());
    ui.rt.update(|a, _| a.cfg.auto_close_brackets = true);
    assert_eq!(body(&ui), kept);
    ui.key(Key::Home, Mods::default());
    for _ in 0..3 {
        ui.key(Key::Delete, Mods::default());
    }
    assert!(body(&ui) == before && !ui.rt.state.doc().unwrap().edit.dirty(), "put back by hand");
    for c in "hi ".chars() {
        ui.key(Key::Text(c.into()), Mods::default());
    }
    assert_eq!(body(&ui), kept);
    // Tab indents, and stays in the code.
    let typed = body(&ui);
    for shift in [false, true] {
        ui.key(Key::Tab, Mods { shift, ..Mods::default() });
        for _ in 0..5 {
            ui.frame();
        }
        let pane = ui.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("code:src/a.ts")).unwrap();
        assert!(ui.rt.state.code_focused && (shift || body(&ui) != typed), "Tab indents");
        assert!(pane.focused, "it stays in the code, shift {shift}");
        if !shift {
            ui.cmd('z');
        }
        assert_eq!(body(&ui), typed);
    }
    ui.cmd('z');
    assert!(body(&ui) == before && !ui.rt.state.doc().unwrap().edit.dirty());
    assert_eq!(mark(&ui, 1), None, "and unmarked with the one that undid it");
    ui.cmd_shift('z');
    assert!(body(&ui).contains("hi export"));
    ui.cmd('s');
    ui.until("it saves", |a| !a.doc().unwrap().edit.dirty());
    assert_eq!(on_disk(), body(&ui));
    // Going elsewhere and back keeps the text and undo; a tab with text unsaved asks before it closes.
    ui.key(Key::Text("X".into()), Mods::default());
    ui.cmd('w');
    assert!(ui.rt.state.doc().is_some_and(|d| d.rel == "src/a.ts"), "it asks");
    ui.cmd('2');
    ui.until("the other worktree", |a| a.active == 1);
    ui.cmd('1');
    ui.until("back", |a| a.active == 0 && a.doc().is_some());
    assert!(body(&ui).contains("hi X"), "{}", body(&ui));
    // An agent writes the file meanwhile: neither text is lost without a word.
    std::fs::write(&a_ts, "theirs\n").unwrap();
    ui.until("it is noticed", |a| a.doc().unwrap().edit.conflict);
    assert!(body(&ui).contains("hi X"));
    ui.cmd('s');
    ui.until("save asks before replacing", |a| a.note.as_ref().is_some_and(|n| n.0.contains("changed on disk")));
    assert_eq!(on_disk(), "theirs\n");
    ui.cmd('s');
    ui.until("it saves over it", |a| !a.doc().unwrap().edit.dirty());
    assert!(on_disk().contains("hi X"));
    click(&mut ui, row[0] + adv, row[1] + 8.0);
    ui.key(Key::Text("restored".into()), Mods::default());
    assert!(ui.rt.state.doc().unwrap().edit.dirty());
    let restore = body(&ui);
    std::fs::remove_file(&a_ts).unwrap();
    ui.cmd('s');
    ui.until("save asks before recreating", |a| a.note.as_ref().is_some_and(|n| n.0.contains("recreate")));
    assert!(!a_ts.exists());
    ui.cmd('s');
    ui.until("the deleted file is recreated", |a| !a.doc().unwrap().edit.dirty());
    assert_eq!(on_disk(), restore);
    // With auto save on, a pause in typing saves, and so does leaving the window.
    ui.rt.update(|a, _| (a.cfg.auto_save, a.cfg.auto_save_delay) = (true, 0.5));
    ui.key(Key::Text("auto".into()), Mods::default());
    assert!(ui.rt.state.doc().unwrap().edit.dirty());
    ui.until("it saves itself", |a| !a.doc().unwrap().edit.dirty());
    assert_eq!(on_disk(), body(&ui));
    ui.rt.update(|a, _| a.cfg.auto_save_delay = 60.0);
    ui.key(Key::Text("left".into()), Mods::default());
    ui.rt.update(|a, _| a.auto_save_all());
    ui.until("leaving saves", |a| !a.doc().unwrap().edit.dirty());
    assert_eq!(on_disk(), body(&ui));
    // But it never replaces what changed on disk: that waits for a save by hand.
    ui.key(Key::Text("mine".into()), Mods::default());
    std::fs::write(&a_ts, "theirs\n").unwrap();
    ui.until("it is noticed", |a| a.doc().unwrap().edit.conflict);
    ui.rt.update(|a, _| a.auto_save_all());
    ui.pass(10);
    assert!(on_disk() == "theirs\n" && ui.rt.state.doc().unwrap().edit.dirty());
    ui.cmd('s');
    ui.until("save asks before replacing", |a| a.note.as_ref().is_some_and(|n| n.0.contains("changed on disk")));
    ui.cmd('s');
    ui.until("it saves over it", |a| !a.doc().unwrap().edit.dirty());
    assert!(on_disk().contains("mine"));
    ui.rt.update(|a, _| a.cfg.auto_save = false);
    // With nothing unsaved, what an agent writes just shows.
    sh(&d, "git checkout -q src/a.ts");
    ui.until("theirs", |a| a.doc().unwrap().content.as_ref().unwrap().text.starts_with("export const a"));
    ui.until("no changes to it", |a| !a.ws().unwrap().changes.files.contains_key("src/a.ts"));
    ui.cmd_shift('p');
    ui.frame();
    ui.key(Key::Escape, Mods::default());
    for _ in 0..4 {
        ui.frame();
    }
    assert!(ui.rt.state.code_focused, "the palette gives the keyboard back");
    // A drag selects, a double click takes a word, and an input method composes at the caret.
    let picked = |ui: &Ui| ui.rt.state.doc().unwrap().selected().map(str::to_owned);
    ui.rt.pointer_down(row[0] + 1.0, row[1] + 8.0);
    ui.rt.pointer_move(row[0] + adv * 6.1, row[1] + 8.0);
    ui.rt.pointer_up(row[0] + adv * 6.1, row[1] + 8.0);
    ui.frame();
    assert_eq!(picked(&ui).as_deref(), Some("export"));
    click(&mut ui, row[0] + adv * 8.5, row[1] + 8.0);
    click(&mut ui, row[0] + adv * 8.5, row[1] + 8.0);
    assert_eq!(picked(&ui).as_deref(), Some("const"));
    ui.rt.use_clipboard(&rune::clipboard::memory());
    ui.cmd('x');
    assert!(body(&ui).starts_with("export  a"));
    ui.cmd('v');
    for _ in 0..5 {
        ui.frame();
    }
    assert!(body(&ui).starts_with("export const a"), "{}", body(&ui));
    ui.rt.update(|a, tx| { a.code_ime(&rune::Ime::Preedit("に".into(), None, Vec::new()), tx); });
    ui.frame();
    assert!(ui.texts().iter().any(|t| t == "に") && body(&ui).starts_with("export const a"));
    // While it composes, Tab neither indents nor leaves the code.
    for shift in [false, true] {
        ui.key(Key::Tab, Mods { shift, ..Mods::default() });
        ui.frame();
        assert!(ui.rt.state.code_focused && body(&ui).starts_with("export const a"), "Tab while composing, shift {shift}");
        assert_eq!(ui.rt.state.doc().unwrap().edit.preedit, "に");
    }
    ui.rt.update(|a, tx| { a.code_ime(&rune::Ime::Commit("日".into()), tx); });
    assert!(body(&ui).starts_with("export const日 a"), "{}", body(&ui));
    ui.frame();
    ui.rt.update(|a, tx| assert!(!a.may_quit(tx) && a.may_quit(tx), "quitting asks once"));
    ui.rt.update(|a, _| a.close_doc(0));
    ui.frame();
    // A longer file is coloured by another thread, without waiting for a pause, and as last typed.
    let long: String = (0..8000).map(|i| format!("const v{i} = {i};\n")).collect();
    std::fs::write(d.join("long.ts"), &long).unwrap();
    ui.until("the long file", |a| a.ws().unwrap().files.contains("long.ts"));
    ui.click("long.ts");
    ui.until("it opens", |a| rel(a) == Some("long.ts") && a.code_focused);
    // Its clock stands still, so a pause can't be what does it.
    for c in "/* x".chars() {
        ui.rt.key(KeyEvent { key: Key::Text(c.into()), mods: Mods::default() });
        ui.rt.frame(0.0);
    }
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        ui.rt.frame(0.0);
        let c = ui.rt.state.doc().unwrap().content.as_ref().unwrap();
        assert!(c.text.starts_with("/* xconst"));
        if c.tokens.from(0).eq(crate::doc::tokens("long.ts", &c.text)) {
            break;
        }
        assert!(Instant::now() < end, "its colours");
        std::thread::sleep(Duration::from_millis(5));
    }
    ui.rt.update(|a, _| a.close_doc(0));
    sh(&d, "rm long.ts");
    ui.until("it goes", |a| !a.ws().unwrap().files.contains("long.ts"));
    // What isn't UTF-8 can be read and not spoilt.
    sh(&d, "printf 'caf\\351\\n' > latin.txt");
    ui.until("the file", |a| a.ws().unwrap().files.contains("latin.txt"));
    ui.click("latin.txt");
    ui.until("it opens", |a| rel(a) == Some("latin.txt") && a.code_focused);
    ui.key(Key::Text("x".into()), Mods::default());
    ui.cmd('s');
    assert!(body(&ui).starts_with("caf\u{fffd}") && std::fs::read(d.join("latin.txt")).unwrap() == b"caf\xe9\n");
    ui.rt.update(|a, _| a.close_doc(0));
    sh(&d, "rm latin.txt");
    ui.until("it goes", |a| !a.ws().unwrap().files.contains("latin.txt"));
    ui.click("notes.md");
    ui.until("the next file", |a| rel(a) == Some("notes.md"));
    assert_eq!(ui.rt.state.ws().unwrap().docs.len(), 1);

    // Its change shows as a diff, and an edit from elsewhere shows at once.
    ui.rt.update(|a, tx| { a.perform(Action::ToggleDiff, tx); });
    ui.until("the diff", |a| a.doc().is_some_and(|d| d.diff.is_some()));
    assert!(ui.texts().iter().any(|t| t.contains("two")));
    for split in [false, true] {
        ui.rt.update(|a, _| a.split = split);
        ui.frame();
        let board = rune::clipboard::memory();
        ui.rt.use_clipboard(&board);
        let rect = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("obsolete")).unwrap().rect;
        let y = rect[1] + rect[3] / 2.0;
        ui.rt.pointer_down(rect[0] + 1.0, y);
        ui.rt.pointer_move(rect[0] + rect[2] - 1.0, y);
        ui.frame();
        ui.rt.pointer_up(rect[0] + rect[2] - 1.0, y);
        ui.frame();
        ui.cmd('c');
        assert_eq!(board.text().as_deref().map(String::as_str), Some("obsolete"));
        let before = body(&ui).to_owned();
        for line in [0, 1] {
            ui.click(&format!("working-line-{line}"));
            ui.key(Key::Text("edited ".into()), Mods::default());
            ui.frame();
            assert!(body(&ui).lines().nth(line).unwrap().contains("edited "));
            assert!(ui.rt.state.doc().unwrap().show_diff);
            ui.cmd('z');
            assert_eq!(body(&ui), before);
        }
        ui.rt.update(|a, _| a.cfg.wrap_column = 2);
        ui.frame();
        ui.click("working-line-1-2");
        ui.key(Key::Text("!".into()), Mods::default());
        assert!(body(&ui).contains("two!"));
        ui.cmd('z');
        assert_eq!(body(&ui), before);
        ui.rt.update(|a, _| a.cfg.wrap_column = 0);
        ui.frame();
    }
    ui.rt.update(|a, tx| { a.perform(Action::ToggleDiff, tx); });
    sh(&d, "echo three >> notes.md; echo new > src/new.ts");
    ui.until("the edit", |a| a.doc().and_then(|d| d.content.as_ref()).is_some_and(|c| c.text.contains("three")));
    ui.until("the new file", |a| a.ws().unwrap().files.contains("src/new.ts"));
    ui.click("tab-changes");
    assert!(ui.rt.state.tab == SidebarTab::Changes);
    ui.rt.update(|a, _| a.split = false);
    ui.click("src/new.ts");
    ui.until("the untracked file's diff", |a| a.doc().is_some_and(|d| d.rel == "src/new.ts" && d.diff.is_some()));
    ui.click("tab-files");
    ui.until("Files follows the diff opened in Changes", |a| a.ws().unwrap().files.is_selected("src/new.ts"));
    ui.click("tab-changes");
    let rect = |key| ui.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
    let stage = rect("stage:src/new.ts");
    let file = rect("change:false:src/new.ts");
    assert!((stage[0] - file[0] - file[2] - crate::ui::S).abs() < 1.0, "{stage:?} {file:?}");
    assert!((stage[1] + stage[3] / 2.0 - file[1] - file[3] / 2.0).abs() < 1.0);
    let viewport = rect("code:src/new.ts");
    let added = rect("working-line-0");
    assert!((added[2] - viewport[2]).abs() < 1.0, "added row {added:?}, viewport {viewport:?}");
    ui.click("stage:src/new.ts");
    ui.until("the file is staged", |a| a.ws().unwrap().changes.staged.contains_key("src/new.ts"));
    // It moves to its own section, from where it can be taken back.
    assert!(ui.rt.find("stage:src/new.ts").is_none() && ui.rt.find("staged-heading").is_some());
    ui.click("unstage:src/new.ts");
    ui.until("the file is unstaged", |a| !a.ws().unwrap().changes.staged.contains_key("src/new.ts"));
    assert!(ui.rt.find("staged-heading").is_none());
    sh(&d, "git checkout -q notes.md; rm src/new.ts");
    ui.until("no changes", |a| a.ws().unwrap().changes.files.is_empty());

    // A removed file still receives a hover-exit callback as its tab closes.
    sh(&d, "rm notes.md");
    ui.until("deleted notes", |a| a.ws().unwrap().changes.files.contains_key("notes.md"));
    ui.rt.update(|a, _| a.open("notes.md", false, true));
    ui.until("deleted file diff", |a| a.doc().is_some_and(|d| d.diff.is_some() && !d.editable_diff()));
    let deleted = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("obsolete")).unwrap().rect;
    ui.rt.pointer_move(deleted[0] + 3.0, deleted[1] + 5.0);
    ui.frame();
    ui.cmd('w');
    ui.frame();
    assert!(ui.rt.state.doc().is_none_or(|d| d.rel != "notes.md"));
    sh(&d, "git checkout -q notes.md");

    // A worktree added outside appears, and goes when it is removed.
    let third = d.with_extension("third");
    sh(&d, &format!("git worktree add -q -b third '{}'", third.display()));
    ui.until("the new worktree", |a| a.spaces.len() == 3);
    sh(&d, &format!("git worktree remove --force '{}'", third.display()));
    ui.until("it goes", |a| a.spaces.len() == 2);
    // Out of sight, an agent's work in the other worktree still counts as a change.
    std::fs::write(other.join("agent.txt"), "x").unwrap();
    ui.until("the other's change", |a| a.spaces.iter().any(|w| *w.root() != *a.ws().unwrap().root() && w.changes.files.contains_key("agent.txt")));
    std::fs::remove_file(other.join("agent.txt")).unwrap();

    // The sidebar collapses; an edited theme applies as it is saved.
    ui.cmd('b');
    assert!(ui.rt.find("sidebar").is_none());
    ui.cmd('b');
    assert!(ui.rt.find("sidebar").is_some());
    std::fs::write(cfg.join("themes/Mine.json"), r##"{"type":"dark","colors":{"editor.background":"#123456"}}"##).unwrap();
    write_cfg("Mine");
    ui.until("the theme", |a| a.theme.name == "Mine" && a.theme.bg == rune::color::hex("#123456").unwrap());
    write_cfg("Nope");
    ui.until("a missing theme is said, and the default shows", |a| a.file.issues.contains_key("appearance.theme") && a.theme.name == "Ina Ink");
    write_cfg("Ina Dark");
    ui.until("no issues", |a| a.file.issues.is_empty());

    ui.click("tab-files");
    // The palette: a file by a few letters, with a line; a command; Esc puts things back.
    let cmd = Mods { cmd: true, logo: true, ..Mods::default() };
    ui.cmd('p');
    ui.until("the files are listed", |a| a.palette.as_ref().is_some_and(|p| p.files.is_some()));
    ui.rt.paste("a.ts:2");
    ui.frame();
    ui.frame();
    assert!(ui.rt.find("palette-row:0").is_some());
    ui.key(Key::Enter, Mods::default());
    ui.until("the file, at its line", |a| a.palette.is_none() && rel(a) == Some("src/a.ts") && a.doc().unwrap().marked == Some(1));
    ui.cmd_shift('p');
    ui.frame();
    ui.rt.paste("larger text");
    ui.frame();
    ui.frame();
    ui.key(Key::Enter, Mods::default());
    ui.frame();
    assert!(ui.rt.state.palette.is_none() && ui.rt.state.code_size() == ui.rt.state.cfg.font_size + 1.0);
    ui.cmd('0');
    assert_eq!(ui.rt.state.code_size(), ui.rt.state.cfg.font_size);
    ui.cmd('p');
    ui.frame();
    ui.key(Key::Escape, Mods::default());
    assert!(ui.rt.state.palette.is_none());

    // A newer release opens its GitHub page only when asked.
    ui.rt.update(|a, _| {
        a.update = Some(crate::updates::Update::Available(semver::Version::new(1, 2, 3)));
    });
    ui.frame();
    assert!(ui.rt.take_url_requests().is_empty());
    ui.click("open-update-release");
    assert!(ui.rt.state.update.is_none());
    assert_eq!(ui.rt.take_url_requests(), ["https://github.com/tellestran/ina/releases/tag/v1.2.3"]);

    // Choosing a theme: the arrows show each, Escape or anything else puts it back, Enter keeps it.
    let saved = || std::fs::read_to_string(cfg.join("config.json5")).unwrap();
    let choose = |ui: &mut Ui| {
        ui.key(Key::Command('t'), Mods { alt: true, ..cmd });
        ui.frame();
        assert!(ui.rt.state.palette.is_some() && ui.rt.state.theme.name == "Ina Dark");
    };
    let before = saved();
    choose(&mut ui);
    ui.key(Key::Down, Mods::default());
    ui.until("the next theme shows", |a| a.theme.name == "Ina Dusk");
    ui.key(Key::Escape, Mods::default());
    ui.until("it goes back", |a| a.palette.is_none() && a.theme.name == "Ina Dark");
    choose(&mut ui);
    ui.key(Key::Down, Mods::default());
    ui.until("the next theme shows", |a| a.theme.name == "Ina Dusk");
    ui.cmd('p');
    ui.until("the files put it back", |a| a.palette.is_some() && a.theme.name == "Ina Dark");
    ui.key(Key::Escape, Mods::default());
    // One that can't be used says so, and isn't kept.
    std::fs::write(cfg.join("themes/Bad.json"), "{").unwrap();
    choose(&mut ui);
    ui.rt.paste("bad");
    ui.until("it is tried", |a| a.preview.as_deref() == Some("Bad"));
    assert!(ui.texts().iter().any(|t| t.contains("theme \"Bad\"")));
    ui.key(Key::Enter, Mods::default());
    assert!(ui.rt.state.palette.is_some() && saved() == before);
    ui.key(Key::Escape, Mods::default());
    ui.frame();
    std::fs::remove_file(cfg.join("themes/Bad.json")).unwrap();
    choose(&mut ui);
    ui.rt.paste("paper");
    ui.until("the paper", |a| a.theme.name == "Ina Paper");
    ui.key(Key::Enter, Mods::default());
    ui.until("it is kept", |a| a.palette.is_none() && a.preview.is_none() && a.theme.name == "Ina Paper");
    assert!(saved().contains("theme: \"Ina Paper\""), "{}", saved());
    std::fs::write(&keymap, &before).unwrap();
    ui.until("the dark one again", |a| a.theme.name == "Ina Dark");

    // Find in the file, forwards and back, around its ends; the place it scrolls to is in sight.
    sh(&d, "seq 1 500 | sed 's/$/ line/' > long.md");
    ui.until("the long file", |a| a.ws().unwrap().files.contains("long.md"));
    ui.click("long.md");
    ui.until("the long file", |a| rel(a) == Some("long.md"));
    ui.cmd('f');
    ui.frame();
    ui.rt.paste("99 line");
    ui.until("the matches", |a| a.find.as_ref().is_some_and(|f| f.hits.len() == 5 && f.at == 0));
    ui.until("the first shows", |a| a.doc().unwrap().marked == Some(98));
    for _ in 0..4 {
        ui.frame();
    }
    let top = ui.rt.state.doc().unwrap().scroll.get()[1] / ui.rt.state.line_height();
    assert!((60.0..99.0).contains(&top), "{top}");
    ui.key(Key::Enter, Mods::default());
    ui.until("the next", |a| a.doc().unwrap().marked == Some(198));
    ui.key(Key::Enter, Mods { shift: true, ..Mods::default() });
    ui.key(Key::Enter, Mods { shift: true, ..Mods::default() });
    ui.until("around to the last", |a| a.doc().unwrap().marked == Some(498));
    ui.cmd('g');
    ui.until("around to the first", |a| a.doc().unwrap().marked == Some(98));
    ui.click("find-input");
    ui.key(Key::Escape, Mods::default());
    assert!(ui.rt.state.find.is_none());

    // Search the project; a result opens its file at its line, and Back returns to this one.
    ui.cmd_shift('f');
    ui.frame();
    ui.rt.paste("export const");
    ui.until("the results", |a| !a.search.busy && a.search.results.len() == 2);
    ui.click("found:1");
    ui.until("the result's place", |a| rel(a) == Some("src/a.ts") && a.doc().unwrap().marked == Some(1));
    ui.key(Key::Text("-".into()), Mods { ctrl: true, ..Mods::default() });
    ui.until("back", |a| rel(a) == Some("long.md") && a.doc().unwrap().marked == Some(98));
    ui.key(Key::Text("-".into()), Mods { ctrl: true, shift: true, ..Mods::default() });
    ui.until("forward", |a| rel(a) == Some("src/a.ts"));
    sh(&d, "rm long.md");
    ui.click("tab-files");

    // A review follows edits and stays open beside the files.
    sh(&d, "echo four >> notes.md; echo brand-new > src/new.ts");
    ui.cmd_shift('r');
    ui.until("the review", |a| a.ws().and_then(|w| w.review(Kind::Uncommitted)).and_then(|r| r.diff.as_ref()).is_some_and(|d| d.files().iter().map(|f| f.path()).collect::<Vec<_>>() == ["notes.md", "src/new.ts"]));
    assert!(ui.texts().iter().any(|t| t.contains("brand-new")));
    ui.rt.update(|a, tx| {
        a.start_comment(LineRange::line(1, LineRef::new(Side::New, 1)), tx);
        a.shown_review_mut().unwrap().comments.draft.as_mut().unwrap().edit.insert("Rename this.");
        a.keep_comment(tx);
    });
    ui.frame();
    let board = rune::clipboard::memory();
    ui.rt.use_clipboard(&board);
    ui.click("review-copy");
    assert_eq!(board.text().as_deref().map(String::as_str), Some("## `src/new.ts`\n\n**Line 1**\n\n    brand-new\n\nRename this.\n\n"));
    ui.click("review-save");
    let (kind, options) = ui.rt.file_dialog().unwrap();
    assert_eq!(kind, rune::FileDialogKind::Save);
    assert_eq!(options.file_name.as_deref(), Some("review.json"));
    let export = cfg.join("review.json");
    ui.rt.resolve_file_dialog(Some(export.clone())).unwrap();
    ui.until("the review is saved", |a| a.shown_review().is_some_and(|r| !r.comments.unsaved));
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(export).unwrap()).unwrap();
    assert_eq!(json, serde_json::json!({"comments": [{"path": "src/new.ts", "line": 1, "body": "Rename this."}]}));
    sh(&d, "rm src/new.ts");
    ui.until("it follows", |a| a.ws().and_then(|w| w.review(Kind::Uncommitted)).and_then(|r| r.diff.as_ref()).is_some_and(|d| d.files().len() == 1));
    ui.click("review-split");
    ui.click("review-unified");
    ui.click("notes.md");
    ui.until("the file", |a| rel(a) == Some("notes.md"));
    assert!(ui.rt.find("tab-uncommitted").is_some() && ui.rt.find("review-bar").is_none());
    ui.click("tab-uncommitted");
    assert!(ui.rt.find("review-bar").is_some() && ui.rt.find("doc:notes.md").is_some());
    ui.cmd('2');
    assert!(ui.rt.find("tab-uncommitted").is_none());
    ui.cmd('1');
    assert!(ui.rt.find("tab-uncommitted").is_some());
    // A branch review is a tab of its own, beside the other; each side is chosen by typing.
    ui.rt.update(|a, tx| a.open_review(Against::BRANCH, tx));
    ui.frame();
    assert!(ui.rt.find("tab-uncommitted").is_some() && ui.rt.find("tab-branch").is_some());
    let review = |a: &App| a.ws().and_then(|w| w.review(Kind::Branch)).map(|r| (r.against.clone(), r.branches.clone()));
    ui.until("the branches", |a| review(a).is_some_and(|r| r.1.contains(&"main".to_owned())));
    ui.click("review-target");
    ui.run("mai");
    ui.until("main, reviewed", |a| review(a).is_some_and(|r| r.0 == Against::Branch { base: None, target: Some("main".into()) }));
    // A commit, from the list of them and from the lines it wrote.
    ui.click("tab-changes");
    ui.frame();
    ui.click("commit:0");
    ui.until("the commit", |a| a.ws().and_then(|w| w.review(Kind::Commit)).and_then(|r| r.diff.as_ref()).is_some_and(|d| d.files().len() == 3));
    let code = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("one")).unwrap().rect;
    ui.rt.pointer_move(code[0] + 3.0, code[1] + 5.0);
    ui.frame();
    ui.cmd('w');
    ui.until("the review closes back to the file", |a| a.ws().unwrap().review(Kind::Commit).is_none() && rel(a) == Some("notes.md"));
    ui.cmd_shift('b');
    ui.until("who wrote it", |a| a.doc().unwrap().blame.as_ref().is_some_and(|b| b.lines.len() >= 2));
    assert!(ui.texts().iter().any(|t| t.starts_with("t, ")));
    ui.cmd_shift('b');
    // The column goes; the caret's line still says which commit last changed it, and pointed at,
    // what that commit did there.
    ui.rt.update(|a, _| a.ws_mut().unwrap().current_mut().unwrap().edit.put(0, 0));
    ui.frame();
    let said = ui.texts().into_iter().filter(|t| t.starts_with("t, ")).collect::<Vec<_>>();
    assert!(said.len() == 1 && said[0].ends_with(" • x"), "{said:?}");
    let (x, y) = ui.rt.find("inline-blame").expect("the caret's line says");
    ui.rt.pointer_move(x, y);
    ui.until("what the commit changed", |a| a.hover.as_ref().and_then(|h| h.text.as_ref()).is_some_and(|t| t.starts_with("**x**") && t.contains("+one")));
    assert!(ui.rt.find("hover-card").is_some());
    ui.rt.pointer_move(x, y + 200.0);
    ui.until("the card goes", |a| a.hover.as_ref().is_none_or(|h| h.commit.is_none()));
    // And it can be turned off.
    ui.rt.update(|a, _| a.cfg.inline_blame = false);
    ui.frame();
    assert!(ui.rt.find("inline-blame").is_none());
    ui.rt.update(|a, _| a.cfg.inline_blame = true);
    ui.click("tab-files");
    // Markdown as it reads.
    sh(&d, "git checkout -q notes.md; printf '# Big title\n\n- point\n' > read.md");
    ui.until("the page", |a| a.ws().unwrap().files.contains("read.md"));
    ui.click("read.md");
    ui.until("the page", |a| rel(a) == Some("read.md"));
    assert!(ui.texts().iter().any(|t| t == "# Big title"));
    ui.cmd_shift('v');
    ui.frame();
    assert!(ui.texts().iter().any(|t| t == "Big title"), "{:?}", ui.texts());
    sh(&d, "rm read.md");
    // What the terminal says can be opened: a path with its line, and nothing that isn't here.
    ui.rt.update(|a, tx| { a.open_link("./src/a.ts:2:5", tx); });
    ui.until("the path's place", |a| rel(a) == Some("src/a.ts") && a.doc().unwrap().marked == Some(1));
    ui.rt.update(|a, tx| { a.open_link("b/notes.md", tx); a.open_link("no/such.file:3", tx); });
    ui.until("git's way of writing it", |a| rel(a) == Some("notes.md"));
    // Control-Tab cycles the open files in this worktree, in both directions.
    let w = ui.rt.state.ws().unwrap();
    assert!(w.docs.len() > 1);
    let next = w.docs[(w.doc + 1) % w.docs.len()].rel.clone();
    ui.key(Key::Tab, Mods { ctrl: true, ..Mods::default() });
    assert_eq!(ui.rt.state.active, 0);
    assert_eq!(rel(&ui.rt.state), Some(next.as_str()));
    ui.key(Key::Tab, Mods { ctrl: true, shift: true, ..Mods::default() });
    assert_eq!(ui.rt.state.active, 0);
    assert_eq!(rel(&ui.rt.state), Some("notes.md"));
    // By recent use: held, it goes further back; let go, the one it stopped at is the latest.
    ui.rt.update(|a, _| a.cfg.tabs_by_recent = true);
    ui.frame();
    let recent: Vec<TabRef> = ui.rt.state.ws().unwrap().recent_tabs.clone();
    assert!(recent.len() > 2 && recent[0] == TabRef::Doc("notes.md".into()), "{recent:?}");
    let ctrl = Mods { ctrl: true, ..Mods::default() };
    ui.rt.physical_input(rune::PhysicalInput::Modifiers(ctrl));
    ui.key(Key::Tab, ctrl);
    ui.frame();
    ui.key(Key::Tab, ctrl);
    ui.frame();
    assert_eq!(ui.rt.state.ws().unwrap().recent_tabs, recent, "not while held");
    ui.rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
    ui.frame();
    assert_eq!(ui.rt.state.ws().unwrap().recent_tabs[..2], [recent[2].clone(), recent[0].clone()]);
    ui.rt.physical_input(rune::PhysicalInput::Modifiers(ctrl));
    ui.key(Key::Tab, ctrl);
    ui.rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
    ui.frame();
    assert_eq!(rel(&ui.rt.state), Some("notes.md"));
    ui.rt.update(|a, _| a.cfg.tabs_by_recent = false);
    // What's open is remembered, but for a preview.
    let saved = || std::fs::read_to_string(cfg.join("state.json")).unwrap();
    ui.until("it's kept", |_| saved().contains("\"src/a.ts\""));
    ui.cmd('w');
    ui.until("and forgotten", |_| !saved().contains("\"notes.md\""));

    // A bell in a worktree that isn't shown marks it until it's looked at.
    ui.cmd('t');
    ui.frame();
    ui.run("sleep 0.6; printf '\\a'; echo rang");
    ui.cmd('2');
    ui.until("the bell", |a| a.spaces[0].terms.iter().any(|t| t.bell));
    ui.cmd('1');
    ui.until("it was seen", |a| a.spaces[0].terms.iter().all(|t| !t.bell));
    ui.click_term();
    ui.run("exit");
    ui.until("the shell ends", |a| a.term().is_none());

    // Settings: record a key and it works at once, where the old one no longer does.
    let file = || std::fs::read_to_string(&keymap).unwrap_or_default();
    ui.cmd(',');
    ui.frame();
    assert!(ui.rt.find("settings").is_some());
    ui.click("section:keymap");
    ui.frame();
    let record = |ui: &mut Ui, id: &str, key: Key, mods: Mods| {
        ui.reach(&format!("keys:keymap.{id}"));
        ui.key(key, mods);
        ui.frame();
    };
    let sidebar = |ui: &Ui| ui.rt.find("sidebar").is_some();
    record(&mut ui, "toggle_sidebar", Key::Command('y'), cmd);
    assert!(file().contains("toggle_sidebar: \"cmd+y\"") && file().contains("scrollback: 12000"), "{}", file());
    ui.cmd('b');
    assert!(sidebar(&ui));
    ui.cmd('y');
    assert!(!sidebar(&ui));
    ui.cmd('y');
    // What would stop typing is refused while recording, and the recorder stays; Esc leaves it.
    record(&mut ui, "toggle_sidebar", Key::Text("b".into()), Mods::default());
    assert!(ui.rt.find("issue:keymap.toggle_sidebar").is_some() && file().contains("cmd+y"));
    ui.key(Key::Escape, Mods::default());
    assert!(ui.rt.find("issue:keymap.toggle_sidebar").is_none());
    // One already chosen is refused too; a shortcut pressed while recording is recorded, not run.
    record(&mut ui, "settings", Key::Command('y'), cmd);
    assert!(ui.rt.find("issue:keymap.settings").is_some() && sidebar(&ui));
    ui.key(Key::Escape, Mods::default());
    // Reset one: it goes back, and only it.
    record(&mut ui, "open_project", Key::Command('u'), cmd);
    ui.reach("reset:keymap.toggle_sidebar");
    ui.frame();
    assert!(!file().contains("cmd+y") && file().contains("cmd+u"));
    assert!(ui.rt.find("reset:keymap.toggle_sidebar").is_none());
    ui.cmd('b');
    assert!(!sidebar(&ui));
    ui.cmd('b');
    ui.click("unset:keymap.open_project");
    assert!(file().contains("open_project: null"));
    // A whole section, asked twice: the others stay.
    ui.click("reset-section");
    assert!(file().contains("open_project: null"));
    ui.click("reset-section");
    ui.frame();
    assert!(!file().contains("open_project: null") && file().contains("// open_project: \"cmd+o\"") && file().contains("scrollback: 12000"), "{}", file());

    // The other kinds of option: a number, typed and left; one refused; a theme; a switch.
    ui.click("section:appearance");
    ui.frame();
    let fill = |ui: &mut Ui, id: &str, text: &str| {
        ui.click(&format!("input:{id}"));
        ui.cmd('a');
        ui.rt.paste(text);
        ui.frame();
    };
    let fonts = "'Missing Ina Font', 'JetBrains Mono', Monaco";
    fill(&mut ui, "appearance.font_family", fonts);
    ui.key(Key::Enter, Mods::default());
    assert_eq!(ui.rt.state.cfg.font_family, fonts);
    assert!(file().contains(fonts));
    assert!(matches!(ui.rt.state.mono, rune::Family::Named("'Missing Ina Font', 'JetBrains Mono', Monaco, Menlo, monospace")));
    ui.click("reset:appearance.font_family");
    assert!(matches!(ui.rt.state.mono, rune::Family::SystemMono));
    fill(&mut ui, "appearance.font_size", "16.5");
    ui.key(Key::Enter, Mods::default());
    assert!(ui.rt.state.cfg.font_size == 16.5 && file().contains("font_size: 16.5"), "{}", file());
    fill(&mut ui, "appearance.font_size", "400");
    ui.key(Key::Enter, Mods::default());
    assert!(ui.rt.find("issue:appearance.font_size").is_some() && ui.rt.state.cfg.font_size == 16.5 && !file().contains("400"));
    ui.click("reset:appearance.font_size");
    assert_eq!(ui.rt.state.cfg.font_size, 13.0);
    ui.click("theme:Ina Light");
    assert!(ui.rt.state.theme.name == "Ina Light" && file().contains("theme: \"Ina Light\""));
    ui.click("reset:appearance.theme");
    assert_eq!(ui.rt.state.theme.name, "Ina Ink");
    // Finding a setting, by its name, what it says or its key.
    ui.click("settings-filter");
    ui.rt.paste("code size");
    ui.frame();
    ui.frame();
    assert!(ui.rt.find("set:appearance.font_size").is_some() && ui.rt.find("set:appearance.theme").is_none());
    ui.cmd('a');
    ui.rt.paste("cmd+shift+f");
    ui.frame();
    ui.frame();
    assert!(ui.rt.find("set:keymap.search_project").is_some());
    ui.cmd('a');
    ui.key(Key::Backspace, Mods::default());
    ui.frame();
    ui.click("section:keymap");
    ui.frame();
    assert!(ui.rt.find("set:keymap.go_to_definition").is_none(), "no plugin does it");
    ui.click("section:plugins");
    ui.frame();
    // A switch for each, and nothing else.
    let rows: Vec<String> = ui.rt.elements().into_iter().filter_map(|e| e.key.filter(|k| k.starts_with("set:"))).collect();
    assert!(rows.len() == 4 && rows.iter().all(|r| ui.rt.find(&r.replace("set:", "switch:")).is_some()), "{rows:?}");
    assert!(ui.rt.find("reset-section").is_none());
    ui.click("switch:plugins.polite");
    assert!(file().contains("polite: true") && ui.rt.state.registry.all::<dyn Greeting>().count() == 1);
    ui.click("switch:plugins.polite");
    assert!(file().contains("polite: false") && ui.rt.state.registry.all::<dyn Greeting>().count() == 0);
    // What is being typed isn't lost by going elsewhere.
    ui.click("section:terminal");
    ui.frame();
    fill(&mut ui, "terminal.scrollback", "1234");
    ui.click("section:keymap");
    assert!(ui.rt.state.cfg.terminal_scrollback == 1234 && file().contains("scrollback: 1234"));
    // The `ina` command has a place among them, though not in the file. Run from here rather than
    // from Ina.app, there's nothing for it to link to, and nothing is made.
    ui.click("section:editor");
    ui.until("the command is looked at", |a| a.shell.status == Some(crate::shell::Status::Unbundled));
    assert!(ui.rt.find("set:shell-command").is_some() && ui.rt.find("shell-command-install").is_none());
    assert!(ui.texts().iter().any(|t| t.starts_with("Only Ina.app has the command")));
    ui.rt.update(|a, tx| { a.perform(crate::settings::keymap::Action::InstallShellCommand, tx); });
    ui.until("installing says why not", |a| a.shell.error.as_deref().is_some_and(|e| e.contains("install.sh")) && !a.shell.busy);
    assert!(std::fs::symlink_metadata(cfg.join("bin/ina")).is_err());
    ui.click("section:keymap");

    // The editor shows the file, takes what is typed, and complains of nothing.
    ui.click("settings-file");
    ui.frame();
    assert!(ui.texts().iter().any(|t| t.contains("// close_tab: \"cmd+w\"")));
    let typed = |ui: &mut Ui, text: &str| {
        ui.rt.state.settings.as_mut().unwrap().editor.as_mut().unwrap().text = text.into();
        ui.rt.update(|_, _| ());
        ui.frame();
    };
    // Its caret is at the top, where it shows.
    ui.rt.paste("// typed\n");
    ui.frame();
    ui.key(Key::Enter, Mods::default());
    ui.cmd('s');
    assert!(file().starts_with("// typed\n\n"), "{}", file());
    typed(&mut ui, "{ // mine\n terminal: { scrollback: 1234 }, keymap: { toggle_sidebar: 'nonsense', toggle_diff: 'cmd+e', made_up: 1 }, odd: 1 }");
    ui.rt.state.note = None;
    ui.cmd('s');
    assert!(file().contains("nonsense"), "a bad value is saved as typed");
    assert!(ui.rt.state.note.is_none(), "{:?}", ui.rt.state.note);
    assert!(!ui.texts().iter().any(|t| t.contains("isn't a key") || t.contains("no such")), "and not complained of");
    ui.cmd('b');
    assert!(!sidebar(&ui), "its default works");
    ui.cmd('b');
    // The settings side says what is wrong, where.
    ui.click("settings-ui");
    ui.frame();
    for k in ["wrong:keymap", "issue:keymap.toggle_sidebar", "reset:keymap.made_up", "reset:odd"] {
        assert!(ui.rt.find(k).is_some(), "{k}");
    }
    assert!(ui.rt.find("issue:keymap.toggle_diff").is_none() && ui.rt.find("wrong:terminal").is_none());
    ui.click("reset:keymap.made_up");
    ui.click("reset:odd");
    ui.reach("reset:keymap.toggle_sidebar");
    ui.frame();
    assert!(ui.rt.find("wrong:keymap").is_none() && file().contains("// mine") && file().contains("cmd+e"));
    // A file that doesn't parse: every default, a word about it, and nothing here can make it worse.
    ui.click("settings-file");
    typed(&mut ui, "{ keymap: { toggle_diff: 'cmd+e'");
    ui.click("settings-ui");
    ui.frame();
    assert!(ui.rt.find("settings-broken").is_some() && ui.rt.find("unset:keymap.toggle_diff").is_none());
    ui.click("keys:keymap.toggle_diff");
    ui.key(Key::Command('i'), cmd);
    ui.click("section:plugins");
    ui.frame();
    ui.click("switch:plugins.fake");
    assert_eq!(file(), "{ keymap: { toggle_diff: 'cmd+e'");
    assert!(cli("enable fake --no-install", "").1.contains("until it is fixed") && file().ends_with("'cmd+e'"));
    // Reset everything asks twice and keeps what was there, even if it was only just typed.
    ui.click("settings-file");
    typed(&mut ui, "{ keymap: { toggle_diff: 'cmd+e' // unsaved");
    ui.click("reset-all");
    assert!(file().contains("cmd+e"));
    ui.click("reset-all");
    ui.frame();
    assert!(file().contains("// toggle_sidebar: \"cmd+b\"") && ui.rt.state.file.broken.is_none());
    assert!(std::fs::read_to_string(cfg.join("config.json5.bak")).unwrap().ends_with("// unsaved"));
    // An edit from outside applies; one made while typing here isn't lost without a word.
    let outside = |key: &str| std::fs::write(&keymap, format!("{{ keymap: {{ toggle_sidebar: '{key}' }} }}")).unwrap();
    outside("f5");
    ui.until("the outside edit", |a| a.keys.label(Action::ToggleSidebar).as_deref() == Some("F5"));
    typed(&mut ui, "{}");
    outside("f6");
    ui.until("the other edit", |a| a.keys.label(Action::ToggleSidebar).as_deref() == Some("F6"));
    ui.cmd('s');
    assert!(file().contains("f6") && ui.rt.state.note.as_ref().is_some_and(|n| n.0.contains("changed elsewhere")));
    ui.cmd('s');
    assert_eq!(file(), "{}");
    // Both tabs stay open, and a Settings draft survives switching away.
    typed(&mut ui, "{ }");
    ui.click("notes.md");
    ui.until("the file", |a| rel(a) == Some("notes.md"));
    assert!(ui.rt.find("tab-settings").is_some() && ui.rt.find("settings").is_none());
    assert_eq!(file(), "{}");
    ui.cmd(',');
    ui.cmd(',');
    assert!(ui.rt.find("settings").is_some());
    assert_eq!(ui.rt.state.settings.as_ref().unwrap().editor.as_ref().unwrap().text, "{ }");
    let first = ui.rt.state.ws().unwrap().docs[0].rel.clone();
    ui.key(Key::Tab, Mods { ctrl: true, ..Mods::default() });
    ui.until("the first file tab", |a| rel(a) == Some(first.as_str()));
    ui.key(Key::Tab, Mods { ctrl: true, shift: true, ..Mods::default() });
    assert!(ui.rt.state.editor_tab == EditorTab::Settings);
    ui.click("tab-settings-close");
    assert!(ui.rt.find("tab-settings").is_none());
    assert_eq!(file(), "{ }");
    // A terminal shortcut can be moved too.
    std::fs::write(&keymap, format!("{{ plugins: {{ {command} }}, keymap: {{ terminal_clear: 'cmd+l', new_terminal: 'cmd+n' }} }}")).unwrap();
    ui.until("the terminal's keys", |a| a.keys.label(Action::Clear).as_deref() == Some("⌘L"));
    ui.cmd('n');
    ui.frame();
    ui.run("sh -c 'echo before-$((1+1))'");
    ui.shows("before-2");
    ui.cmd('l');
    ui.until("it clears", |a| a.term().is_some_and(|t| !t.session.snapshot().viewport_text().contains("before-2")));
    ui.run("exit");
    ui.until("the shell ends", |a| a.term().is_none());

    // With no plugin on, a file of any language just shows.
    ui.click("tab-files");
    sh(&d, "echo 'one' > x.fake; echo 'two' > solo.fake; echo 'three' > broken.fake");
    ui.until("the fake files", |a| a.ws().unwrap().files.contains("x.fake"));
    ui.click("x.fake");
    ui.until("the file", |a| rel(a) == Some("x.fake"));
    assert!(ui.rt.state.ws().unwrap().servers.is_empty());
    // And nothing speaks of what a plugin would add.
    ui.rt.state.note = None;
    ui.rt.state.ask(Ask::Definition, 0, 1);
    ui.rt.state.pointer = None;
    ui.rt.state.ask_at_pointer(Ask::Definition);
    ui.cmd_shift('o');
    assert!(ui.rt.state.note.is_none() && ui.rt.state.palette.is_none());
    ui.cmd_shift('p');
    ui.frame();
    let texts = ui.texts();
    assert!(texts.iter().any(|t| t.starts_with("Find references")) && !texts.iter().any(|t| t.contains("definition") || t.contains("symbol")), "{texts:?}");
    ui.key(Key::Escape, Mods::default());

    // Turning a plugin on from outside starts its servers, both of them, in the running app.
    assert_eq!(cli("enable polite", "").0, 0);
    let (code, said) = cli("enable fake", "n\n");
    assert!(code == 0 && said.contains("Not installed"), "{said}");
    ui.until("both servers", |a| ready(a, "fake-one") && ready(a, "fake-two"));
    let messages = |a: &App| { let mut m: Vec<String> = a.doc().unwrap().diagnostics.iter().map(|x| x.message.clone()).collect(); m.sort(); m };
    ui.until("each one's errors", move |a| messages(a) == ["fake fake-one", "fake fake-two"]);
    let line = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("one")).unwrap();
    ui.rt.pointer_move(line.rect[0] + 4.0, line.rect[1] + 8.0);
    ui.until("both hovers", |a| a.hover.as_ref().and_then(|h| h.text.as_ref()).is_some_and(|t| t.matches("fake hover").count() == 2));
    for _ in 0..30 {
        ui.frame();
    }
    assert!(ui.rt.find("hover-card").is_some(), "the card stays while the pointer does");

    // The pointer may go into it, what it says can be selected and copied, and it goes once left.
    let card = |ui: &Ui| ui.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("hover-card")).map(|e| e.rect);
    let r = card(&ui).unwrap();
    assert!((r[1] - (line.rect[1] + line.rect[3])).abs() < 4.0, "it touches the line: {r:?} {:?}", line.rect);
    ui.rt.pointer_move(r[0] + 20.0, r[1] + 14.0);
    ui.pass(60);
    assert!(card(&ui).is_some(), "it stays while the pointer is in it");
    let board = rune::clipboard::memory();
    ui.rt.use_clipboard(&board);
    let said = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("fake hover")).unwrap().rect;
    ui.rt.pointer_down(said[0] + 1.0, said[1] + 8.0);
    ui.rt.pointer_move(said[0] + said[2] - 1.0, said[1] + 8.0);
    ui.frame();
    ui.rt.pointer_up(said[0] + said[2] - 1.0, said[1] + 8.0);
    ui.frame();
    ui.cmd('c');
    assert!(board.text().is_some_and(|t| t.starts_with("fake hove")), "{:?}", board.text());
    assert!(card(&ui).is_some(), "and copying leaves it");
    // Out and back in soon enough, then out for good.
    ui.rt.pointer_move(r[0] + 20.0, r[1] + r[3] + 60.0);
    ui.pass(5);
    ui.rt.pointer_move(r[0] + 20.0, r[1] + 14.0);
    ui.pass(60);
    assert!(card(&ui).is_some());
    ui.rt.pointer_move(r[0] + 20.0, r[1] + r[3] + 60.0);
    ui.pass(40);
    assert!(card(&ui).is_none() && ui.rt.state.hover.is_none());
    // With ⌘ the symbol under the pointer is a link, with no need to move; without it, nothing is.
    let held = Mods { cmd: true, logo: true, ..Mods::default() };
    ui.rt.pointer_move(line.rect[0] + 4.0, line.rect[1] + 8.0);
    ui.frame();
    assert!(ui.rt.find("link").is_none() && ui.rt.cursor() == rune::Cursor::Text);
    ui.rt.physical_input(rune::PhysicalInput::Modifiers(held));
    ui.frame();
    assert!(ui.rt.find("link").is_some() && ui.rt.state.link == Some((0, 0..3)) && ui.rt.cursor() == rune::Cursor::Pointer);
    ui.rt.pointer_move(line.rect[0] + 300.0, line.rect[1] + 8.0);
    ui.frame();
    assert!(ui.rt.find("link").is_none() && ui.rt.cursor() == rune::Cursor::Text, "past the line's end");
    ui.rt.pointer_move(line.rect[0] + 4.0, line.rect[1] + 8.0);
    ui.frame();
    assert!(ui.rt.find("link").is_some());
    // Another tab has neither. Not by a key: any key takes the card away.
    ui.until("the card", |a| a.hover.as_ref().is_some_and(|h| h.text.is_some()));
    ui.rt.update(|a, tx| a.open_settings(tx));
    assert!(ui.rt.state.hover.is_none() && ui.rt.state.link.is_none());
    ui.cmd('w');
    ui.until("the file", |a| a.editor_tab == EditorTab::File && rel(a) == Some("x.fake"));
    ui.rt.pointer_move(line.rect[0] + 300.0, line.rect[1] + 8.0);
    ui.frame();
    ui.rt.pointer_move(line.rect[0] + 4.0, line.rect[1] + 8.0);
    ui.frame();
    assert!(ui.rt.find("link").is_some());
    ui.rt.physical_input(rune::PhysicalInput::FocusLost);
    ui.frame();
    assert!(ui.rt.find("link").is_none() && ui.rt.cursor() == rune::Cursor::Text, "the window went away");
    ui.rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));

    // A kind Ina knows nothing of comes through the same registry.
    let greetings: Vec<(&str, String)> = ui.rt.state.registry.all::<dyn Greeting>().map(|(p, g)| (p, g.greet())).collect();
    assert_eq!(greetings, [("polite", "hello".to_owned())]);

    // A file only one of them is for, and one whose plugin panics.
    ui.click("solo.fake");
    ui.until("one server's errors", move |a| rel(a) == Some("solo.fake") && messages(a) == ["fake fake-one"]);
    assert_eq!(cli("disable fake", "").0, 0);
    ui.until("they stop", |a| a.ws().unwrap().servers.is_empty() && a.doc().unwrap().diagnostics.is_empty());
    ui.click("broken.fake");
    assert_eq!(cli("enable fake --no-install", "").0, 0);
    ui.until("the bug is said", |a| failed(a, "the fake plugin failed"));
    assert!(ui.texts().iter().any(|t| t == "three"), "and the file shows");

    // Installing, listing and removing what a plugin brings.
    let (code, said) = cli("enable fake", "y\n");
    assert!(code == 0 && said.contains("a file") && said.contains("Installed in"), "{said}");
    assert!(cli("list", "").1.contains("own program installed"));
    assert!(!cli("enable fake", "").1.contains("Install?"), "it asks no more once it's there");
    assert_eq!(cli("disable fake", "").0, 0);
    assert!(!crate::plugins::home("fake").exists());
    // The settings offer it too, under the switch of a plugin that is on.
    assert_eq!(cli("enable fake --no-install", "").0, 0);
    ui.rt.update(|a, tx| a.open_settings(tx));
    ui.until("the offer", |a| a.missing.contains_key("fake"));
    ui.click("section:plugins");
    ui.click("install:plugins.fake");
    ui.until("it installs", |a| !a.missing.contains_key("fake"));
    assert!(crate::plugins::home("fake").join("tool").exists() && ui.rt.find("install:plugins.fake").is_none());
    ui.cmd('w');
    assert_eq!(cli("disable fake", "").0, 0);
    assert!(cli("enable ../x", "").0 == 1 && cli("disable ..", "").0 == 1 && cli("", "").1.contains("ina plugin list"));
    sh(&d, "rm *.fake");

    // A file made and renamed from the palette, then edited with find and replace.
    ui.rt.update(|a, tx| a.open_naming(crate::palette::Naming::File, "made/", tx));
    ui.frame();
    ui.rt.paste("new.txt");
    ui.key(Key::Enter, Mods::default());
    ui.until("the new file opens", |a| rel(a) == Some("made/new.txt"));
    ui.rt.update(|a, tx| a.open_naming(crate::palette::Naming::Rename("made".into()), "made", tx));
    ui.frame();
    ui.rt.paste("kept");
    ui.key(Key::Enter, Mods::default());
    ui.until("it moves, open", |a| rel(a) == Some("kept/new.txt") && d.join("kept/new.txt").is_file());
    ui.rt.update(|a, tx| a.paste_code("one two one", tx));
    ui.rt.update(|a, tx| a.open_replace(tx));
    ui.frame();
    ui.rt.paste("one");
    ui.frame();
    ui.click("replace-input");
    ui.rt.paste("1");
    ui.click("replace-one");
    ui.click("replace-all");
    assert_eq!(&*ui.rt.state.doc().unwrap().content.as_ref().unwrap().text, "1 two 1");
    ui.rt.update(|a, tx| a.close_find(tx));
    sh(&d, "rm -r kept");

    if server.is_some() {
        assert_eq!(cli("enable typescript --no-install", "").0, 0);
        ui.click("tab-files");
        ui.click("src/a.ts");
        ui.until("the server", |a| rel(a) == Some("src/a.ts") && ready(a, "typescript"));
        sh(&d, "printf 'export const a: number = \"x\";\\nexport const b = a;\\n' > src/a.ts");
        ui.until("the error", |a| a.doc().is_some_and(|d| d.diagnostics.iter().any(|x| x.error && x.line == 0 && x.message.contains("not assignable"))));
        sh(&d, "printf 'export const a: number = 1;\\nexport const b = a;\\n' > src/a.ts");
        ui.until("the error goes", |a| a.doc().is_some_and(|d| d.diagnostics.is_empty()));
        let line = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some("export const b = a;")).unwrap();
        ui.rt.pointer_move(line.rect[0] + 106.0, line.rect[1] + 8.0);
        ui.until("hover", |a| a.hover.as_ref().and_then(|h| h.text.as_ref()).is_some_and(|t| t.contains("const b: number")));
        for _ in 0..30 {
            ui.frame();
        }
        assert!(ui.rt.find("hover-card").is_some(), "the card stays while the pointer does");
    }
    if server.is_some() {
        // The definition of what is clicked with ⌘, in another file; its references; its symbols.
        sh(&d, "printf 'import { a } from \"./a\";\n\nexport function use(): number {\n  return a;\n}\n' > src/c.ts");
        ui.until("the new file", |a| a.ws().unwrap().files.contains("src/c.ts"));
        ui.click("src/c.ts");
        ui.until("the new file", |a| rel(a) == Some("src/c.ts"));
        for _ in 0..40 {
            ui.frame();
        }
        ui.rt.state.ask(Ask::Definition, 3, 9);
        ui.until("the definition", |a| rel(a) == Some("src/a.ts") && a.doc().unwrap().marked == Some(0));
        ui.rt.state.ask(Ask::References, 0, 13);
        ui.until("the references", |a| !a.search.busy && a.search.title == "References to a" && a.search.results.len() == 4);
        assert!(ui.rt.state.search.results.iter().all(|f| &f.text[f.at..f.at + 1] == "a"));
        ui.cmd_shift('o');
        ui.until("the symbols", |a| a.palette.as_ref().and_then(|p| p.symbols.as_ref()).is_some_and(|s| s.iter().map(|s| &*s.name).collect::<Vec<_>>() == ["a", "b"]));
        ui.key(Key::Escape, Mods::default());
    }

    // A second project, dragged by its name above the first, goes there with its worktree and stays there.
    let two = repo("e2e-two");
    ui.rt.state.dropped(std::slice::from_ref(&two));
    ui.until("the second project", |a| a.spaces.iter().map(|w| &w.tree.main).collect::<std::collections::HashSet<_>>().len() == 2);
    let (first, second) = (ui.rt.state.spaces[0].tree.main.clone(), ui.rt.state.spaces.last().unwrap().tree.main.clone());
    let (x, y) = ui.rt.find(&format!("project:{}", second.display())).unwrap();
    ui.rt.pointer_down(x, y);
    for dy in [-10.0, -60.0, -120.0] {
        ui.rt.pointer_move(x, y + dy);
        ui.frame();
    }
    assert!(ui.rt.state.lift.is_some(), "a drag past the slop lifts the project");
    ui.rt.pointer_up(x, y - 120.0);
    ui.frame();
    let a = &ui.rt.state;
    assert_eq!((&a.spaces[0].tree.main, &a.spaces.last().unwrap().tree.main), (&second, &first));
    assert_eq!(a.saved.projects.iter().position(|p| *p == second), Some(0), "{:?}", a.saved.projects);
    assert!(a.lift.is_none() && !a.saved.folded.contains(&second), "a drag doesn't fold it");

    // Folded, its worktree gives up ⌘1 to the next one shown.
    ui.pass(60);
    ui.click(&format!("project:{}", second.display()));
    assert!(ui.rt.state.saved.folded.contains(&second));
    ui.cmd('1');
    assert_eq!(ui.rt.state.ws().map(|w| &w.tree.main), Some(&first));
    ui.click(&format!("project:{}", second.display()));
    ui.rt.state.close_project(&second);
    let root = ui.rt.state.ws().unwrap().root().clone();
    let remote = cfg.join("origin.git");
    assert!(crate::git::git(&root).args(["init", "--bare"]).arg(&remote).status().unwrap().success());
    assert!(crate::git::git(&root).args(["remote", "add", "origin"]).arg(&remote).status().unwrap().success());
    sh(&root, "echo staged > commit-me; git add commit-me; echo unstaged >> commit-me");
    ui.click("tab-changes");
    ui.until("the staged file", |a| a.ws().unwrap().changes.staged.contains_key("commit-me"));
    ui.click("commit-message");
    ui.rt.paste("Commit from Ina");
    ui.frame();
    ui.click("commit-staged");
    ui.until("the staged commit", |a| a.ws().unwrap().commits.first().is_some_and(|c| c.subject == "Commit from Ina"));
    assert!(ui.rt.state.ws().unwrap().commit_message.text.is_empty());
    sh(&root, r#"test "$(git show HEAD:commit-me)" = staged; test -n "$(git diff -- commit-me)""#);
    ui.click("push-origin");
    ui.until("the origin tracking branch", |a| a.ws().unwrap().changes.upstream.is_some());
    sh(&root, r#"test "$(git rev-parse HEAD)" = "$(git ls-remote origin 'refs/heads/*' | cut -f1)""#);
    ui.click("pull-origin");
    ui.until("the pull", |a| a.note.as_ref().is_some_and(|(n, _)| n == "Pull complete"));

    drop(ui);
    for p in [d, other, cfg, two] {
        std::fs::remove_dir_all(p).unwrap();
    }
}

#[repr(C)]
#[derive(Default)]
struct Malloc {
    blocks: u32,
    used: usize,
    most: usize,
    held: usize,
}

unsafe extern "C" {
    fn malloc_zone_statistics(zone: *const std::ffi::c_void, out: *mut Malloc);
}

/// What the heap holds, in KB, as the same things are done over and over, seen each time from the
/// same place. Run alone: `cargo test --release soak -- --ignored --nocapture`.
#[test]
#[ignore = "slow, and measures the whole process"]
fn soak() {
    let d = repo("soak");
    let (other, cfg) = (d.with_extension("other"), d.with_extension("cfg"));
    sh(&d, &format!("mkdir src; for i in 1 2 3 4 5 6; do seq 1 800 | sed \"s/.*/export const v&_$i = (a: number) => a + & * $i;/\" > src/f$i.ts; done
        git add -A; git commit -qm x; git worktree add -q -b feat '{}'; echo 'export const changed = 1;' >> src/f1.ts", other.display()));
    std::fs::create_dir_all(&cfg).unwrap();
    let mut ui = start(&d, &cfg);
    ui.until("the worktrees", |a| a.spaces.len() == 2 && a.ws().is_some_and(|w| w.listed));
    let mut seen = Vec::new();
    for cycle in 0..300 {
        let file = format!("src/f{}.ts", cycle % 6 + 1);
        ui.cmd('2');
        ui.until("there", |a| a.active == 1 && a.ws().is_some_and(|w| w.listed && !w.scanning));
        ui.cmd('1');
        ui.until("back", |a| a.active == 0 && a.ws().is_some_and(|w| !w.scanning));
        ui.cmd('p');
        ui.until("the files", |a| a.palette.as_ref().is_some_and(|p| p.files.is_some()));
        ui.rt.update(|a, tx| { a.close_palette(tx); });
        let f = file.clone();
        ui.rt.update(move |a, _| { a.go(&f, Some(400), false); });
        ui.until("the file", |a| rel(a) == Some(&*file) && a.doc().unwrap().reveal.is_none());
        ui.cmd('f');
        ui.rt.paste("v7");
        ui.until("the matches", |a| a.find.as_ref().is_some_and(|f| !f.hits.is_empty()));
        ui.rt.update(|a, tx| { a.close_find(tx); });
        ui.rt.update(|a, _| { a.search.edit = rune::TextEdit::new("changed"); a.search_now(); });
        ui.until("the search", |a| !a.search.busy);
        ui.cmd_shift('r');
        ui.until("the review", |a| a.shown_review().is_some_and(|r| r.diff.is_some()));
        ui.cmd('w');
        ui.rt.update(|a, _| { a.search.clear(); });
        while ui.rt.state.ws().is_some_and(|w| !w.docs.is_empty()) {
            ui.rt.update(|a, _| { a.close_doc(0); });
        }
        ui.frame();
        ui.frame();
        if cycle % 25 == 24 {
            let mut m = Malloc::default();
            // SAFETY: a null zone asks for all of them; `m` is the struct malloc.h declares.
            unsafe { malloc_zone_statistics(std::ptr::null(), &mut m) };
            seen.push(m.used / 1024);
            println!("{:4} cycles: {} KB in {} blocks", cycle + 1, m.used / 1024, m.blocks);
        }
    }
    drop(ui);
    for p in [d, other, cfg] {
        std::fs::remove_dir_all(p).unwrap();
    }
    // The first rounds fill caches; after them it must stay where it is.
    let (early, late) = (seen[seen.len() / 2], seen[seen.len() - 1]);
    assert!(late < early + early / 10, "{seen:?}");
}

#[test]
#[ignore = "a measurement"]
fn typing_speed() {
    for n in [300, 1_300, 10_000, 100_000] {
        let body: String = (0..n).map(|i| format!("    let value_{i} = compute({i}); // what it is\n")).collect();
        let mut doc = crate::doc::Doc::new(Path::new("/x"), "a.rs", false);
        let mut l = crate::doc::plain("");
        (l.note, l.lines, l.tokens) = (None, crate::doc::split(&body).into(), crate::doc::colour("a.rs", &body, None).0.into());
        let size = body.len();
        l.text = body.into();
        doc.take(l);
        doc.edit.head = size / 2;
        doc.edit.anchor = size / 2;
        let t = Instant::now();
        doc.insert("x", true);
        let first = t.elapsed();
        let t = Instant::now();
        for _ in 0..100 {
            doc.insert("x", true);
        }
        println!("{n} lines, {} KB: {:?} a key, {first:?} the first", size >> 10, t.elapsed() / 100);
        let t = Instant::now();
        for _ in 0..20 {
            let t: crate::offsets::Offsets<_> = crate::doc::tokens("a.rs", &doc.content.as_ref().unwrap().text).into();
            std::hint::black_box(t);
        }
        println!("    colouring {:?}", t.elapsed() / 20);
    }
}
