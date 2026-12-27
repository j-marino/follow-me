//! The file operations a store is built from.

use super::limits;
use anyhow::{bail, Context, Result};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Windows won't rename a file that something, such as a virus scanner, has
/// open for a moment.
const RENAME_TRIES: usize = if cfg!(windows) { 10 } else { 1 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum What {
    Folder,
    Template,
    /// A symlink or junction.
    Link,
    /// A file that isn't a template, which is left alone.
    Other,
}

pub(super) struct Child {
    /// What it's called in an id, so a template's has no `.toml`.
    pub name: String,
    pub file_name: String,
    pub path: PathBuf,
    pub what: What,
}

impl Child {
    fn new(entry: &fs::DirEntry) -> Child {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        // Doesn't follow links, and calls a junction a link.
        let kind = entry.file_type().ok();
        let stem = without_toml(&file_name);
        let what = match kind {
            Some(kind) if kind.is_symlink() => What::Link,
            Some(kind) if kind.is_dir() => What::Folder,
            _ if stem.is_some() => What::Template,
            _ => What::Other,
        };
        let name = match (what, stem) {
            (What::Template | What::Link, Some(stem)) => stem.to_string(),
            _ => file_name.clone(),
        };
        Child {
            name,
            path: entry.path(),
            file_name,
            what,
        }
    }
}

/// Without `.toml`, in any case.
pub(super) fn without_toml(file_name: &str) -> Option<&str> {
    let at = file_name.len().checked_sub(".toml".len())?;
    let extension = file_name.get(at..)?;
    extension
        .eq_ignore_ascii_case(".toml")
        .then(|| &file_name[..at])
}

/// What's in a folder, apart from dot names, looking at `most` entries at most.
/// Also how many were looked at, which is more if there were more.
pub(super) fn children(dir: &Path, most: usize) -> Result<(Vec<Child>, usize)> {
    let cant = || format!("can't read the folder {}", dir.display());
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(e).with_context(cant),
    };
    let (mut found, mut seen) = (Vec::new(), 0);
    for entry in entries {
        seen += 1;
        if seen > most {
            break;
        }
        let child = Child::new(&entry.with_context(cant)?);
        if !child.file_name.starts_with('.') {
            found.push(child);
        }
    }
    Ok((found, seen))
}

pub(super) fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Reads a template from a file, stopping just past the size limit.
pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    let cant = || format!("can't read {}", path.display());
    let meta = fs::symlink_metadata(path).with_context(cant)?;
    if meta.file_type().is_symlink() {
        bail!("{} is a link, which isn't followed: give the file it points to, or pass the text to - instead", path.display());
    }
    // Opening a pipe would wait for ever.
    if !meta.is_file() {
        bail!("{} isn't an ordinary file, so it isn't read: give a .toml file, or pass the text to - instead", path.display());
    }
    let file = fs::File::open(path).with_context(cant)?;
    if !file.metadata().with_context(cant)?.is_file() {
        bail!(
            "{} changed while it was being read: try again",
            path.display()
        );
    }
    read_limited(file).with_context(cant)
}

/// Reads a template from anything, such as stdin, stopping just past the limit.
pub fn read_limited(from: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    from.take(limits::BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Folders only this user can open, as with presets.
fn folder_builder(recursive: bool) -> fs::DirBuilder {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
}

pub(super) fn create_root(path: &Path) -> Result<()> {
    folder_builder(true)
        .create(path)
        .with_context(|| format!("can't create the folder {}", path.display()))
}

/// Makes one folder, unless it's there already.
pub(super) fn create_folder(path: &Path) -> Result<()> {
    match folder_builder(false).create(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && !is_real_dir(path) => {
            bail!(
                "{} is in the way of a folder: move it, or use another name",
                path.display()
            )
        }
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
            Err(e).with_context(|| format!("can't create the folder {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Makes a folder that mustn't have been there, which claims its name.
pub(super) fn claim_folder(path: &Path) -> io::Result<()> {
    folder_builder(false).create(path)
}

fn create_new(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// A complete copy under a dot name, which scans pass over. It goes when
/// dropped, unless it was put in place.
pub(super) struct Draft(PathBuf);

impl Draft {
    pub fn write(dir: &Path, bytes: &[u8]) -> Result<Draft> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".writing-{}-{n}.tmp", std::process::id()));
            match create_new(&path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("can't write in {}", dir.display()))
                }
                Ok(mut file) => {
                    let draft = Draft(path);
                    file.write_all(bytes)
                        .and_then(|()| file.sync_all())
                        .with_context(|| format!("can't write in {}", dir.display()))?;
                    return Ok(draft);
                }
            }
        }
    }

    /// Reserves the name first, as renaming would replace whatever had it.
    pub fn put(self, target: &Path) -> Result<()> {
        match create_new(target) {
            Ok(reserved) => drop(reserved),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                bail!(
                    "{} is already there, so it was left alone: choose another id",
                    target.display()
                )
            }
            Err(e) => return Err(e).with_context(|| format!("can't create {}", target.display())),
        }
        if let Err(e) = rename(&self.0, target) {
            // Only the empty reservation, never what another program put there.
            if fs::symlink_metadata(target).is_ok_and(|meta| meta.is_file() && meta.len() == 0) {
                let _ = fs::remove_file(target);
            }
            return Err(e).with_context(|| format!("can't write {}", target.display()));
        }
        Ok(())
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Replaces a file whole, by writing beside it and renaming over it.
pub fn replace_file(target: &Path, bytes: &[u8]) -> Result<()> {
    let dir = target
        .parent()
        .with_context(|| format!("{} isn't in a folder", target.display()))?;
    let draft = Draft::write(dir, bytes)?;
    rename(&draft.0, target).with_context(|| format!("can't write {}", target.display()))
}

/// Moves a file or folder to a free name, which `rename` alone can't be trusted
/// to check.
pub(super) fn move_to(from: &Path, to: &Path) -> Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => bail!("{} is already there, so nothing was moved", to.display()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("can't check {}", to.display())),
    }
    rename(from, to).with_context(|| format!("can't move {} to {}", from.display(), to.display()))
}

fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    interrupt::check()?;
    let mut tries = 1;
    loop {
        match fs::rename(from, to) {
            Err(e) if tries < RENAME_TRIES && e.kind() != io::ErrorKind::NotFound => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(30));
            }
            result => return result,
        }
    }
}

/// Lets tests stop an operation between its write and its rename.
#[cfg(test)]
// Its thread local is const: Clippy for the Windows target misreads the macro.
#[allow(clippy::missing_const_for_thread_local)]
pub(crate) mod interrupt {
    use std::cell::Cell;

    thread_local! {
        static LEFT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    /// Fails the rename after the next `after`.
    pub fn rename_after(after: usize) {
        LEFT.set(Some(after));
    }

    pub fn check() -> std::io::Result<()> {
        match LEFT.take() {
            Some(0) => Err(std::io::Error::other("interrupted")),
            left => {
                LEFT.set(left.map(|n| n - 1));
                Ok(())
            }
        }
    }
}

#[cfg(test)]
// Tests set up files directly; only saves need to be atomic.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_failed_replace_leaves_the_old_file_and_no_draft() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.toml");
        fs::write(&target, "old").unwrap();
        interrupt::rename_after(0);
        assert!(replace_file(&target, b"new").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(names(dir.path()), ["a.toml"]);
        replace_file(&target, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(names(dir.path()), ["a.toml"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_replaced_rather_than_followed() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::write(&elsewhere, "theirs").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        replace_file(&link, b"ours").unwrap();
        assert_eq!(fs::read(&elsewhere).unwrap(), b"theirs");
        assert!(fs::symlink_metadata(&link).unwrap().is_file());
        assert_eq!(fs::read(&link).unwrap(), b"ours");
    }
}
