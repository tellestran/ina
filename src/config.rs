//! Where Ina keeps its files, and `state.json`, what it remembers between runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Saved {
    pub projects: Vec<PathBuf>,
    pub active: Option<PathBuf>,
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub panel: bool,
    pub panel_height: f32,
    /// The most the projects and worktrees above the sidebar's tabs may take.
    pub worktrees_height: f32,
    /// Projects whose worktrees are folded away in the sidebar.
    pub folded: Vec<PathBuf>,
    /// The commits show under the changes.
    pub commits: bool,
    /// Where the window was, to open there again.
    pub window: Option<Frame>,
    /// The files open in each worktree, and which was looked at.
    pub open: BTreeMap<PathBuf, (Vec<String>, usize)>,
}

impl Default for Saved {
    fn default() -> Self {
        Saved { projects: Vec::new(), active: None, sidebar: true, sidebar_width: 260.0, panel: true, panel_height: 260.0, worktrees_height: 280.0, folded: Vec::new(), commits: true, window: None, open: BTreeMap::new() }
    }
}

/// A window's place on the desktop, in physical pixels, as Rune gives and takes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Frame {
    pub position: (i32, i32),
    pub size: (u32, u32),
    pub scale: f64,
    pub maximized: bool,
    pub full_screen: bool,
}

impl Frame {
    pub fn placement(self) -> rune::WindowPlacement {
        rune::WindowPlacement { position: self.position, content_size: self.size, scale: self.scale, maximized: self.maximized, full_screen: self.full_screen, ..Default::default() }
    }
}

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("INA_CONFIG_DIR") {
        return d.into();
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/ina")
}

pub fn load_state() -> Saved {
    std::fs::read_to_string(dir().join("state.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save_state(s: &Saved) {
    if let Err(e) = write(&dir().join("state.json"), s) {
        eprintln!("ina: {e}");
    }
}

fn write(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let json = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("tmp");
    path.parent().map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&tmp, json + "\n"))
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}
