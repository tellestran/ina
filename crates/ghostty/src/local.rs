//! A program on a local pseudo-terminal.
//!
//! Three threads: the emulator's worker (`pty.rs`), a reader, and a writer. The reader stops
//! while the worker has [`MAX_UNREAD`] bytes it hasn't parsed, so a flood of output slows the
//! program instead of growing memory. The writer is its own thread because a program that has
//! stopped reading blocks `write`, and the worker must keep draining its output meanwhile.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

use crate::inbox::Inbox;
use crate::pty::WorkerCmd;

const MAX_UNREAD: usize = 512 * 1024;

/// What to run. An empty `args` runs `shell` as a login shell.
#[derive(Clone, Debug)]
pub struct Program {
    pub shell: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

#[derive(Default)]
struct Flow {
    unread: Mutex<usize>,
    room: Condvar,
    closed: AtomicBool,
}

/// The worker's side of the PTY.
#[derive(Clone)]
pub(crate) struct Link {
    writer: Sender<Vec<u8>>,
    master: Arc<File>,
    flow: Arc<Flow>,
}

impl Link {
    pub(crate) fn write(&self, bytes: Vec<u8>) {
        self.writer.send(bytes).ok();
    }

    pub(crate) fn resize(&self, (cols, rows): (u16, u16)) {
        let size = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: `master` is an open PTY descriptor and `size` outlives the call.
        unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
    }

    pub(crate) fn consumed(&self, n: usize) {
        let mut unread = self.flow.unread.lock();
        *unread = unread.saturating_sub(n);
        self.flow.room.notify_one();
    }
}

/// Owns the running program: dropping it hangs up the program's whole process group.
pub struct Pty {
    link: Link,
    pid: i32,
    /// Set before the child is reaped, so a recycled pid is never signalled.
    reaped: Arc<Mutex<bool>>,
}

impl Pty {
    pub(crate) fn link(&self) -> Link {
        self.link.clone()
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Whether something other than the shell is in the foreground.
    pub fn busy(&self) -> bool {
        if *self.reaped.lock() {
            return false;
        }
        // SAFETY: `master` is an open PTY descriptor.
        let group = unsafe { libc::tcgetpgrp(self.link.master.as_raw_fd()) };
        group > 0 && group != self.pid
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let reaped = self.reaped.lock();
        if !*reaped {
            // SAFETY: plain syscalls; the child isn't reaped while the lock is held, so `pid`
            // (its session and group leader) is still ours.
            unsafe {
                let foreground = libc::tcgetpgrp(self.link.master.as_raw_fd());
                if foreground > 0 && foreground != self.pid {
                    libc::kill(-foreground, libc::SIGHUP);
                }
                libc::kill(-self.pid, libc::SIGHUP);
            }
        }
        drop(reaped);
        self.link.flow.closed.store(true, Ordering::Release);
        let _unread = self.link.flow.unread.lock();
        self.link.flow.room.notify_all();
    }
}

fn set_cloexec(fd: i32) {
    // SAFETY: plain fcntl on a descriptor we own.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
}

pub(crate) fn spawn(program: &Program, (cols, rows): (u16, u16), inbox: Inbox) -> Result<Pty, String> {
    let (mut master, mut slave) = (-1, -1);
    let mut size = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: every pointer is valid for the call; null name and termios ask for defaults.
    if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) } != 0 {
        return Err(format!("openpty: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: openpty returned two fresh descriptors nothing else owns.
    let (master, slave) = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    set_cloexec(master.as_raw_fd());
    set_cloexec(slave.as_raw_fd());
    let dup = |fd: &OwnedFd| fd.try_clone().map(Stdio::from).map_err(|e| e.to_string());

    let mut cmd = Command::new(&program.shell);
    if program.args.is_empty() {
        let name = program.shell.file_name().map_or_else(|| "sh".into(), |n| n.to_string_lossy().into_owned());
        cmd.arg0(format!("-{name}"));
    } else {
        cmd.args(&program.args);
    }
    cmd.current_dir(&program.cwd)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "ina")
        .env_remove("TERM_PROGRAM_VERSION")
        .envs(program.env.iter().cloned())
        .stdin(dup(&slave)?)
        .stdout(dup(&slave)?)
        .stderr(dup(&slave)?);
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            for sig in [libc::SIGCHLD, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGPIPE] {
                libc::signal(sig, libc::SIG_DFL);
            }
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", program.shell.display()))?;
    drop(cmd);
    drop(slave);

    let pid = child.id() as i32;
    let master = Arc::new(master);
    let flow = Arc::new(Flow::default());
    let reaped = Arc::new(Mutex::new(false));
    let (writer, to_write) = mpsc::channel::<Vec<u8>>();

    let out = master.clone();
    std::thread::Builder::new().name("pty-write".into()).spawn(move || {
        while let Ok(bytes) = to_write.recv() {
            if (&*out).write_all(&bytes).is_err() {
                break;
            }
        }
    }).map_err(|e| e.to_string())?;

    let (input, read_flow, read_inbox) = (master.clone(), flow.clone(), inbox.clone());
    std::thread::Builder::new().name("pty-read".into()).spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match (&*input).read(&mut buf) {
                Ok(0) => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
                Ok(n) => {
                    let mut unread = read_flow.unread.lock();
                    while *unread > MAX_UNREAD && !read_flow.closed.load(Ordering::Acquire) {
                        read_flow.room.wait(&mut unread);
                    }
                    *unread += n;
                    drop(unread);
                    if read_flow.closed.load(Ordering::Acquire) || !read_inbox.send(WorkerCmd::Output(buf[..n].to_vec())) {
                        break;
                    }
                }
            }
        }
    }).map_err(|e| e.to_string())?;

    let wait_reaped = reaped.clone();
    std::thread::Builder::new().name("pty-wait".into()).spawn(move || {
        // Wait without reaping first, so the pid stays ours until `reaped` says otherwise.
        // SAFETY: a zeroed siginfo_t is a valid out-parameter.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            while libc::waitid(libc::P_PID, pid as _, &mut info, libc::WEXITED | libc::WNOWAIT) < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {}
        }
        let mut done = wait_reaped.lock();
        let status = child.wait();
        *done = true;
        drop(done);
        let code = status.ok().map(|s| s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0)) as u32);
        inbox.send(WorkerCmd::Exit(code));
    }).map_err(|e| e.to_string())?;

    Ok(Pty { link: Link { writer, master, flow }, pid, reaped })
}
