//! What plugins share: finding programs and installing them.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use sha2::{Digest, Sha512};

/// The user's PATH. An app opened from Finder is given almost none of it, so there it is asked of
/// the login shell, once: call this off the UI thread.
pub fn path() -> OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let own = std::env::var_os("PATH").unwrap_or_default();
        // launchd starts what Finder and the Dock open.
        // SAFETY: getppid can't fail and has no preconditions.
        if unsafe { libc::getppid() } != 1 {
            return own;
        }
        let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into());
        shell_path(&shell).unwrap_or(own)
    }).clone()
}

/// What PATH an interactive login shell ends up with, whatever else it prints on the way.
fn shell_path(shell: &OsStr) -> Option<OsString> {
    let mut child = Command::new(shell).args(["-l", "-i", "-c", "printf '<ina>%s</ina>' \"$PATH\""])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut text, mut buf) = (Vec::new(), [0; 4096]);
        while let Ok(n @ 1..) = out.read(&mut buf) {
            text.extend_from_slice(&buf[..n]);
            // Something the shell left running may hold the pipe open.
            if text.ends_with(b"</ina>") {
                break;
            }
        }
        tx.send(text).ok();
    });
    let text = rx.recv_timeout(Duration::from_secs(5)).ok();
    child.kill().ok();
    child.wait().ok();
    let text = String::from_utf8(text?).ok()?;
    let path = text.rsplit_once("<ina>")?.1.strip_suffix("</ina>")?;
    (!path.is_empty()).then(|| path.into())
}

/// `name` on PATH.
pub fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&path()).filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Empties a folder beside `dest`, lets `fill` fill it, and puts it in `dest`'s place. When `fill`
/// fails, `dest` is as it was.
pub fn replace(dest: &Path, fill: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", dest.display());
    let parent = dest.parent().ok_or("no parent folder")?;
    let name = dest.file_name().ok_or("no folder name")?.to_string_lossy().into_owned();
    let (staged, old) = (parent.join(format!(".{name}.new")), parent.join(format!(".{name}.old")));
    remove(&staged)?;
    remove(&old)?;
    std::fs::create_dir_all(&staged).map_err(err)?;
    if let Err(e) = fill(&staged) {
        remove(&staged).ok();
        return Err(e);
    }
    let had = dest.exists();
    if had {
        std::fs::rename(dest, &old).map_err(err)?;
    }
    if let Err(e) = std::fs::rename(&staged, dest) {
        if had {
            std::fs::rename(&old, dest).ok();
        }
        remove(&staged).ok();
        return Err(err(e));
    }
    remove(&old)
}

/// Removes a folder, read-only contents and all. It not being there is fine.
pub fn remove(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", dir.display())),
        _ => Ok(()),
    }
}

pub fn run(cmd: &mut Command) -> Result<(), String> {
    let what = cmd.get_program().to_string_lossy().into_owned();
    let status = cmd.stdin(Stdio::null()).status().map_err(|e| format!("{what}: {e}"))?;
    status.success().then_some(()).ok_or_else(|| format!("{what} failed ({status})"))
}

/// Downloads a .tar.gz and unpacks it into `dest`, if its hash is the one given.
pub fn fetch_tar(url: &str, sha512: &str, max_bytes: u64, dest: &Path) -> Result<(), String> {
    let file = dest.join(".download");
    // file:// is for tests.
    run(Command::new("/usr/bin/curl").args(["-fsSL", "--proto", "=https,file", "--proto-redir", "=https", "--max-time", "600"])
        .args(["--max-filesize", &max_bytes.to_string(), "-o"]).arg(&file).arg(url))?;
    let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
    let got: String = Sha512::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if got != sha512 {
        return Err(format!("{url} isn't the file expected: its hash differs. Nothing was installed"));
    }
    run(Command::new("/usr/bin/tar").arg("-xzf").arg(&file).arg("-C").arg(dest))?;
    std::fs::remove_file(&file).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ina-tools-{name}-{}", std::process::id()));
        remove(&d).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_shells_path_is_found_among_what_it_prints() {
        assert!(shell_path(OsStr::new("/bin/zsh")).unwrap().to_string_lossy().contains("/usr/bin"));
        assert_eq!(shell_path(OsStr::new("/usr/bin/false")), None);
    }

    #[test]
    fn a_failed_install_leaves_the_old_one() {
        let d = tmp("replace");
        let dest = d.join("home");
        replace(&dest, |s| std::fs::write(s.join("v"), "1").map_err(|e| e.to_string())).unwrap();
        assert!(replace(&dest, |s| { std::fs::write(s.join("v"), "2").unwrap(); Err("no".into()) }).is_err());
        assert_eq!(std::fs::read_to_string(dest.join("v")).unwrap(), "1");
        replace(&dest, |s| std::fs::write(s.join("w"), "3").map_err(|e| e.to_string())).unwrap();
        assert!(!dest.join("v").exists(), "nothing of the old one is left");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        remove(&d).unwrap();
    }

    #[test]
    fn a_download_must_have_its_hash() {
        let d = tmp("fetch");
        std::fs::write(d.join("f"), "hi").unwrap();
        run(Command::new("/usr/bin/tar").arg("-czf").arg(d.join("a.tgz")).arg("-C").arg(&d).arg("f")).unwrap();
        let url = format!("file://{}", d.join("a.tgz").display());
        let hash: String = Sha512::digest(std::fs::read(d.join("a.tgz")).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
        let dest = d.join("home");
        assert!(replace(&dest, |s| fetch_tar(&url, &"0".repeat(128), 1 << 20, s)).unwrap_err().contains("hash differs"));
        assert!(!dest.exists());
        replace(&dest, |s| fetch_tar(&url, &hash, 1 << 20, s)).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("f")).unwrap(), "hi");
        assert!(replace(&dest, |s| fetch_tar("http://127.0.0.1:1/x", &hash, 1, s)).is_err(), "only https");
        remove(&d).unwrap();
    }
}
