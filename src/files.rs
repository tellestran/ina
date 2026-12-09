//! Making, renaming and trashing files and folders in a worktree. Each runs off the UI thread.

use std::path::{Component, Path};

/// What was done, for the app to follow up on.
#[derive(Debug)]
pub enum Done {
    Made { rel: String, file: bool },
    Renamed { from: String, to: String },
    Trashed(String),
}

/// A name typed for something in the worktree: relative, with no way out of it.
pub fn checked(rel: &str) -> Result<String, String> {
    let rel = rel.trim().trim_end_matches('/');
    if rel.is_empty() {
        return Err("Type a name".into());
    }
    let p = Path::new(rel);
    if !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("“{rel}” isn't a name inside the project"));
    }
    Ok(rel.to_owned())
}

/// Makes an empty file or a folder at `rel`, and the folders it is in. Never over what is there.
pub fn make(root: &Path, rel: &str, file: bool) -> Result<Done, String> {
    let path = root.join(rel);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let made = if file { std::fs::OpenOptions::new().write(true).create_new(true).open(&path).map(drop) } else { std::fs::create_dir(&path) };
    made.map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { format!("{rel} is already there") } else { e.to_string() })?;
    Ok(Done::Made { rel: rel.to_owned(), file })
}

/// Renames `from` to `to`, unless something is at `to`.
pub fn rename(root: &Path, from: &str, to: &str) -> Result<Done, String> {
    let dest = root.join(to);
    if dest.symlink_metadata().is_ok() {
        return Err(format!("{to} is already there"));
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::rename(root.join(from), &dest).map_err(|e| e.to_string())?;
    Ok(Done::Renamed { from: from.to_owned(), to: to.to_owned() })
}

/// Moves `rel` to the Trash, where it can be put back from.
pub fn trash(root: &Path, rel: &str) -> Result<Done, String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let path = root.join(rel);
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())?;
    Ok(Done::Trashed(rel.to_owned()))
}

/// Whether `rel` is `dir` or inside it.
pub fn within(rel: &str, dir: &str) -> bool {
    rel == dir || rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn making_and_renaming() {
        let root = std::env::temp_dir().join(format!("ina-files-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert!(checked("../x").is_err() && checked("/x").is_err() && checked(" ").is_err());
        assert_eq!(checked("a/b.rs/").unwrap(), "a/b.rs");
        make(&root, "a/b.rs", true).unwrap();
        assert!(make(&root, "a/b.rs", true).unwrap_err().contains("already there"));
        make(&root, "c", false).unwrap();
        assert!(rename(&root, "a/b.rs", "c").is_err(), "nothing is renamed over");
        rename(&root, "a", "d/e").unwrap();
        assert!(root.join("d/e/b.rs").is_file() && !root.join("a").exists());
        assert!(within("d/e/b.rs", "d/e") && within("d", "d") && !within("de", "d"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
