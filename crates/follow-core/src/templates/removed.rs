//! Removed: where removing and replacing put things, until it's emptied.

use super::files::{self, Draft};
use super::ids::Id;
use super::store::{Found, Kind, TemplateStore};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const DIR: &str = ".removed";
const RECORD: &str = "removed.toml";
const TEMPLATE: &str = "template.toml";
const FOLDER: &str = "folder";
/// A record holds one path, so it's never more than this.
const RECORD_BYTES: usize = 4096;
/// Deleting recurses, so nothing deeper is emptied.
const DEEPEST: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    /// Where it was, with a template's `.toml`.
    path: String,
}

/// One thing in Removed.
#[derive(Debug)]
pub struct Removed {
    pub entry: String,
    /// What it was and where, or why it can't be restored.
    pub was: std::result::Result<(Id, Kind), String>,
}

pub(super) struct PutAway {
    pub entry: String,
    held: PathBuf,
    original: PathBuf,
}

impl PutAway {
    pub fn put_back(&self) -> Result<()> {
        files::move_to(&self.held, &self.original)?;
        if let Some(dir) = self.held.parent() {
            discard(dir);
        }
        Ok(())
    }
}

/// An entry's own record and folder, once nothing else is in it.
fn discard(dir: &Path) {
    let _ = fs::remove_file(dir.join(RECORD));
    let _ = fs::remove_dir(dir);
}

pub(super) fn put_away(store: &TemplateStore, found: &Found) -> Result<PutAway> {
    let mut path: Vec<String> = found
        .id
        .parts()
        .iter()
        .map(|part| part.to_string())
        .collect();
    if let (Some(last), Some(file_name)) = (path.last_mut(), found.path.file_name()) {
        *last = file_name.to_string_lossy().into_owned();
    }
    let record = toml::to_string(&Record {
        path: path.join("/"),
    })?;

    let (entry, dir) = new_entry(&store.removed_dir())?;
    let held = dir.join(match found.kind {
        Kind::Template => TEMPLATE,
        Kind::Folder => FOLDER,
    });
    let moved = Draft::write(&dir, record.as_bytes())
        .and_then(|draft| draft.put(&dir.join(RECORD)))
        .and_then(|()| files::move_to(&found.path, &held));
    if let Err(e) = moved {
        discard(&dir);
        return Err(e);
    }
    Ok(PutAway {
        entry,
        held,
        original: found.path.clone(),
    })
}

/// `<time>-<n>`, claimed by making its folder.
fn new_entry(removed: &Path) -> Result<(String, PathBuf)> {
    files::create_folder(removed)?;
    let time = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let mut n = 1u32;
    loop {
        let entry = format!("{time}-{n}");
        let dir = removed.join(&entry);
        match files::claim_folder(&dir) {
            Ok(()) => return Ok((entry, dir)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e).with_context(|| format!("can't create {}", dir.display())),
        }
    }
}

impl TemplateStore {
    fn removed_dir(&self) -> PathBuf {
        self.root.join(DIR)
    }

    /// Removed, if there is one and it's a real folder.
    fn existing_removed(&self) -> Result<Option<PathBuf>> {
        let dir = self.removed_dir();
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => Ok(Some(dir)),
            Ok(_) => bail!(
                "{} is a link or a file rather than a folder, so it's left alone: move it away",
                dir.display()
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("can't read {}", dir.display())),
        }
    }

    /// What's in Removed, oldest first.
    pub fn removed(&self) -> Result<Vec<Removed>> {
        let Some(dir) = self.existing_removed()? else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for child in files::children(&dir, usize::MAX)?.0 {
            let was = read_entry(&child.path)
                .map(|held| (held.id, held.kind))
                .map_err(|e| format!("{e:#}"));
            found.push(Removed {
                entry: child.file_name,
                was,
            });
        }
        found.sort_by_cached_key(|removed| {
            let (time, n) = removed
                .entry
                .rsplit_once('-')
                .unwrap_or((&removed.entry, ""));
            (
                time.to_string(),
                n.parse().unwrap_or(0u32),
                removed.entry.clone(),
            )
        });
        Ok(found)
    }

    /// Puts an entry back where it was, or at `to`. It never replaces anything.
    pub fn restore(&self, entry: &str, to: Option<&Id>) -> Result<Id> {
        let unknown = || {
            format!(
                "nothing in Removed is called \"{}\": `follow-me templates removed` lists it",
                super::text::short(entry)
            )
        };
        // Ours are only digits and hyphens, which can't name a path elsewhere.
        if entry.is_empty() || !entry.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            bail!(unknown());
        }
        let dir = self.existing_removed()?.with_context(unknown)?.join(entry);
        if !files::is_real_dir(&dir) {
            bail!(unknown());
        }
        let held = read_entry(&dir)?;
        let target = to.unwrap_or(&held.id);
        if let Some(taken) = self.find(target)? {
            bail!(
                "\"{}\" is taken now: restore it to another id with --as",
                taken.id
            );
        }
        if held.kind == Kind::Folder && to.is_some() {
            fits(&held.path, target)?;
        }
        let (id, parent) = self.make_folders(target)?;
        let name = format!("{}{}", id.name(), held.extension);
        files::move_to(&held.path, &parent.join(name))?;
        discard(&dir);
        Ok(id)
    }

    /// Deletes what's in Removed for good, returning how much there was.
    pub fn empty_removed(&self) -> Result<usize> {
        let Some(dir) = self.existing_removed()? else {
            return Ok(0);
        };
        let count = files::children(&dir, usize::MAX)?.0.len();
        let mut folders = vec![(dir.clone(), 0)];
        while let Some((folder, depth)) = folders.pop() {
            let cant = || format!("can't read {}", folder.display());
            for entry in fs::read_dir(&folder).with_context(cant)? {
                let entry = entry.with_context(cant)?;
                if entry.file_type().with_context(cant)?.is_dir() {
                    if depth >= DEEPEST {
                        bail!("{} has folders over {DEEPEST} deep in it, so nothing was deleted: delete it by hand", dir.display());
                    }
                    folders.push((entry.path(), depth + 1));
                }
            }
        }
        // This deletes links, rather than what they point to.
        fs::remove_dir_all(&dir).with_context(|| format!("can't empty {}", dir.display()))?;
        Ok(count)
    }
}

struct Held {
    id: Id,
    kind: Kind,
    path: PathBuf,
    extension: String,
}

fn read_entry(dir: &Path) -> Result<Held> {
    if !files::is_real_dir(dir) {
        bail!("it isn't one of follow-me's entries, so it can't be restored");
    }
    let path = read_record(&dir.join(RECORD))
        .context("its removed.toml is missing or damaged: move what's beside it back by hand")?;
    let template = dir.join(TEMPLATE);
    let (kind, held, id, extension) =
        if fs::symlink_metadata(&template).is_ok_and(|meta| meta.is_file()) {
            let id = files::without_toml(&path)
                .context("its removed.toml doesn't name a .toml file: move it back by hand")?;
            (Kind::Template, template, id, &path[id.len()..])
        } else if files::is_real_dir(&dir.join(FOLDER)) {
            (Kind::Folder, dir.join(FOLDER), path.as_str(), "")
        } else {
            bail!("there's no template or folder in it to restore");
        };
    Ok(Held {
        id: Id::parse(id).context("its removed.toml has a path that can't be used")?,
        kind,
        path: held,
        extension: extension.to_string(),
    })
}

/// Read as warily as a template, as it's as easy to tamper with.
fn read_record(path: &Path) -> Option<String> {
    let bytes = files::read_file(path)
        .ok()
        .filter(|bytes| bytes.len() <= RECORD_BYTES)?;
    let text = String::from_utf8(bytes).ok()?;
    crate::toml_guard::check(&text).ok()?;
    toml::from_str::<Record>(&text)
        .ok()
        .map(|record| record.path)
}

/// A folder restored deeper mustn't put what's in it out of reach.
fn fits(dir: &Path, at: &Id) -> Result<()> {
    for child in files::children(dir, usize::MAX)?.0 {
        let was_usable = child.what != files::What::Other && Id::parse(&child.name).is_ok();
        if !was_usable {
            continue;
        }
        let id = Id::parse(&format!("{at}/{}", child.name))
            .context("it doesn't fit there: restore it somewhere less deep")?;
        if child.what == files::What::Folder {
            fits(&child.path, &id)?;
        }
    }
    Ok(())
}
