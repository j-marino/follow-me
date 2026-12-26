//! Folders, moving, and sharing templates as files and folders. Importing
//! checks everything before writing anything, so one bad file, a link or too
//! much leaves the store as it was.

use super::files::{self, Draft, What};
use super::ids::{fold, Id};
use super::store::{Kind, TemplateStore};
use super::{format, limits, Problem};
use anyhow::{bail, Context, Result};
use std::fs;
use std::io;
use std::path::Path;

/// What to do with an import whose id is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnTaken {
    Skip,
    /// The old one goes to Removed.
    Replace,
    /// A free name such as "jump 2".
    Number,
}

#[derive(Debug, Default)]
pub struct Imported {
    /// The ids written, or that would be with a dry run.
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub replaced: Vec<String>,
    pub folders: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Exported {
    pub templates: usize,
    pub folders: usize,
    /// Broken ones, which aren't copied.
    pub left_out: Vec<String>,
}

/// What an import would bring in, all checked.
struct Incoming {
    templates: Vec<(String, Vec<u8>)>,
    folders: Vec<String>,
}

impl TemplateStore {
    /// Makes a folder, with any it's in.
    pub fn mkdir(&self, id: &Id) -> Result<Id> {
        match self.find(id)? {
            Some(found) if found.kind == Kind::Folder => return Ok(found.id),
            Some(found) => bail!(
                "\"{}\" is a template, and templates and folders share names: choose another",
                found.id
            ),
            None => {}
        }
        let (spelt, dir) = self.make_folders(id)?;
        files::create_folder(&dir.join(id_name(&spelt)))?;
        Ok(spelt)
    }

    /// Renames or moves a template or folder. Changing only the case works.
    pub fn rename(&self, from: &Id, to: &Id) -> Result<Id> {
        let found = self.must_find(from)?;
        let (old, new) = (fold(found.id.as_str()), fold(to.as_str()));
        if found.kind == Kind::Folder && new.starts_with(&format!("{old}/")) {
            bail!("\"{}\" can't move into itself", found.id);
        }
        let file = |name: &str| match found.kind {
            Kind::Template => format!("{name}.toml"),
            Kind::Folder => name.to_string(),
        };
        if old == new {
            if found.id.as_str() == to.as_str() {
                return Ok(found.id);
            }
            // Through another name, as some systems see the old and new as one.
            let dir = found.path.parent().context("it isn't in a folder")?;
            let between = dir.join(format!(".renaming-{}", std::process::id()));
            files::move_to(&found.path, &between)?;
            let target = dir.join(file(id_name(to)));
            if let Err(e) = files::move_to(&between, &target) {
                let _ = files::move_to(&between, &found.path);
                return Err(e);
            }
            return Id::parse(to.as_str());
        }
        if let Some(there) = self.find(to)? {
            bail!("\"{}\" is already taken: choose another name", there.id);
        }
        let (spelt, dir) = self.make_folders(to)?;
        files::move_to(&found.path, &dir.join(file(id_name(&spelt))))?;
        Ok(spelt)
    }

    /// Copies a template, a folder or everything (`None`) out to `dest`, which
    /// mustn't be there. Broken ones are left out, and said.
    pub fn export(&self, id: Option<&Id>, dest: &Path) -> Result<Exported> {
        match fs::symlink_metadata(dest) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => bail!(
                "{} is already there, so nothing was written: choose a new name",
                dest.display()
            ),
            Err(e) => return Err(e).with_context(|| format!("can't check {}", dest.display())),
        }
        let mut out = Exported::default();
        let (path, kind, prefix) = match id {
            Some(id) => {
                let found = self.must_find(id)?;
                (found.path, found.kind, format!("{}/", found.id))
            }
            None => (self.root.clone(), Kind::Folder, String::new()),
        };
        match kind {
            Kind::Template => {
                let bytes = files::read_file(&path)?;
                if let Err(problems) = format::parse(&prefix, &bytes) {
                    bail!("it's broken, so it wasn't exported: {}", first(&problems));
                }
                let dir = dest.parent().filter(|p| !p.as_os_str().is_empty());
                let draft = Draft::write(dir.unwrap_or(Path::new(".")), &bytes)?;
                draft.put(dest)?;
                out.templates = 1;
            }
            Kind::Folder => {
                files::claim_folder(dest)
                    .with_context(|| format!("can't create the folder {}", dest.display()))?;
                export_dir(&path, dest, &prefix, &mut out)?;
            }
        }
        Ok(out)
    }

    /// Brings in a template file, or a folder of them with its folders, under
    /// `into`. Everything is checked first, and nothing's written on a dry run.
    pub fn import(
        &self,
        src: &Path,
        into: Option<&Id>,
        on_taken: OnTaken,
        dry_run: bool,
    ) -> Result<Imported> {
        let base = into.map_or(String::new(), |id| format!("{id}/"));
        let incoming = gather(src, &base)?;
        let mut out = Imported::default();
        let mut plan: Vec<(Id, &[u8], bool)> = Vec::new();
        let mut claimed: Vec<String> = Vec::new();
        for (id, bytes) in &incoming.templates {
            let parsed = Id::parse(id)?;
            let taken = |id: &Id, claimed: &[String]| -> Result<bool> {
                Ok(self.find(id)?.is_some() || claimed.contains(&fold(id.as_str())))
            };
            if !taken(&parsed, &claimed)? {
                claimed.push(fold(parsed.as_str()));
                out.added.push(parsed.to_string());
                plan.push((parsed, bytes, false));
                continue;
            }
            match on_taken {
                OnTaken::Skip => out.skipped.push(parsed.to_string()),
                OnTaken::Replace => {
                    out.replaced.push(parsed.to_string());
                    plan.push((parsed, bytes, true));
                }
                OnTaken::Number => {
                    let free = (2..)
                        .map(|n| Id::parse(&format!("{id} {n}")))
                        .find(|candidate| {
                            candidate
                                .as_ref()
                                .map_or(true, |c| !taken(c, &claimed).unwrap_or(true))
                        })
                        .expect("some number is free")?;
                    claimed.push(fold(free.as_str()));
                    out.added.push(free.to_string());
                    plan.push((free, bytes, false));
                }
            }
        }
        for folder in &incoming.folders {
            let id = Id::parse(folder)?;
            if self.find(&id)?.is_none() {
                out.folders.push(id.to_string());
            }
        }
        if dry_run {
            return Ok(out);
        }
        for folder in &out.folders {
            self.mkdir(&Id::parse(folder)?)?;
        }
        for (id, bytes, replace) in plan {
            self.add(&id, bytes, replace)?;
        }
        Ok(out)
    }
}

fn id_name(id: &Id) -> &str {
    id.as_str().rsplit('/').next().unwrap_or(id.as_str())
}

fn first(problems: &[Problem]) -> String {
    problems.first().map_or(String::new(), |p| p.to_string())
}

fn export_dir(from: &Path, to: &Path, prefix: &str, out: &mut Exported) -> Result<()> {
    let (children, _) = files::children(from, limits::SCANNED)?;
    for child in children {
        let id = format!("{prefix}{}", child.name);
        match child.what {
            What::Folder => {
                let dir = to.join(&child.file_name);
                files::create_folder(&dir)?;
                out.folders += 1;
                export_dir(&child.path, &dir, &format!("{id}/"), out)?;
            }
            What::Template => {
                let bytes = files::read_file(&child.path)?;
                if format::parse(&id, &bytes).is_err() {
                    out.left_out.push(id);
                    continue;
                }
                Draft::write(to, &bytes)?.put(&to.join(format!("{}.toml", child.name)))?;
                out.templates += 1;
            }
            What::Link => out.left_out.push(id),
            What::Other => {}
        }
    }
    Ok(())
}

/// Reads and checks all of what's to be imported, refusing the lot on any
/// problem.
fn gather(src: &Path, base: &str) -> Result<Incoming> {
    let meta =
        fs::symlink_metadata(src).with_context(|| format!("can't read {}", src.display()))?;
    let mut incoming = Incoming {
        templates: Vec::new(),
        folders: Vec::new(),
    };
    let mut problems: Vec<String> = Vec::new();
    if meta.file_type().is_symlink() {
        bail!(
            "{} is a link, which isn't followed: give what it points to",
            src.display()
        );
    }
    if meta.is_file() {
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(files::without_toml)
            .with_context(|| format!("{} isn't a .toml file", src.display()))?;
        let id = format!("{base}{name}");
        take(&id, src, &mut incoming, &mut problems);
    } else if meta.is_dir() {
        let mut bytes = 0usize;
        walk(src, base, &mut incoming, &mut problems, &mut bytes, 0)?;
    } else {
        bail!("{} is neither a file nor a folder", src.display());
    }
    if !problems.is_empty() {
        let shown: Vec<String> = problems.iter().take(limits::PROBLEMS).cloned().collect();
        bail!(
            "nothing was imported, as {} {} wrong:\n{}",
            problems.len(),
            if problems.len() == 1 {
                "thing is"
            } else {
                "things are"
            },
            shown.join("\n")
        );
    }
    Ok(incoming)
}

fn take(id: &str, path: &Path, incoming: &mut Incoming, problems: &mut Vec<String>) {
    if let Err(e) = Id::parse(id) {
        problems.push(format!("{}: {e:#}", path.display()));
        return;
    }
    match files::read_file(path) {
        Ok(bytes) => match format::parse(&path.display().to_string(), &bytes) {
            Ok(_) => incoming.templates.push((id.to_string(), bytes)),
            Err(found) => problems.extend(found.iter().map(|p| p.to_string())),
        },
        Err(e) => problems.push(format!("{e:#}")),
    }
}

fn walk(
    dir: &Path,
    prefix: &str,
    incoming: &mut Incoming,
    problems: &mut Vec<String>,
    bytes: &mut usize,
    depth: usize,
) -> Result<()> {
    let (children, seen) = files::children(dir, limits::SCANNED)?;
    if seen > limits::SCANNED {
        bail!(
            "{} has over {} entries, too many to import",
            dir.display(),
            limits::SCANNED
        );
    }
    for child in children {
        let id = format!("{prefix}{}", child.name);
        match child.what {
            What::Link => problems.push(format!(
                "{} is a link, which is never followed: replace it with a real file or folder",
                child.path.display()
            )),
            What::Folder => {
                if depth + 1 >= limits::PARTS {
                    problems.push(format!(
                        "{} is too deep: ids have at most {} parts",
                        child.path.display(),
                        limits::PARTS
                    ));
                    continue;
                }
                match Id::parse(&id) {
                    Ok(_) => incoming.folders.push(id.clone()),
                    Err(e) => {
                        problems.push(format!("{}: {e:#}", child.path.display()));
                        continue;
                    }
                }
                walk(
                    &child.path,
                    &format!("{id}/"),
                    incoming,
                    problems,
                    bytes,
                    depth + 1,
                )?;
            }
            What::Template => {
                if incoming.templates.len() >= limits::IMPORT_TEMPLATES {
                    bail!(
                        "that's over {} templates, the most one import takes",
                        limits::IMPORT_TEMPLATES
                    );
                }
                *bytes += fs::symlink_metadata(&child.path).map_or(0, |m| m.len() as usize);
                if *bytes > limits::IMPORT_BYTES {
                    bail!(
                        "that's over {} MiB, the most one import takes",
                        limits::IMPORT_BYTES >> 20
                    );
                }
                take(&id, &child.path, incoming, problems);
            }
            What::Other => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Home(PathBuf);

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn home(name: &str) -> (Home, TemplateStore) {
        let root = std::env::temp_dir().join(format!("fm-sharing-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let store = TemplateStore::new(&root);
        (Home(root), store)
    }

    const WAIT: &str = "format = 1\n[[steps]]\naction = \"wait\"\nduration = \"1s\"\n";

    fn id(s: &str) -> Id {
        Id::parse(s).unwrap()
    }

    /// Every file and folder under a path, with file contents.
    fn tree(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                if rel.starts_with('.') {
                    continue;
                }
                if path.is_dir() {
                    out.push((rel, None));
                    stack.push(path);
                } else {
                    out.push((rel, Some(fs::read(&path).unwrap())));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn exporting_and_importing_gives_the_same_files_and_folders() {
        let (a, from) = home("from");
        from.add(&id("game/moves/jump"), WAIT.as_bytes(), false)
            .unwrap();
        from.add(&id("game/walk"), WAIT.as_bytes(), false).unwrap();
        from.mkdir(&id("game/empty")).unwrap();
        let out = a.0.join("out");
        let done = from.export(None, &out).unwrap();
        assert_eq!((done.templates, done.folders), (2, 3));
        let (_b, to) = home("to");
        let got = to.import(&out, None, OnTaken::Skip, false).unwrap();
        assert_eq!(got.added.len(), 2);
        assert_eq!(tree(&to.root), tree(&from.root));
        assert!(
            from.export(None, &out).is_err(),
            "won't write into what's there"
        );
    }

    #[test]
    fn one_bad_file_or_a_link_leaves_the_store_untouched() {
        let (a, store) = home("bad");
        store.add(&id("mine/keep"), WAIT.as_bytes(), false).unwrap();
        let before = tree(&store.root);
        let src = a.0.join("incoming");
        fs::create_dir_all(src.join("pack")).unwrap();
        fs::write(src.join("pack/good.toml"), WAIT).unwrap();
        fs::write(src.join("pack/bad.toml"), "format = 1\n").unwrap();
        assert!(store.import(&src, None, OnTaken::Skip, false).is_err());
        assert_eq!(tree(&store.root), before);

        fs::remove_file(src.join("pack/bad.toml")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", src.join("pack/link.toml")).unwrap();
            assert!(store.import(&src, None, OnTaken::Skip, false).is_err());
            assert_eq!(tree(&store.root), before);
            fs::remove_file(src.join("pack/link.toml")).unwrap();
        }
        // Too deep.
        let mut deep = src.join("pack");
        for i in 0..9 {
            deep = deep.join(format!("d{i}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("x.toml"), WAIT).unwrap();
        assert!(store.import(&src, None, OnTaken::Skip, false).is_err());
        assert_eq!(tree(&store.root), before);
    }

    #[test]
    fn a_taken_name_is_skipped_numbered_or_replaced() {
        let (a, store) = home("taken");
        store.add(&id("p/jump"), WAIT.as_bytes(), false).unwrap();
        let file = a.0.join("jump.toml");
        let other = WAIT.replace("1s", "2s");
        fs::write(&file, &other).unwrap();
        let into = id("p");
        let skip = store
            .import(&file, Some(&into), OnTaken::Skip, false)
            .unwrap();
        assert_eq!(skip.skipped, ["p/jump"]);
        let dry = store
            .import(&file, Some(&into), OnTaken::Number, true)
            .unwrap();
        assert_eq!(dry.added, ["p/jump 2"]);
        assert!(
            store.find(&id("p/jump 2")).unwrap().is_none(),
            "a dry run writes nothing"
        );
        store
            .import(&file, Some(&into), OnTaken::Number, false)
            .unwrap();
        assert!(store.find(&id("p/jump 2")).unwrap().is_some());
        store
            .import(&file, Some(&into), OnTaken::Replace, false)
            .unwrap();
        assert_eq!(store.load(&id("p/jump")).unwrap().bytes, other.as_bytes());
    }

    #[test]
    fn folders_rename_change_case_and_cant_move_into_themselves() {
        let (_a, store) = home("mv");
        store.add(&id("a/b/t"), WAIT.as_bytes(), false).unwrap();
        assert!(store.rename(&id("a"), &id("a/b/c")).is_err());
        store.rename(&id("a/b/t"), &id("a/b/T")).unwrap();
        assert_eq!(
            store.find(&id("a/b/t")).unwrap().unwrap().id.as_str(),
            "a/b/T"
        );
        store.rename(&id("a/b"), &id("z/moved")).unwrap();
        assert!(store.find(&id("z/moved/T")).unwrap().is_some());
        assert!(store.find(&id("a/b")).unwrap().is_none());
        store.add(&id("z/other"), WAIT.as_bytes(), false).unwrap();
        assert!(
            store.rename(&id("z/other"), &id("z/moved")).is_err(),
            "taken"
        );
        assert_eq!(store.mkdir(&id("x/y")).unwrap().as_str(), "x/y");
        assert!(
            store.mkdir(&id("z/other")).is_err(),
            "a template has that name"
        );
    }
}
