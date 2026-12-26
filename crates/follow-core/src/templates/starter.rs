//! The templates that come with follow-me. They're copied into a new store
//! once, and from then on they're the user's files, so deleting one is real.

use super::files::{self, Draft};
use super::ids::Id;
use super::store::{Kind, TemplateStore};
use super::{format, Template};
use anyhow::{Context, Result};
use std::fs;
use std::io;

const MARKER: &str = ".starter";
const MARKER_TEXT: &str = "Shapes and Actions were copied here once. While this file exists they won't be again, so any you delete stay deleted.\n";

macro_rules! repo_files {
    ($($id:literal),* $(,)?) => {
        /// Each one's id and the repo's file, in the menu's order.
        pub const STARTERS: &[(&str, &str)] = &[$((
            $id,
            include_str!(concat!("../../../../templates/", $id, ".toml")),
        )),*];
    };
}

repo_files![
    "shapes/circle",
    "shapes/square",
    "shapes/rectangle",
    "shapes/triangle",
    "shapes/diamond",
    "shapes/pentagon",
    "shapes/hexagon",
    "shapes/star",
    "shapes/heart",
    "shapes/figure of eight",
    "shapes/wave",
    "shapes/zigzag",
    "actions/click 10 times",
    "actions/double-click",
    "actions/scroll down then back up",
    "actions/open and close a browser tab",
    "actions/switch to the last window",
    "actions/select all and copy",
];

impl TemplateStore {
    /// Copies them in, the first time this store is used.
    pub fn install_starters(&self) -> Result<()> {
        self.install(STARTERS)
    }

    pub(super) fn install(&self, set: &[(&str, &str)]) -> Result<()> {
        let marker = self.root.join(MARKER);
        match fs::symlink_metadata(&marker) {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("can't read {}", marker.display())),
        }
        files::create_root(&self.root)?;
        for (id, text) in set {
            let id = Id::parse(id)?;
            // Whatever has that name already is the user's, so it stays.
            let Ok(None) = self.find(&id) else {
                continue;
            };
            let Ok((spelt, dir)) = self.make_folders(&id) else {
                continue;
            };
            let name = format!("{}.toml", spelt.name());
            let target = dir.join(name);
            if let Err(e) = Draft::write(&dir, text.as_bytes())?.put(&target) {
                if fs::symlink_metadata(&target).is_err() {
                    return Err(e);
                }
            }
        }
        // Last, so that a copy that was cut short is finished next time.
        match Draft::write(&self.root, MARKER_TEXT.as_bytes())?.put(&marker) {
            Err(e) if fs::symlink_metadata(&marker).is_err() => Err(e),
            _ => Ok(()),
        }
    }

    /// The ids of those installed here that are unchanged from the copy that
    /// came with follow-me.
    pub fn unchanged_starters(&self) -> Vec<&'static str> {
        STARTERS
            .iter()
            .filter(|(id, text)| self.has_exactly(id, text))
            .map(|(id, _)| *id)
            .collect()
    }

    /// One of those, if it's still unchanged on being looked at again.
    pub fn unchanged_starter(&self, id: &str) -> Option<Template> {
        let (id, text) = STARTERS.iter().find(|(starter, _)| *starter == id)?;
        self.has_exactly(id, text)
            .then(|| format::parse(id, text.as_bytes()).ok())
            .flatten()
    }

    fn has_exactly(&self, id: &str, text: &str) -> bool {
        Id::parse(id)
            .and_then(|id| self.find(&id))
            .ok()
            .flatten()
            .filter(|found| found.kind == Kind::Template)
            .and_then(|found| files::read_file(&found.path).ok())
            .is_some_and(|bytes| bytes == text.as_bytes())
    }
}
