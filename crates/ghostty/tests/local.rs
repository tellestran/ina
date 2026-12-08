use std::sync::Arc;
use std::time::{Duration, Instant};

use ghostty::local::{Program, Pty};
use ghostty::{GhosttyKey, KeyInput, SessionStatus, TerminalConfig, TerminalSession};

fn run(script: &str) -> (TerminalSession, Pty) {
    let args = if script.is_empty() { vec!["-i".into()] } else { vec!["-c".into(), script.into()] };
    let p = Program { shell: "/bin/sh".into(), args, cwd: "/tmp".into(), env: vec![("PS1".into(), "ready> ".into())] };
    TerminalSession::spawn_local(TerminalConfig::default(), &p, Arc::new(|| {})).unwrap()
}

#[track_caller]
fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn types_resizes_and_exits() {
    let (s, _p) = run("");
    until("prompt", || s.snapshot().viewport_text().contains("ready>"));
    s.write_bytes("echo a$((40+2))b");
    s.send_key(KeyInput::press(GhosttyKey::Enter));
    until("echo", || s.snapshot().viewport_text().contains("a42b"));
    s.resize(101, 33, 8, 18);
    s.write_bytes("stty size\r");
    until("size", || s.snapshot().viewport_text().contains("33 101"));
    s.write_bytes("exit 7\r");
    until("exit", || s.status() == SessionStatus::Exited { code: Some(7) });
}

#[test]
fn a_flood_arrives_whole_and_in_order() {
    let (s, _p) = run("seq 1 400000; echo fin");
    until("the end", || s.snapshot().viewport_text().contains("400000\nfin"));
}

#[test]
fn unread_input_does_not_block_output() {
    let (s, _p) = run("stty raw -echo; echo up; sleep 1; seq 1 50000; echo fin; sleep 30");
    until("start", || s.snapshot().viewport_text().contains("up"));
    s.write_bytes(vec![b'x'; 4 << 20]);
    until("output", || s.snapshot().viewport_text().contains("fin"));
}

#[test]
fn closing_ends_the_shell_and_its_job() {
    let (s, p) = run("");
    until("prompt", || s.snapshot().viewport_text().contains("ready>"));
    s.write_bytes("sh -c 'echo job=$$.; sleep 100; :'\r");
    let mut job = 0;
    until("job", || {
        let t = s.snapshot().viewport_text();
        job = t.lines().find_map(|l| l.strip_prefix("job=")?.strip_suffix('.')?.parse().ok()).unwrap_or(0);
        job > 0 && p.busy()
    });
    let pid = p.pid();
    drop(s);
    drop(p);
    until("both gone", || !alive(pid) && !alive(job));
}
