//! Branch changes belong to one worktree. Save one tab at a time and only
//! proceed after the editor has accepted every write.
use std::path::PathBuf;

use rune::{El, row};
use rune_kit::Dialog;

use crate::{app::{App, Msg}, git, theme::Theme, ui};

pub struct Switch {
    root: PathBuf,
    branch: String,
    step: Step,
}

enum Step {
    Ask,
    Blocked,
    Saving { stash: bool, path: PathBuf },
    Running,
}

impl App {
    pub fn switch_branch(&mut self, branch: String) {
        let Some(w) = self.ws() else { return };
        if self.switching.is_some() || w.git_busy || w.changes.branch == branch { return }
        if w.docs.iter().any(|d| d.edit.saving) {
            return self.say("Wait for the current save to finish");
        }
        let dirty = w.docs.iter().any(|d| d.edit.dirty());
        self.switching = Some(Switch { root: w.root().clone(), branch, step: Step::Ask });
        if !dirty { self.continue_switch(false) }
    }

    fn continue_switch(&mut self, stash: bool) {
        let Some(mut request) = self.switching.take() else { return };
        let Some(w) = self.ws_mut().filter(|w| *w.root() == request.root && !w.git_busy) else {
            return self.say("Branch switch cancelled because the worktree changed or Git is busy");
        };
        if let Some(i) = w.docs.iter().position(|d| d.edit.dirty()) {
            let path = w.docs[i].path.clone();
            if !self.save_tab(i, false) {
                return self.say(format!("Could not save {}. Branch unchanged", path.display()));
            }
            request.step = Step::Saving { stash, path };
        } else {
            w.git_busy = true;
            request.step = Step::Running;
            let (root, branch) = (request.root.clone(), request.branch.clone());
            self.task(move || Msg::Switched(git::switch(&root, &branch, stash)));
        }
        self.switching = Some(request);
    }

    pub fn switch_after_save(&mut self, saved: &std::path::Path, ok: bool) {
        let Some(Switch { step: Step::Saving { stash, path }, .. }) = &self.switching else { return };
        if path != saved { return }
        if !ok {
            // Keep the editor's specific error, including any recovery path.
            self.switching = None;
        } else if self.ws().is_some_and(|w| w.docs.iter().any(|d| d.path == *path && d.edit.dirty())) {
            self.switching = None;
            self.say("The file changed while saving. Branch unchanged");
        } else {
            self.continue_switch(*stash);
        }
    }

    pub fn switched(&mut self, result: git::SwitchResult) {
        let Some(mut request) = self.switching.take() else { return };
        let Some(i) = self.spaces.iter().position(|w| *w.root() == request.root) else { return };
        self.spaces[i].git_busy = false;
        self.scan(i);
        if i == self.active {
            let files: Vec<_> = self.spaces[i].docs.iter().filter(|d| d.content.is_some() && !d.edit.dirty())
                .map(|d| d.rel.clone()).collect();
            for file in files { self.load(file); }
            self.load_reviews();
        }
        match result {
            git::SwitchResult::Blocked if i == self.active => {
                request.step = Step::Blocked;
                self.switching = Some(request);
            }
            git::SwitchResult::Blocked => self.say("Local changes prevented switching branches"),
            git::SwitchResult::Failed(e) => self.say(e),
            git::SwitchResult::Done(stashed) => {
                let note = if stashed { " · Changes saved in git stash" } else { "" };
                self.say(format!("Switched to {}{note}", request.branch));
            }
        }
    }
}

pub fn dialog(th: &Theme, request: &Switch, layers: &mut Vec<El>) {
    let (title, message) = match request.step {
        Step::Ask => (format!("Switch to {}?", request.branch),
            "Save all edited tabs in this worktree and carry changes over, or save and stash staged, unstaged and untracked files. Stashed changes stay in Git."),
        Step::Blocked => ("Local changes would be overwritten".into(),
            "Git stopped the switch. Stash staged, unstaged and untracked files in this worktree before switching? The stash won’t be applied automatically."),
        Step::Saving { .. } => ("Saving edited tabs…".into(), "Waiting for all files to save before switching branches."),
        Step::Running => (format!("Switching to {}…", request.branch), "Waiting for Git to finish."),
    };
    let busy = matches!(request.step, Step::Saving { .. } | Step::Running);
    let mut dialog = Dialog::new("switch-dialog", title).open(true).width(480.0).fit()
        .description(message).close_disabled(busy).on_close(|a: &mut App| a.switching = None);
    if !busy {
        let mut actions = row().justify_end().gap(ui::M).px(ui::XL).pb(ui::XL)
            .child(ui::action(th, "switch-cancel", "Cancel", |a, _| a.switching = None).focusable(true));
        if matches!(request.step, Step::Ask) {
            actions = actions.child(ui::action(th, "switch-save", "Save & Switch", |a, _| a.continue_switch(false)).focusable(true));
        }
        dialog = dialog.child(actions.child(ui::action(th, "switch-stash", "Stash & Switch", |a, _| a.continue_switch(true)).focusable(true)));
    }
    dialog.build(&th.kit, layers);
}
