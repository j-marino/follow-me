#[cfg(unix)]
use crate::templates::files::read_file;
use crate::templates::files::{interrupt::rename_after, move_to, Draft};
use crate::templates::{limits, Id, Kind, State, TemplateStore, STARTERS};
use std::fs;
use std::path::Path;

const WAIT: &str = "format = 1\n\n[[steps]]\naction = \"wait\"\nduration = \"1s\"\n";
const SCROLL: &str = "format = 1\n\n[[steps]]\naction = \"scroll\"\ndy = 1\n";

fn id(text: &str) -> Id {
    Id::parse(text).unwrap()
}

fn empty() -> (tempfile::TempDir, TemplateStore) {
    let tmp = tempfile::tempdir().unwrap();
    let store = TemplateStore::new(tmp.path());
    (tmp, store)
}

fn put(store: &TemplateStore, path: &str, bytes: &str) {
    let path = store.root().join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn remove(store: &TemplateStore, name: &str) -> anyhow::Result<String> {
    store.remove(&store.find_to_remove(&id(name))?)
}

/// Every path under `dir`, with each file's bytes.
fn everything(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if entry.file_type().unwrap().is_dir() {
                found.push((format!("{name}/"), Vec::new()));
                folders.push(path);
            } else {
                found.push((name, fs::read(&path).unwrap_or_default()));
            }
        }
    }
    found.sort();
    found
}

fn broken(store: &TemplateStore) -> Vec<String> {
    let scan = store.scan(None).unwrap();
    let broken = scan.entries.into_iter();
    broken
        .filter(|e| matches!(e.state, State::Broken(_)))
        .map(|e| e.id)
        .collect()
}

#[test]
fn each_name_rule_holds() {
    let long = "a".repeat(limits::PART_BYTES + 1);
    let wide = "é".repeat(31);
    let deep = ["a"; limits::PARTS + 1].join("/");
    let long_path = [format!("{}/", "a".repeat(50)).repeat(2), "b".repeat(49)].concat();
    #[rustfmt::skip]
    let refused = [
        ("", "can't be empty"),
        ("/etc/passwd", "not a path on this computer"),
        ("C:/Windows/x", "not a path on this computer"),
        ("C:x", "not a path on this computer"),
        ("a/b:stream", "not a path on this computer"),
        ("a\\b", "put / between folders"),
        ("..\\..\\x", "put / between folders"),
        ("../x", "can't have . or .."),
        ("a/../../x", "can't have . or .."),
        ("a/./b", "can't have . or .."),
        ("..", "can't have . or .."),
        ("a//b", "empty part"),
        ("a/", "empty part"),
        (".removed", "start with a dot"),
        ("a/.starter", "start with a dot"),
        ("a./b", "end with a dot"),
        ("a/b.", "end with a dot"),
        ("a/b ", "end with a space"),
        (" a", "start or end with a space"),
        ("shapes/star.toml", "leave off .toml"),
        ("x.TOML/y", "leave off .toml"),
        ("a*b", "use letters, digits"),
        ("a?b", "use letters, digits"),
        ("PROGRA~1", "use letters, digits"),
        ("a\0b", "use letters, digits"),
        ("a\u{1b}[31m", "use letters, digits"),
        ("a\u{202e}b", "use letters, digits"),
        ("CONIN$", "use letters, digits"),
        ("CON", "Windows reserves it"),
        ("prn", "Windows reserves it"),
        ("x/Aux", "Windows reserves it"),
        ("nul.txt", "Windows reserves it"),
        ("NUL .txt", "Windows reserves it"),
        ("com0", "Windows reserves it"),
        ("COM9", "Windows reserves it"),
        ("lpt1.a.b", "Windows reserves it"),
        ("COM¹", "Windows reserves it"),
        ("com²", "Windows reserves it"),
        ("LPT³", "Windows reserves it"),
        ("aux/x", "Windows reserves it"),
        (long.as_str(), "over 60 bytes"),
        (wide.as_str(), "over 60 bytes"),
        (deep.as_str(), "over 8 parts"),
        (long_path.as_str(), "over 150 bytes"),
    ];
    for (name, says) in refused {
        let error = format!("{:#}", Id::parse(name).expect_err(name));
        assert!(error.contains(says), "{name:?}: {error}");
    }

    let most = "a".repeat(limits::PART_BYTES);
    let deepest = ["a"; limits::PARTS].join("/");
    let longest = [format!("{}/", "a".repeat(50)).repeat(2), "b".repeat(48)].concat();
    for name in [
        "shapes/star",
        "example_game/do_action_x",
        "actions/scroll down then back up",
        "actions/double-click",
        "console",
        "COM10",
        "lpt",
        "v1.2/jump",
        "café/höhe",
        most.as_str(),
        deepest.as_str(),
        longest.as_str(),
    ] {
        assert_eq!(Id::parse(name).expect(name).as_str(), name);
    }
}

#[test]
fn adding_reserves_the_whole_namespace_ignoring_case() {
    let (_tmp, store) = empty();
    store.add(&id("Game/Jump"), WAIT.as_bytes(), false).unwrap();
    #[rustfmt::skip]
    let cases = [
        ("Game/Jump", "already taken"),
        ("game/JUMP", "already taken"),
        ("GAME", "is a folder"),
        ("game/jump/high", "is a template, so nothing can be inside it"),
    ];
    let before = everything(store.root());
    for (name, says) in cases {
        let error = format!(
            "{:#}",
            store
                .add(&id(name), SCROLL.as_bytes(), false)
                .expect_err(name)
        );
        assert!(error.contains(says), "{name}: {error}");
        assert_eq!(everything(store.root()), before, "{name}");
    }
    assert!(
        store.add(&id("game"), SCROLL.as_bytes(), true).is_err(),
        "a folder is never replaced"
    );

    let added = store
        .add(&id("GAME/run"), SCROLL.as_bytes(), false)
        .unwrap();
    assert_eq!(
        added.id.as_str(),
        "Game/run",
        "it joins the folder that's there"
    );
    assert_eq!(store.load(&id("game/RUN")).unwrap().id.as_str(), "Game/run");
}

#[test]
fn nothing_invalid_is_written() {
    let (_tmp, store) = empty();
    assert!(store
        .add(&id("new/folder/bad"), b"format = 1\n", false)
        .is_err());
    assert!(!store.root().exists());
}

#[test]
fn files_dropped_in_are_listed_whatever_their_extensions_case() {
    let (_tmp, store) = empty();
    put(&store, "mine/One.TOML", WAIT);
    put(
        &store,
        "mine/two.Toml",
        &format!("\u{feff}{}", SCROLL.replace('\n', "\r\n")),
    );
    put(&store, "mine/notes.txt", "not a template");
    put(&store, "mine/.hidden.toml", "not looked at");
    put(&store, "bad.toml", "format = 1\n");
    let scan = store.scan(None).unwrap();
    let ids: Vec<&str> = scan.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        ids,
        ["mine", "mine/One", "mine/two", "bad"],
        "folders first"
    );
    assert_eq!(
        broken(&store),
        ["bad"],
        "and a broken one doesn't stop the others"
    );
    assert_eq!(store.load(&id("MINE/one")).unwrap().bytes, WAIT.as_bytes());
}

#[cfg(target_os = "linux")]
#[test]
fn names_dropped_in_that_differ_only_in_case_are_all_broken() {
    let (_tmp, store) = empty();
    for path in [
        "a/Jump.toml",
        "a/jump.toml",
        "b/x.toml",
        "b/x/y.toml",
        "c/Z/1.toml",
        "c/z/2.toml",
        "d/ok.toml",
    ] {
        put(&store, path, WAIT);
    }
    assert_eq!(
        broken(&store),
        ["a/Jump", "a/jump", "b/x", "b/x", "c/Z", "c/z"]
    );
    assert!(format!("{:#}", store.load(&id("a/jump")).unwrap_err()).contains("rename one"));
    assert!(
        store.add(&id("a/JUMP"), SCROLL.as_bytes(), true).is_err(),
        "which is meant isn't guessed"
    );

    remove(&store, "a/jump").unwrap();
    assert_eq!(
        store.load(&id("a/jump")).unwrap().id.as_str(),
        "a/Jump",
        "removing one fixes it"
    );
    assert!(
        remove(&store, "b/x").is_err(),
        "a template and a folder of one name"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn names_dropped_in_that_windows_couldnt_hold_are_broken_not_used() {
    let (_tmp, store) = empty();
    for path in [
        "CON.toml",
        "a:b.toml",
        "a\\b.toml",
        "end..toml",
        "space .toml",
        "x.toml.toml",
        "\u{1b}[31m.toml",
    ] {
        put(&store, path, WAIT);
    }
    put(&store, "fine.toml", WAIT);
    put(
        &store,
        &format!("{}/too.toml", ["d"; limits::PARTS].join("/")),
        WAIT,
    );
    let deep = format!("{}/x.toml", ["e"; 30].join("/"));
    put(&store, &deep, WAIT);
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"caf\xe9.toml");
        fs::write(store.root().join(name), WAIT).unwrap();
    }
    let broken = broken(&store);
    assert_eq!(broken.len(), 10, "{broken:?}");
    assert!(!broken.contains(&"fine".to_string()));
}

#[test]
fn a_scan_stops_after_five_thousand_entries() {
    let (_tmp, store) = empty();
    fs::create_dir_all(store.root().join("many")).unwrap();
    for i in 0..limits::SCANNED {
        fs::write(store.root().join(format!("many/{i}.txt")), "").unwrap();
    }
    assert!(store.scan(None).unwrap().truncated, "the folder counts too");
    assert!(!store.scan(Some(&id("many"))).unwrap().truncated);
}

#[cfg(unix)]
#[test]
fn links_are_listed_and_never_followed() {
    use std::os::unix::fs::symlink;
    let (tmp, store) = empty();
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.toml"), WAIT).unwrap();
    put(&store, "real.toml", WAIT);
    symlink(outside.join("secret.toml"), store.root().join("file.toml")).unwrap();
    symlink(&outside, store.root().join("folder")).unwrap();
    symlink(
        outside.join("nothing.toml"),
        store.root().join("dangling.toml"),
    )
    .unwrap();
    symlink(store.root(), store.root().join("loop")).unwrap();

    let scan = store.scan(None).unwrap();
    let skipped = scan
        .entries
        .iter()
        .filter(|e| matches!(e.state, State::Skipped))
        .count();
    assert_eq!(
        (skipped, scan.entries.len()),
        (4, 5),
        "and nothing's listed through one"
    );

    let before = everything(&outside);
    for name in ["file", "folder", "folder/secret", "dangling", "loop/real"] {
        assert!(store.load(&id(name)).is_err(), "{name}");
        assert!(
            store.add(&id(name), SCROLL.as_bytes(), true).is_err(),
            "{name}"
        );
        assert!(store.find_to_remove(&id(name)).is_err(), "{name}");
    }
    assert!(store
        .add(&id("folder/new/deeper"), WAIT.as_bytes(), false)
        .is_err());
    assert!(store.scan(Some(&id("folder"))).is_err());
    assert_eq!(everything(&outside), before);
}

#[cfg(unix)]
#[test]
fn the_root_itself_may_be_a_link() {
    let (tmp, store) = empty();
    let elsewhere = tmp.path().join("synced");
    fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, store.root()).unwrap();
    store.install_starters().unwrap();
    store.add(&id("mine/wait"), WAIT.as_bytes(), false).unwrap();
    assert!(elsewhere.join("mine/wait.toml").is_file());
    assert!(store.load(&id("shapes/star")).is_ok());
}

#[cfg(unix)]
#[test]
fn removed_is_never_reached_through_a_link() {
    use std::os::unix::fs::symlink;
    let (tmp, store) = empty();
    put(&store, "keep.toml", WAIT);
    let outside = tmp.path().join("outside");
    fs::create_dir_all(outside.join("20200101-000000-1")).unwrap();
    fs::write(outside.join("20200101-000000-1/template.toml"), WAIT).unwrap();
    symlink(&outside, store.root().join(".removed")).unwrap();
    let before = everything(&outside);
    assert!(store.removed().is_err());
    assert!(store.restore("20200101-000000-1", None).is_err());
    assert!(store.empty_removed().is_err());
    assert!(remove(&store, "keep").is_err());
    assert_eq!(everything(&outside), before);
    assert!(store.root().join("keep.toml").is_file());
}

#[cfg(unix)]
#[test]
fn emptying_removed_deletes_links_and_not_what_they_point_to() {
    let (tmp, store) = empty();
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), "kept").unwrap();
    put(&store, "gone/t.toml", WAIT);
    std::os::unix::fs::symlink(&outside, store.root().join("gone/link")).unwrap();
    remove(&store, "gone").unwrap();
    assert_eq!(store.empty_removed().unwrap(), 1);
    assert_eq!(fs::read_to_string(outside.join("kept")).unwrap(), "kept");
}

#[cfg(unix)]
#[test]
fn only_ordinary_files_are_opened() {
    let (_tmp, store) = empty();
    fs::create_dir_all(store.root()).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(store.root().join("pipe.toml"))
        .status();
    assert!(made.unwrap().success());
    let root = store.root().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    // On a thread, as opening a pipe would wait for ever.
    std::thread::spawn(move || tx.send(read_file(&root.join("pipe.toml")).is_err()));
    let refused = rx.recv_timeout(std::time::Duration::from_secs(5));
    assert_eq!(refused, Ok(true));
    assert_eq!(broken(&store), ["pipe"]);
    assert!(
        format!("{:#}", store.load(&id("pipe")).unwrap_err()).contains("isn't an ordinary file")
    );
}

#[cfg(unix)]
#[test]
fn what_the_store_writes_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let store = TemplateStore::new(&tmp.path().join("config"));
    store.install_starters().unwrap();
    store.add(&id("mine/wait"), WAIT.as_bytes(), false).unwrap();
    remove(&store, "shapes/star").unwrap();
    let config = tmp.path().join("config");
    for (name, _) in everything(&config) {
        let mode = fs::metadata(config.join(&name))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode,
            if name.ends_with('/') { 0o700 } else { 0o600 },
            "{name}"
        );
    }
}

#[test]
fn replacing_keeps_the_old_one_in_removed() {
    let (_tmp, store) = empty();
    put(&store, "mine/Wait.TOML", WAIT);
    let added = store
        .add(&id("mine/wait"), SCROLL.as_bytes(), true)
        .unwrap();
    assert_eq!(
        fs::read(store.root().join("mine/Wait.TOML")).unwrap(),
        SCROLL.as_bytes()
    );
    let entry = added.replaced.unwrap();
    assert!(store.restore(&entry, None).is_err(), "its name is taken");
    store.restore(&entry, Some(&id("mine/old"))).unwrap();
    assert_eq!(store.load(&id("mine/old")).unwrap().bytes, WAIT.as_bytes());
}

#[test]
fn removing_then_restoring_gives_identical_bytes() {
    let (_tmp, store) = empty();
    let odd = format!("\u{feff}# mine\r\n{}", WAIT.replace('\n', "\r\n"));
    put(&store, "Mine/Odd.TOML", &odd);
    put(&store, "Mine/broken.toml", "not toml");
    put(&store, "Mine/inner/notes.txt", "kept with its folder");
    let before = everything(store.root());
    for name in ["mine/odd", "mine/broken", "MINE"] {
        let entry = remove(&store, name).unwrap();
        assert!(store.find(&id(name)).unwrap().is_none(), "{name}");
        let listed = store.removed().unwrap();
        assert_eq!(
            (listed.len(), listed[0].entry.as_str()),
            (1, entry.as_str())
        );
        let kind = if name == "MINE" {
            Kind::Folder
        } else {
            Kind::Template
        };
        assert_eq!(listed[0].was.as_ref().unwrap().1, kind);
        store.restore(&entry, None).unwrap();
        let mut after = everything(store.root());
        after.retain(|(path, _)| !path.starts_with(".removed"));
        assert_eq!(after, before, "{name}");
    }
}

#[test]
fn removed_lists_oldest_first_however_many() {
    let (_tmp, store) = empty();
    let mut entries = Vec::new();
    for i in 0..12 {
        put(&store, &format!("t{i}.toml"), WAIT);
        entries.push(remove(&store, &format!("t{i}")).unwrap());
    }
    let listed: Vec<String> = store
        .removed()
        .unwrap()
        .into_iter()
        .map(|r| r.entry)
        .collect();
    assert_eq!(listed, entries);
}

#[test]
fn a_tampered_record_cant_restore_outside_the_store() {
    let deep = format!("path = {}{}", "[".repeat(900), "]".repeat(900));
    let long = format!("path = \"{}.toml\"", "a".repeat(5000));
    #[rustfmt::skip]
    let records = [
        "path = \"../../escaped.toml\"", "path = \"/tmp/escaped.toml\"", "path = \"C:/escaped.toml\"",
        "path = '..\\..\\escaped.toml'", "path = \".removed/x.toml\"", "path = \"CON.toml\"",
        "path = \"no extension\"", "path = 5", "", "path = \"a.toml\"\nextra = 1", deep.as_str(), long.as_str(),
    ];
    for record in records {
        let (tmp, store) = empty();
        put(&store, ".removed/20200101-000000-1/template.toml", WAIT);
        put(&store, ".removed/20200101-000000-1/removed.toml", record);
        let before = everything(tmp.path());
        assert!(
            store.restore("20200101-000000-1", None).is_err(),
            "{record:.60}"
        );
        assert!(store.removed().unwrap()[0].was.is_err(), "{record:.60}");
        assert_eq!(everything(tmp.path()), before, "{record:.60}");
    }
    let (_tmp, store) = empty();
    for entry in [
        "",
        ".",
        "..",
        "../..",
        "..\\..",
        "/",
        "20200101-000000-9",
        "x\u{1b}",
    ] {
        assert!(store.restore(entry, None).is_err(), "{entry}");
    }
}

#[test]
fn restoring_never_replaces_and_never_buries() {
    let (_tmp, store) = empty();
    put(&store, "f/g/h/t.toml", WAIT);
    let entry = remove(&store, "f").unwrap();
    let deep = id(&["x"; 6].join("/"));
    assert!(format!("{:#}", store.restore(&entry, Some(&deep)).unwrap_err()).contains("less deep"));
    assert!(store.find(&id("x")).unwrap().is_none());

    put(&store, "F/other.toml", SCROLL);
    let before = everything(store.root());
    assert!(format!("{:#}", store.restore(&entry, None).unwrap_err()).contains("--as"));
    assert_eq!(everything(store.root()), before);
    store.restore(&entry, Some(&id("a/b"))).unwrap();
    assert!(store.load(&id("a/b/g/h/t")).is_ok());
}

#[test]
fn a_folder_too_deep_to_delete_safely_isnt() {
    let (_tmp, store) = empty();
    put(&store, &format!("deep/{}/t.txt", ["d"; 80].join("/")), "");
    remove(&store, "deep").unwrap();
    assert!(format!("{:#}", store.empty_removed().unwrap_err()).contains("delete it by hand"));
    assert_eq!(store.removed().unwrap().len(), 1);
}

#[test]
fn no_write_or_move_replaces_whats_there() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    fs::write(at("taken"), "theirs").unwrap();
    fs::write(at("mine"), "mine").unwrap();
    assert!(Draft::write(tmp.path(), b"mine")
        .unwrap()
        .put(&at("taken"))
        .is_err());
    assert!(move_to(&at("mine"), &at("taken")).is_err());
    fs::create_dir(at("empty")).unwrap();
    fs::create_dir(at("folder")).unwrap();
    assert!(
        move_to(&at("folder"), &at("empty")).is_err(),
        "even an empty folder"
    );
    let left = everything(tmp.path());
    let names: Vec<&str> = left.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["empty/", "folder/", "mine", "taken"]);
    assert_eq!(fs::read_to_string(at("taken")).unwrap(), "theirs");
}

#[cfg(unix)]
#[test]
fn a_file_given_as_a_link_is_refused_as_one() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("real.toml"), WAIT).unwrap();
    let link = tmp.path().join("link.toml");
    std::os::unix::fs::symlink(tmp.path().join("real.toml"), &link).unwrap();
    assert!(format!("{:#}", read_file(&link).unwrap_err()).contains("is a link"));
}

/// Each operation, stopped between its write and each rename it makes.
#[test]
fn an_interrupted_change_loses_nothing() {
    type Change = fn(&TemplateStore, &str) -> bool;
    #[rustfmt::skip]
    let changes: [(&str, usize, Change); 5] = [
        ("add", 1, |s, _| s.add(&id("mine/new"), SCROLL.as_bytes(), false).is_ok()),
        ("replace", 3, |s, _| s.add(&id("mine/wait"), SCROLL.as_bytes(), true).is_ok()),
        ("remove", 2, |s, _| remove(s, "mine/wait").is_ok()),
        ("remove folder", 2, |s, _| remove(s, "mine").is_ok()),
        ("restore", 1, |s, entry| s.restore(entry, None).is_ok()),
    ];
    for (what, renames, change) in changes {
        for after in 0..renames {
            let (_tmp, store) = empty();
            put(&store, "mine/wait.toml", WAIT);
            put(&store, "gone.toml", SCROLL);
            let entry = remove(&store, "gone").unwrap();
            let before = everything(store.root());
            rename_after(after);
            assert!(!change(&store, &entry), "{what} after {after}");
            assert_eq!(everything(store.root()), before, "{what} after {after}");
            assert!(change(&store, &entry), "{what} works again after {after}");
        }
    }
}

#[test]
fn what_a_killed_add_leaves_can_be_replaced() {
    let (_tmp, store) = empty();
    put(&store, "mine/new.toml", "");
    put(&store, "mine/.writing-1-0.tmp", WAIT);
    assert_eq!(broken(&store), ["mine/new"]);
    store.add(&id("mine/new"), WAIT.as_bytes(), true).unwrap();
    assert!(broken(&store).is_empty());
}

#[test]
fn starters_are_copied_once_and_a_deleted_one_never_comes_back() {
    let (_tmp, store) = empty();
    store.install_starters().unwrap();
    assert_eq!(store.unchanged_starters().len(), STARTERS.len());
    remove(&store, "shapes/star").unwrap();
    remove(&store, "actions").unwrap();
    store.empty_removed().unwrap();
    let after = everything(store.root());

    store.install_starters().unwrap();
    assert_eq!(everything(store.root()), after, "a restart writes nothing");
    store
        .install(&[
            ("shapes/star", WAIT),
            ("shapes/spiral", WAIT),
            ("new/one", WAIT),
        ])
        .unwrap();
    assert_eq!(everything(store.root()), after, "and nor does a newer set");
    assert_eq!(store.unchanged_starters().len(), STARTERS.len() - 7);
}

#[test]
fn a_folder_from_before_templates_counts_as_new_and_keeps_its_own() {
    let (_tmp, store) = empty();
    put(&store, "Shapes/STAR.toml", WAIT);
    put(&store, "actions", "a file in the way");
    store.install_starters().unwrap();
    assert_eq!(
        store.load(&id("shapes/star")).unwrap().bytes,
        WAIT.as_bytes()
    );
    assert!(store.load(&id("shapes/circle")).is_ok());
    assert_eq!(
        store.unchanged_starters().len(),
        11,
        "not the star, nor any action"
    );
    assert!(store.root().join(".starter").is_file());
}

#[test]
fn a_cut_short_first_copy_is_finished_next_time() {
    let (_tmp, store) = empty();
    rename_after(4);
    assert!(store.install_starters().is_err());
    assert!(!store.root().join(".starter").exists());
    store.install_starters().unwrap();
    assert_eq!(store.unchanged_starters().len(), STARTERS.len());
}

#[test]
fn only_bytes_that_match_count_as_unchanged() {
    let (_tmp, store) = empty();
    store.install_starters().unwrap();
    let (name, text) = STARTERS[0];
    put(&store, &format!("{name}.toml"), &text.replace('\n', "\r\n"));
    put(&store, "mine/circle.toml", text);
    let unchanged = store.unchanged_starters();
    assert!(!unchanged.contains(&name));
    assert_eq!(unchanged.len(), STARTERS.len() - 1);
    assert!(store.unchanged_starter(name).is_none());
    assert!(store.unchanged_starter("mine/circle").is_none());
}
