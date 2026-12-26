//! Templates on disk, in `<config>/templates`. Only this and the modules under
//! it touch those files, and every path is walked a part at a time, so that a
//! link below the root is never followed.

use super::files::{self, Child, Draft, What};
use super::ids::{fold, Id};
use super::{format, removed, Problems, Template};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Template,
    Folder,
}

/// A template or folder that's there.
#[derive(Debug)]
pub struct Found {
    /// Spelt as on disk.
    pub id: Id,
    pub kind: Kind,
    pub(super) path: PathBuf,
}

/// A template that was read and checked.
#[derive(Debug)]
pub struct Installed {
    pub id: Id,
    pub bytes: Vec<u8>,
    pub template: Template,
}

#[derive(Debug)]
pub struct Added {
    pub id: Id,
    /// Where the one it replaced is in Removed.
    pub replaced: Option<String>,
}

pub struct TemplateStore {
    pub(super) root: PathBuf,
}

impl TemplateStore {
    /// The store in a config folder. Its root may be a link, as that's the
    /// user's own choice.
    pub fn new(config: &Path) -> Self {
        TemplateStore {
            root: config.join("templates"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Looks an id up, ignoring case.
    pub fn find(&self, id: &Id) -> Result<Option<Found>> {
        self.look_up(id, false)
    }

    /// `exact_wins` lets one of several names that differ only in case be
    /// removed, which is a way of fixing that.
    pub(super) fn look_up(&self, id: &Id, exact_wins: bool) -> Result<Option<Found>> {
        let mut at = self.root.clone();
        let mut spelt = Vec::new();
        let parts = id.parts();
        for (i, part) in parts.iter().enumerate() {
            let mut named = children_named(&at, part)?;
            if exact_wins
                && named.len() > 1
                && named.iter().filter(|c| c.name == *part).count() == 1
            {
                named.retain(|child| child.name == *part);
            }
            let Some(child) = only(named, part, &at)? else {
                return Ok(None);
            };
            spelt.push(child.name);
            let last = i + 1 == parts.len();
            let kind = match child.what {
                What::Link => bail!(
                    "{} is a link, which is never followed: replace it with a real file or folder",
                    child.path.display()
                ),
                What::Folder if !last => {
                    at = child.path;
                    continue;
                }
                _ if !last => bail!(
                    "\"{}\" is a template, so nothing can be inside it: choose another folder",
                    spelt.join("/")
                ),
                What::Folder => Kind::Folder,
                _ => Kind::Template,
            };
            return Ok(Some(Found {
                id: Id::found(&spelt),
                kind,
                path: child.path,
            }));
        }
        Ok(None)
    }

    /// What's at `id`, which must be there.
    pub(super) fn must_find(&self, id: &Id) -> Result<Found> {
        self.find(id)?.with_context(|| not_found(id))
    }

    /// Reads and checks a template. One that's broken gives [`Problems`].
    pub fn load(&self, id: &Id) -> Result<Installed> {
        let found = self.must_find(id)?;
        if found.kind == Kind::Folder {
            bail!(
                "\"{}\" is a folder: `follow-me templates list \"{}\"` shows what's in it",
                found.id,
                found.id
            );
        }
        let bytes = files::read_file(&found.path)?;
        let template =
            format::parse(&found.path.display().to_string(), &bytes).map_err(Problems)?;
        Ok(Installed {
            id: found.id,
            bytes,
            template,
        })
    }

    /// Saves a template's file exactly, if it's valid. One it replaces goes to
    /// Removed.
    pub fn add(&self, id: &Id, bytes: &[u8], replace: bool) -> Result<Added> {
        format::parse(id.as_str(), bytes).map_err(Problems)?;
        match self.find(id)? {
            None => {
                let (id, dir) = self.make_folders(id)?;
                let name = format!("{}.toml", id.name());
                Draft::write(&dir, bytes)?.put(&dir.join(name))?;
                Ok(Added { id, replaced: None })
            }
            Some(old) if old.kind == Kind::Folder => {
                bail!("\"{}\" is a folder, and templates and folders share names: choose another id", old.id)
            }
            Some(old) if replace => self.replace(old, bytes),
            Some(old) => bail!(
                "\"{}\" is already taken. Choose another id, or use --replace, which puts the old one in Removed",
                old.id
            ),
        }
    }

    fn replace(&self, old: Found, bytes: &[u8]) -> Result<Added> {
        let dir = old.path.parent().unwrap_or(&self.root);
        let draft = Draft::write(dir, bytes)?;
        let away = removed::put_away(self, &old)?;
        if let Err(e) = draft.put(&old.path) {
            return Err(match away.put_back() {
                Ok(()) => e.context("nothing was changed"),
                Err(_) => e.context(format!("the old one is safe in Removed, as {}", away.entry)),
            });
        }
        Ok(Added {
            id: old.id,
            replaced: Some(away.entry),
        })
    }

    /// What removing `id` would remove. An exact match wins, so that one of
    /// two names that differ only in case can be removed.
    pub fn find_to_remove(&self, id: &Id) -> Result<Found> {
        self.look_up(id, true)?.with_context(|| not_found(id))
    }

    /// Moves a template or folder to Removed, returning its entry there.
    pub fn remove(&self, found: &Found) -> Result<String> {
        Ok(removed::put_away(self, found)?.entry)
    }

    /// Makes the folders an id is in. Returns the id spelt as on disk, and the
    /// folder to write in.
    pub(super) fn make_folders(&self, id: &Id) -> Result<(Id, PathBuf)> {
        files::create_root(&self.root)?;
        let mut at = self.root.clone();
        let mut spelt: Vec<String> = Vec::new();
        let parts = id.parts();
        let (name, folders) = parts.split_last().expect("an id has at least one part");
        for part in folders {
            let folder = match only(children_named(&at, part)?, part, &at)? {
                Some(child) if child.what == What::Folder => child.name,
                Some(child) if child.what == What::Link => {
                    bail!(
                        "{} is a link, which is never followed: choose another folder",
                        child.path.display()
                    )
                }
                Some(child) => bail!(
                    "{} is a template, so nothing can be inside it: choose another folder",
                    child.path.display()
                ),
                None => part.to_string(),
            };
            at.push(&folder);
            files::create_folder(&at)?;
            spelt.push(folder);
        }
        spelt.push(name.to_string());
        Ok((Id::found(&spelt), at))
    }
}

fn not_found(id: &Id) -> String {
    format!(
        "no template or folder is called \"{id}\": `follow-me templates list` shows what there is"
    )
}

/// Templates, folders and links share one namespace, which ignores case.
fn children_named(dir: &Path, part: &str) -> Result<Vec<Child>> {
    let wanted = fold(part);
    let (mut children, _) = files::children(dir, usize::MAX)?;
    children.retain(|child| child.what != What::Other && fold(&child.name) == wanted);
    Ok(children)
}

fn only(mut named: Vec<Child>, part: &str, dir: &Path) -> Result<Option<Child>> {
    if named.len() > 1 {
        let mut names: Vec<&str> = named.iter().map(|c| c.file_name.as_str()).collect();
        names.sort_unstable();
        bail!(
            "more than one thing is called \"{part}\", as case doesn't matter and templates share names with folders ({}): rename one in {}",
            names.join(", "),
            dir.display()
        );
    }
    Ok(named.pop())
}
