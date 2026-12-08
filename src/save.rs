//! Stage saves alongside the document. On macOS an atomic name exchange also
//! gives us the actual displaced file, even if another writer wins the last race.

use std::ffi::CString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disk {
    Missing,
    File {
        dev: u64,
        ino: u64,
        size: u64,
        modified: (i64, i64),
        mode: u32,
    },
}

impl Disk {
    fn file(m: &Metadata) -> Self {
        Self::File {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            mode: m.mode(),
        }
    }

    fn at(path: &Path) -> io::Result<Self> {
        match fs::symlink_metadata(path) {
            Ok(m) => Ok(Self::file(&m)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::Missing),
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug)]
pub enum SaveError {
    Conflict(Disk),
    Io(io::Error),
}

impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Some(path) means the save succeeded and a concurrent writer's file was retained.
pub type SaveResult = Result<Option<PathBuf>, SaveError>;

/// Follow a final symlink even when its target has been deleted.
fn target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_owned();
    for _ in 0..40 {
        let parent = path
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .canonicalize()?;
        path = parent.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        match fs::read_link(&path) {
            Ok(link) => path = parent.join(link),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
                ) =>
            {
                return Ok(path);
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::from_raw_os_error(libc::ELOOP))
}

fn publish_name(from: &Path, to: &Path, exchange: bool) -> io::Result<()> {
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both strings live through the call and are NUL-terminated.
    #[cfg(target_os = "macos")]
    let result = unsafe {
        libc::renamex_np(
            from.as_ptr(),
            to.as_ptr(),
            if exchange {
                libc::RENAME_SWAP
            } else {
                libc::RENAME_EXCL
            },
        )
    };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            if exchange {
                libc::RENAME_EXCHANGE
            } else {
                libc::RENAME_NOREPLACE
            },
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn open_regular(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

fn matches_text(file: &File, base: &str) -> io::Result<bool> {
    let m = file.metadata()?;
    if !m.is_file() || m.len() != base.len() as u64 {
        return Ok(false);
    }
    let mut expected = base.as_bytes();
    let mut reader = BufReader::new(file);
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(expected.is_empty());
        }
        let Some(rest) = expected.strip_prefix(chunk) else {
            return Ok(false);
        };
        expected = rest;
        let n = chunk.len();
        reader.consume(n);
    }
}

struct Staged {
    path: PathBuf,
    remove: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.remove {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Staged {
    fn new(dest: &Path) -> io::Result<(Self, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dest.with_file_name(format!(".ina-save-{}-{id}.tmp", std::process::id()));
            if path == dest {
                continue;
            }
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(f) => return Ok((Self { path, remove: true }, f)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn publish(self, dest: &Path, expected: Disk, base: Option<&str>) -> SaveResult {
        let current = Disk::at(dest)?;
        if current != expected {
            return Err(SaveError::Conflict(current));
        }
        self.commit(dest, expected, base)
    }

    // The destination can still change between the final check and this call.
    fn commit(mut self, dest: &Path, expected: Disk, base: Option<&str>) -> SaveResult {
        if let Err(e) = publish_name(&self.path, dest, expected != Disk::Missing) {
            let now = Disk::at(dest)?;
            return if now != expected {
                Err(SaveError::Conflict(now))
            } else {
                Err(e.into())
            };
        }
        // From here this name is absent or belongs to the displaced writer.
        self.remove = false;
        if expected != Disk::Missing {
            let same = Disk::at(&self.path).ok() == Some(expected)
                && base.is_none_or(|text| {
                    open_regular(&self.path)
                        .and_then(|f| matches_text(&f, text))
                        .unwrap_or(false)
                });
            if !same {
                let mut name = dest.as_os_str().to_owned();
                name.push(".ina-recovered");
                let recovery = PathBuf::from(name);
                return if publish_name(&self.path, &recovery, false).is_ok() {
                    Ok(Some(recovery))
                } else {
                    Ok(Some(self.path.clone()))
                };
            }
            self.remove = true;
        }
        Ok(None)
    }
}

pub fn write(path: &Path, text: &str, base: &str, confirmed: Option<Disk>) -> SaveResult {
    let dest = target(path)?;
    let disk = Disk::at(&dest)?;
    if confirmed.is_some_and(|version| version != disk) {
        return Err(SaveError::Conflict(disk));
    }
    let permissions = match disk {
        Disk::Missing if confirmed.is_none() => return Err(SaveError::Conflict(disk)),
        Disk::Missing => None,
        Disk::File { .. } => {
            let old = match open_regular(&dest) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Err(SaveError::Conflict(Disk::Missing));
                }
                Err(e) => return Err(e.into()),
            };
            let m = old.metadata()?;
            if !m.is_file() || m.permissions().readonly() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the file is read-only or not a regular file",
                )
                .into());
            }
            if Disk::file(&m) != disk {
                return Err(SaveError::Conflict(Disk::at(&dest)?));
            }
            if confirmed.is_none() && !matches_text(&old, base)? {
                return Err(SaveError::Conflict(Disk::at(&dest)?));
            }
            Some(m.permissions())
        }
    };
    let (stage, mut file) = Staged::new(&dest)?;
    file.write_all(text.as_bytes())?;
    if let Some(perms) = permissions {
        file.set_permissions(perms)?;
    }
    file.sync_all()?;
    if target(path)? != dest {
        return Err(io::Error::other("the link target changed during the save").into());
    }
    stage.publish(&dest, disk, confirmed.is_none().then_some(base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_writes_and_confirmed_recreation() {
        let dir = std::env::temp_dir().join(format!("ina-save-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let dest = dir.join("document");
        let link = dir.join("link");
        std::os::unix::fs::symlink("document", &link).unwrap();
        assert!(matches!(
            write(&link, "mine", "old", None),
            Err(SaveError::Conflict(Disk::Missing))
        ));
        write(&link, "mine", "old", Some(Disk::Missing)).unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(&dest).unwrap(), b"mine");

        let observed = Disk::at(&dest).unwrap();
        let (stage, mut file) = Staged::new(&dest).unwrap();
        file.write_all(b"edited").unwrap();
        fs::write(&dest, "external edit").unwrap();
        assert!(matches!(
            stage.publish(&dest, observed, Some("mine")),
            Err(SaveError::Conflict(_))
        ));
        assert!(matches!(
            write(&dest, "mine", "old", Some(observed)),
            Err(SaveError::Conflict(_))
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"external edit");

        // A replacement after the final check is discovered in the displaced file.
        let (stage, mut file) = Staged::new(&dest).unwrap();
        file.write_all(b"edited").unwrap();
        let recovery = stage
            .commit(&dest, observed, Some("mine"))
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(recovery).unwrap(), b"external edit");
        assert_eq!(fs::read(&dest).unwrap(), b"edited");

        let (stage, _) = Staged::new(&dest).unwrap();
        assert!(matches!(
            stage.commit(&dest, Disk::Missing, None),
            Err(SaveError::Conflict(_))
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"edited");
        fs::remove_dir_all(dir).unwrap();
    }
}
