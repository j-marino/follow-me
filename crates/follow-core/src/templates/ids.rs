//! The names templates and folders can have.

use super::limits;
use super::text::short;
use crate::preset::validate_new_name;
use anyhow::{bail, Result};
use std::fmt;

/// A template's or folder's path in the store, with no `.toml` and always `/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Id(String);

impl Id {
    /// Refuses anything that could leave the store or wouldn't work on Windows.
    pub fn parse(text: &str) -> Result<Id> {
        let start = short(text);
        if text.is_empty() {
            bail!("a template's id can't be empty: use one like my_game/do_action");
        }
        if text.len() > limits::ID_BYTES {
            bail!(
                "\"{start}\" is over {} bytes, the most an id can be: use shorter names",
                limits::ID_BYTES
            );
        }
        if text.contains('\\') {
            bail!("\"{start}\" can't be used as an id: put / between folders, rather than \\");
        }
        if text.starts_with('/') || text.contains(':') {
            bail!("\"{start}\" can't be used as an id: it's a place inside the templates folder, such as my_game/do_action, not a path on this computer");
        }
        let parts: Vec<&str> = text.split('/').collect();
        if parts.len() > limits::PARTS {
            bail!(
                "\"{start}\" is over {} parts deep, the most an id can be: use fewer folders",
                limits::PARTS
            );
        }
        for part in parts {
            check_part(text, part)?;
        }
        Ok(Id(text.to_string()))
    }

    /// One that's on disk already, spelt as it is there.
    pub(super) fn found(parts: &[String]) -> Id {
        Id(parts.join("/"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(super) fn parts(&self) -> Vec<&str> {
        self.0.split('/').collect()
    }

    /// The last part, which is what the file or folder is called.
    pub(super) fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn check_part(id: &str, part: &str) -> Result<()> {
    let id = short(id);
    if part.is_empty() {
        bail!("\"{id}\" has an empty part: use one / between folders, and none at the end");
    }
    if part == "." || part == ".." {
        bail!("\"{id}\" can't be used as an id: it can't have . or .. as a part");
    }
    if part.starts_with('.') {
        bail!("\"{id}\" can't be used as an id: a name can't start with a dot");
    }
    if part.ends_with(['.', ' ']) || part.starts_with(' ') {
        bail!("\"{id}\" can't be used as an id: a name can't end with a dot, or start or end with a space, as Windows drops them");
    }
    if part.len() > limits::PART_BYTES {
        bail!(
            "\"{id}\" has a name over {} bytes: use a shorter one",
            limits::PART_BYTES
        );
    }
    if super::files::without_toml(part).is_some() {
        bail!("\"{id}\" can't be used as an id: leave off .toml, as an id is the path without it");
    }
    validate_new_name(part)
}

/// A name with its case taken away, as it's all one namespace.
pub(super) fn fold(name: &str) -> String {
    // Upper case first, which is how Windows compares them.
    name.to_uppercase().to_lowercase()
}
