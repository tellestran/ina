//! The way into a terminal's worker: commands on a channel, and a wake for a worker that sleeps
//! on something else (the persistent PTY's socket) rather than on the channel.

use std::sync::mpsc::Sender;

use crate::pty::WorkerCmd;

#[derive(Clone)]
pub(crate) struct Inbox {
    tx: Sender<WorkerCmd>,
}

impl Inbox {
    pub(crate) fn channel(tx: Sender<WorkerCmd>) -> Inbox {
        Inbox { tx }
    }

    pub(crate) fn send(&self, cmd: WorkerCmd) -> bool {
        self.tx.send(cmd).is_ok()
    }

    /// Wakes the worker with nothing to do but look again (the UI read its snapshot).
    pub(crate) fn nudge(&self) {
        self.tx.send(WorkerCmd::Nudge).ok();
    }
}
