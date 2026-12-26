//! Listing a store. Whatever's wrong with one entry is shown on that entry, and
//! never stops the others.

use super::files::{self, Child, What};
use super::ids::{fold, Id};
use super::store::{Found, Kind, TemplateStore};
use super::{format, limits, Problem};
use anyhow::{bail, Result};
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug)]
pub enum State {
    Folder,
    Ready {
        description: String,
        duration_us: u64,
    },
    Broken(Vec<Problem>),
    /// A link, which is never followed.
    Skipped,
}

#[derive(Debug)]
pub struct Entry {
    /// Its path without `.toml`, which might not be a usable id.
    pub id: String,
    pub state: State,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    /// There was more than could be looked at.
    pub truncated: bool,
    seen: usize,
}

impl TemplateStore {
    /// Everything under a folder, or in the whole store: folders first, sorted
    /// without regard to case.
    pub fn scan(&self, folder: Option<&Id>) -> Result<Scan> {
        match folder {
            None => scan_dir(&self.root, ""),
            Some(id) => {
                let found = self.must_find(id)?;
                if found.kind == Kind::Template {
                    bail!("\"{}\" is a template rather than a folder: `follow-me templates show \"{}\"` shows it", found.id, found.id);
                }
                scan_dir(&found.path, &format!("{}/", found.id))
            }
        }
    }

    /// How many templates a folder holds, broken ones included.
    pub fn count_in(&self, folder: &Found) -> Result<usize> {
        let scan = scan_dir(&folder.path, &format!("{}/", folder.id))?;
        let templates = scan.entries.iter();
        Ok(templates
            .filter(|entry| !matches!(entry.state, State::Folder))
            .count())
    }
}

fn scan_dir(dir: &Path, prefix: &str) -> Result<Scan> {
    let mut scan = Scan::default();
    let children = scan.children(dir)?;
    scan.add(children, prefix);
    Ok(scan)
}

impl Scan {
    fn children(&mut self, dir: &Path) -> Result<Vec<Child>> {
        let left = limits::SCANNED.saturating_sub(self.seen);
        let (mut children, seen) = files::children(dir, left)?;
        self.truncated |= seen > left;
        self.seen += seen.min(left);
        children.retain(|child| child.what != What::Other);
        children
            .sort_by_cached_key(|c| (c.what != What::Folder, fold(&c.name), c.file_name.clone()));
        Ok(children)
    }

    fn add(&mut self, children: Vec<Child>, prefix: &str) {
        let mut named: HashMap<String, usize> = HashMap::new();
        for child in &children {
            *named.entry(fold(&child.name)).or_default() += 1;
        }
        for child in children {
            let id = format!("{prefix}{}", child.name);
            let shared = named[&fold(&child.name)] > 1;
            self.add_one(child, id, shared);
        }
    }

    fn add_one(&mut self, child: Child, id: String, shared: bool) {
        let source = child.path.display().to_string();
        let broken = |message: String| {
            State::Broken(vec![Problem {
                source: source.clone(),
                line: None,
                message,
            }])
        };
        let mut inside = None;
        let state = if child.what == What::Link {
            State::Skipped
        } else if let Err(e) = Id::parse(&id) {
            // Which also stops a folder that's too deep being gone into.
            broken(format!("{e:#}. Rename or move it"))
        } else if shared {
            broken("another template, folder or link here has this name, as case doesn't matter: rename one".into())
        } else if child.what == What::Folder {
            match self.children(&child.path) {
                Ok(children) => {
                    inside = Some(children);
                    State::Folder
                }
                Err(e) => broken(format!("{e:#}")),
            }
        } else {
            match files::read_file(&child.path) {
                Ok(bytes) => match format::compiled(&source, &bytes) {
                    Ok((template, recording)) => State::Ready {
                        description: template.description,
                        duration_us: recording.duration_us(),
                    },
                    Err(problems) => State::Broken(problems),
                },
                Err(e) => broken(format!("{e:#}")),
            }
        };
        let prefix = format!("{id}/");
        self.entries.push(Entry { id, state });
        if let Some(children) = inside {
            self.add(children, &prefix);
        }
    }
}
