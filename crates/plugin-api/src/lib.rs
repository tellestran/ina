//! The connector between Ina and its plugins.
//!
//! A [`Plugin`] adds things to a [`Registry`], each as a *kind*: a trait. Ina asks the registry for
//! everything of a kind. [`LanguageServer`] and [`Tool`] are the kinds so far; a new one is a new
//! trait, and changes neither [`Plugin`], [`Registry`] nor any plugin already written.

pub mod tools;

use std::any::{Any, TypeId};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub trait Plugin: Send + Sync {
    /// Short and unique: what `ina plugin enable` takes.
    fn name(&self) -> &'static str;
    /// What the settings call it: "TypeScript".
    fn title(&self) -> &'static str;
    /// What it adds, shown before it is turned on. The core says none of it.
    fn description(&self) -> &'static str;
    /// Adds what the plugin has. Runs on the UI thread: no files, no processes.
    fn register(&self, r: &mut Registry);
}

/// What the plugins that are on have added, by kind.
#[derive(Default)]
pub struct Registry {
    plugin: &'static str,
    entries: Vec<(&'static str, TypeId, Box<dyn Any + Send + Sync>)>,
}

impl Registry {
    pub fn load<'a>(plugins: impl IntoIterator<Item = &'a dyn Plugin>) -> Registry {
        let mut r = Registry::default();
        for p in plugins {
            r.plugin = p.name();
            p.register(&mut r);
        }
        r
    }

    /// `K` is the kind: `r.add::<dyn LanguageServer>(Arc::new(MyServer))`.
    pub fn add<K: ?Sized + Send + Sync + 'static>(&mut self, item: Arc<K>) {
        self.entries.push((self.plugin, TypeId::of::<K>(), Box::new(item)));
    }

    /// Everything of kind `K`, with the name of the plugin it came from.
    pub fn all<K: ?Sized + Send + Sync + 'static>(&self) -> impl Iterator<Item = (&'static str, Arc<K>)> + '_ {
        self.entries.iter().filter(|e| e.1 == TypeId::of::<K>()).filter_map(|e| Some((e.0, e.2.downcast_ref::<Arc<K>>()?.clone())))
    }
}

/// Where a plugin is asked to work.
#[derive(Clone, Debug)]
pub struct Project {
    /// The worktree.
    pub root: PathBuf,
    /// The file that was opened, inside it.
    pub file: PathBuf,
    /// Whether programs that are part of the project may run.
    pub trusted: bool,
    /// The plugin's own folder, for what its [`Tool`] installs.
    pub home: PathBuf,
}

impl Project {
    /// The folders from the file's up to the worktree's root.
    pub fn folders(&self) -> impl Iterator<Item = &Path> {
        self.file.ancestors().skip(1).take_while(|d| d.starts_with(&self.root))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// What the status bar calls it: "typescript 7.0.2".
    pub label: String,
}

/// Kind: a program that speaks the Language Server Protocol over stdio.
pub trait LanguageServer: Send + Sync {
    /// Unique among language servers.
    fn name(&self) -> &'static str;
    /// The LSP language id of a file this server is for. Called often: look at the name only.
    fn language(&self, file: &Path) -> Option<&'static str>;
    /// Whether the server should hear that this file changed on disk.
    fn watches(&self, file: &Path) -> bool {
        self.language(file).is_some()
    }
    /// The program to run, or why there is none, in words for the status bar. Runs on a thread of
    /// its own, once per worktree.
    fn find(&self, project: &Project) -> Result<Launch, String>;
}

/// Kind: something a plugin can install for itself, when the user asks.
pub trait Tool: Send + Sync {
    /// What installing does, with where from and how big: shown before asking.
    fn describe(&self) -> String;
    fn installed(&self, home: &Path) -> bool;
    /// Puts it in `home`, replacing what was there only once all went well.
    fn install(&self, home: &Path) -> Result<(), String>;
}
