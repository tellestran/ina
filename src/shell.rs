//! `ina` in a shell, as `code` is: a link on the PATH to the script inside Ina.app, which
//! `install.sh` also makes. Everything here touches the disk: call it off the UI thread.

use std::path::{Path, PathBuf};

/// Where the link goes and what it points at.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The script in Ina.app; none when Ina runs from elsewhere, as with `cargo run`.
    pub script: Option<PathBuf>,
    pub link: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// Ina isn't running from Ina.app, so there's nothing to link to.
    Unbundled,
    Missing,
    /// A link of Ina's is there.
    Installed,
    /// Something else is called `ina` there, and is left alone.
    Other,
}

/// The link's folder: `INA_BIN_DIR`, else `~/.local/bin`, as `install.sh` has it.
pub fn place() -> Place {
    let bin = std::env::var_os("INA_BIN_DIR").map(PathBuf::from)
        .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/bin"));
    let script = std::env::current_exe().ok()
        .and_then(|exe| Some(exe.canonicalize().ok()?.parent()?.parent()?.join("Resources/ina")))
        .filter(|s| ours(s) && s.is_file());
    Place { script, link: bin.join("ina") }
}

/// A path to Ina.app's script, whichever copy of Ina.app.
fn ours(target: &Path) -> bool {
    target.to_string_lossy().ends_with("/Ina.app/Contents/Resources/ina")
}

pub fn status(p: &Place) -> Status {
    match std::fs::read_link(&p.link) {
        Ok(target) if ours(&target) => Status::Installed,
        _ if std::fs::symlink_metadata(&p.link).is_ok() => Status::Other,
        _ if p.script.is_none() => Status::Unbundled,
        _ => Status::Missing,
    }
}

/// Links `ina` to this Ina.app's script, replacing a link to another copy but nothing else.
pub fn install(p: &Place) -> Result<(), String> {
    let Some(script) = &p.script else { return Err("Only Ina.app has the command. Install it with install.sh".into()) };
    if status(p) == Status::Other {
        return Err(format!("{} is something else, so it was left alone", p.link.display()));
    }
    let bin = p.link.parent().ok_or("There's no folder for the link")?;
    let tmp = bin.join(".ina.link");
    std::fs::create_dir_all(bin)
        .and_then(|()| match std::fs::remove_file(&tmp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        })
        .and_then(|()| std::os::unix::fs::symlink(script, &tmp))
        // In one step, so a shell never finds it gone.
        .and_then(|()| std::fs::rename(&tmp, &p.link))
        .map_err(|e| {
            std::fs::remove_file(&tmp).ok();
            format!("{}: {e}", p.link.display())
        })
}

/// Takes Ina's link away; anything else called `ina` stays.
pub fn remove(p: &Place) -> Result<(), String> {
    match status(p) {
        Status::Installed => std::fs::remove_file(&p.link).map_err(|e| format!("{}: {e}", p.link.display())),
        Status::Other => Err(format!("{} isn't Ina's, so it was left alone", p.link.display())),
        _ => Ok(()),
    }
}

/// Whether a new shell finds `bin` on its PATH. A login shell is asked, since an app opened from
/// the Dock doesn't have the PATH a terminal has.
pub fn on_path(bin: &Path) -> bool {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let out = std::process::Command::new(shell).args(["-ilc", "printf '\\n<ina-path>%s' \"$PATH\""])
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
    let Ok(out) = out else { return false };
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(path) = text.rsplit("<ina-path>").next() else { return false };
    path.trim().split(':').any(|d| Path::new(d) == bin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ina-shell-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(d.join("Ina.app/Contents/Resources")).unwrap();
        std::fs::write(d.join("Ina.app/Contents/Resources/ina"), "#!/bin/sh\n").unwrap();
        d
    }

    #[test]
    fn the_link_is_made_replaced_and_taken_away() {
        let d = folder("link");
        let script = d.join("Ina.app/Contents/Resources/ina");
        let p = Place { script: Some(script.clone()), link: d.join("bin/ina") };
        assert_eq!(status(&p), Status::Missing);
        install(&p).unwrap();
        assert_eq!((status(&p), std::fs::read_link(&p.link).unwrap()), (Status::Installed, script.clone()));
        // A link to another copy of Ina.app is Ina's, and is replaced.
        std::fs::remove_file(&p.link).unwrap();
        std::os::unix::fs::symlink("/Volumes/Ina/Ina.app/Contents/Resources/ina", &p.link).unwrap();
        assert_eq!(status(&p), Status::Installed);
        install(&p).unwrap();
        assert_eq!(std::fs::read_link(&p.link).unwrap(), script);
        assert!(!d.join("bin/.ina.link").exists());
        remove(&p).unwrap();
        assert_eq!(status(&p), Status::Missing);
        // Anything else called `ina` is left alone, even a link that goes nowhere.
        for other in [true, false] {
            if other { std::fs::write(&p.link, "mine").unwrap() } else { std::os::unix::fs::symlink("/nowhere", &p.link).unwrap() }
            assert_eq!(status(&p), Status::Other);
            assert!(install(&p).is_err() && remove(&p).is_err());
            assert!(std::fs::symlink_metadata(&p.link).is_ok());
            std::fs::remove_file(&p.link).unwrap();
        }
        // Run from elsewhere, there's nothing to link to.
        let dev = Place { script: None, link: p.link.clone() };
        assert_eq!(status(&dev), Status::Unbundled);
        assert!(install(&dev).is_err() && !p.link.exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
