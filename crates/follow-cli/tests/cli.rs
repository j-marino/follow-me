//! Runs the real binary against a temporary config directory.
// Tests set up files directly; only saves need to be atomic.
#![allow(clippy::disallowed_methods)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_follow-me"))
        .env("FOLLOW_ME_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

const TAB_MACRO: &str = r#"{"format":1,"os":"linux","homed":false}
{"t":0,"e":"key","key":"ControlLeft","down":true}
{"t":1000,"e":"key","key":"KeyT","down":true}
{"t":2000,"e":"key","key":"KeyT","down":false}
{"t":3000,"e":"key","key":"ControlLeft","down":false}
{"t":500000,"e":"move_rel","dx":4,"dy":-2}
"#;

fn preset(home: &Path, name: &str) {
    let dir = home.join("presets").join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("preset.toml"),
        "start_delay_secs = 0\n[repeat]\ncount = 3\n",
    )
    .unwrap();
    fs::write(dir.join("recording.jsonl"), TAB_MACRO).unwrap();
}

#[test]
fn list_show_and_dry_run() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(stdout(&run(tmp.path(), &["list"])), "");
    preset(tmp.path(), "tabs");
    assert_eq!(stdout(&run(tmp.path(), &["list"])), "tabs\n");

    let show = stdout(&run(tmp.path(), &["show", "tabs"]));
    assert!(show.contains("count = 3"), "{show}");
    assert!(
        show.contains("plays recording: 0.500s, 5 events (4 key, 0 button, 1 move, 0 wheel)"),
        "{show}"
    );

    let dry = run(tmp.path(), &["play", "tabs", "--dry-run", "--speed", "2"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let text = stdout(&dry);
    assert!(text.contains("250000us"), "speed applies: {text}");
    assert!(text.contains(r#""key":"KeyT""#), "{text}");
    assert!(
        text.contains("dry run: 5 events over 0.250s; nothing was sent"),
        "{text}"
    );
}

#[test]
fn trim_keeps_a_backup_and_export_import_round_trips() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    let trim = run(tmp.path(), &["trim", "tabs", "--end", "2ms"]);
    assert!(trim.status.success(), "{}", stderr(&trim));
    let dir = tmp.path().join("presets/tabs");
    assert_eq!(
        fs::read_to_string(dir.join("recording.jsonl.bak")).unwrap(),
        TAB_MACRO
    );
    assert_eq!(
        fs::read_to_string(dir.join("recording.jsonl"))
            .unwrap()
            .lines()
            .count(),
        // The header, both presses and both releases: nothing's left held.
        5
    );

    let file = tmp.path().join("tabs.json");
    assert!(run(
        tmp.path(),
        &["export", "tabs", "-o", file.to_str().unwrap()]
    )
    .status
    .success());
    assert!(
        !run(tmp.path(), &["import", file.to_str().unwrap()])
            .status
            .success(),
        "must not overwrite"
    );
    assert!(run(
        tmp.path(),
        &["import", file.to_str().unwrap(), "--name", "copy"]
    )
    .status
    .success());
    assert_eq!(stdout(&run(tmp.path(), &["list"])), "copy\ntabs\n");
}

#[test]
fn rm_needs_confirmation_unless_told_otherwise() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    // stdin is empty here, which counts as "no".
    let output = Command::new(env!("CARGO_BIN_EXE_follow-me"))
        .env("FOLLOW_ME_HOME", tmp.path())
        .args(["rm", "tabs"])
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(stdout(&output).contains("kept"));
    assert!(tmp.path().join("presets/tabs").exists());
    assert!(run(tmp.path(), &["rm", "tabs", "--yes"]).status.success());
    assert!(!tmp.path().join("presets/tabs").exists());
}

#[test]
fn helpful_errors_and_bad_names() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = run(tmp.path(), &["play", "nope"]);
    assert!(!missing.status.success());
    assert!(
        stderr(&missing).contains("no preset named"),
        "{}",
        stderr(&missing)
    );

    assert!(!run(tmp.path(), &["show", "../../etc"]).status.success());

    preset(tmp.path(), "tabs");
    let zero = run(tmp.path(), &["play", "tabs", "--count", "0", "--dry-run"]);
    assert!(stderr(&zero).contains("--count must be at least 1"));

    let homed_needed = tmp.path().join("presets/tabs/preset.toml");
    fs::write(homed_needed, "mouse_mode = \"absolute\"\n").unwrap();
    let abs = run(tmp.path(), &["play", "tabs", "--dry-run"]);
    if cfg!(target_os = "linux") {
        assert!(stderr(&abs).contains("re-record"), "{}", stderr(&abs));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn play_refuses_to_run_without_input_capture() {
    use std::os::unix::fs::MetadataExt;
    if fs::metadata("/proc/self").unwrap().uid() == 0 {
        eprintln!("as root, capture reads devices directly; skipping");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    let out = Command::new(env!("CARGO_BIN_EXE_follow-me"))
        .env("FOLLOW_ME_HOME", tmp.path())
        .env("FOLLOW_ME_INPUT_HELPER", tmp.path().join("no-helper-here"))
        .args(["play", "tabs"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("input capture is needed for hotkeys and the panic stop"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn math_preset_plays_without_a_recording() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("presets/sample");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("preset.toml"),
        r#"
[repeat]
mode = "endless"

[[steps]]
action = "hold"
keys = ["KeyW"]
buttons = ["left"]
duration = "2s"

[[steps]]
action = "line"
dx = 100.0
dy = 0.0
duration = "100ms"
"#,
    )
    .unwrap();
    let show = stdout(&run(tmp.path(), &["show", "sample"]));
    assert!(show.contains("plays math steps"), "{show}");
    let dry = run(tmp.path(), &["play", "sample", "--dry-run"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let text = stdout(&dry);
    assert!(text.contains(r#""button":"left""#), "{text}");
    assert!(text.contains(r#""e":"move_rel""#), "{text}");
    assert!(
        text.contains("over 2.100s"),
        "dry run stops after one loop: {text}"
    );
}

#[test]
fn endless_conflicts_with_limits() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    assert!(
        !run(tmp.path(), &["play", "tabs", "--endless", "--count", "3"])
            .status
            .success()
    );
    assert!(run(tmp.path(), &["play", "tabs", "--endless", "--dry-run"])
        .status
        .success());
}

#[test]
fn chain_command_joins_presets_and_refuses_bad_ones() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    let ok = run(tmp.path(), &["chain", "both", "tabs:2", "tabs"]);
    assert!(ok.status.success(), "{}", stderr(&ok));
    assert!(
        stdout(&ok).contains("plays 2 parts, 1.500s per loop"),
        "{}",
        stdout(&ok)
    );
    assert!(
        stdout(&run(tmp.path(), &["show", "both"])).contains("plays a chain: 1.500s, 15 events")
    );
    assert!(run(tmp.path(), &["play", "both", "--dry-run"])
        .status
        .success());

    let missing = run(tmp.path(), &["chain", "bad", "nope"]);
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("nope"));
    assert_eq!(
        stdout(&run(tmp.path(), &["list"])),
        "both\ntabs\n",
        "a bad chain isn't saved"
    );

    let looped = run(tmp.path(), &["chain", "both", "both"]);
    assert!(
        stderr(&looped).contains("chain loop"),
        "{}",
        stderr(&looped)
    );
}

#[test]
fn image_command_validates_its_options() {
    let tmp = tempfile::tempdir().unwrap();
    let bad = tmp.path().join("bad.png");
    fs::write(&bad, "not an image").unwrap();
    let out = run(tmp.path(), &["image", "pic", bad.to_str().unwrap()]);
    assert!(stderr(&out).contains("readable PNG"), "{}", stderr(&out));
    assert_eq!(
        stdout(&run(tmp.path(), &["list"])),
        "",
        "a failed import leaves nothing"
    );
    let out = run(
        tmp.path(),
        &["image", "pic", bad.to_str().unwrap(), "--at", "nowhere"],
    );
    assert!(!out.status.success());
}

#[test]
fn trim_refuses_what_doesnt_play_from_the_recording() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "part");
    let steps = "[[steps]]\naction = \"wait\"\nduration = \"1s\"\n";
    let chain = "[[chain]]\npreset = \"part\"\n";
    for (name, plays) in [("chain", chain), ("steps", steps)] {
        preset(tmp.path(), name);
        let dir = tmp.path().join("presets").join(name);
        fs::write(dir.join("preset.toml"), plays).unwrap();
        let trim = run(tmp.path(), &["trim", name, "--start", "1ms"]);
        assert!(!trim.status.success(), "{name}");
        let kept = fs::read_to_string(dir.join("recording.jsonl")).unwrap();
        assert_eq!(kept, TAB_MACRO, "{name}");
    }
}

#[test]
fn an_import_nested_too_deeply_is_an_error_not_a_crash() {
    let tmp = tempfile::tempdir().unwrap();
    let nest = format!("{{{}=", ["a"; 79].join("."));
    let toml = format!("steps=[{}1{}]", nest.repeat(78), "}".repeat(78));
    let file = tmp.path().join("deep.json");
    fs::write(
        &file,
        format!(r#"{{"format":1,"name":"deep","preset":"{toml}","recording":""}}"#),
    )
    .unwrap();
    let import = run(tmp.path(), &["import", file.to_str().unwrap()]);
    assert_eq!(import.status.code(), Some(1), "{}", stderr(&import));
}

#[test]
fn a_trim_that_changes_nothing_keeps_the_backup() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    let first = run(tmp.path(), &["trim", "tabs", "--end", "2ms"]);
    assert!(first.status.success(), "{}", stderr(&first));
    let again = run(tmp.path(), &["trim", "tabs", "--end", "1m"]);
    assert!(again.status.success(), "{}", stderr(&again));
    let backup = tmp.path().join("presets/tabs/recording.jsonl.bak");
    assert_eq!(fs::read_to_string(backup).unwrap(), TAB_MACRO);
}

/// The README's command list, as `(subcommand path, flags)` for each form.
fn readme_commands() -> Vec<(Vec<String>, Vec<String>)> {
    let readme =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md")).unwrap();
    let block = readme
        .replace("\r\n", "\n")
        .split("## Command line\n```\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap()
        .to_string();
    let mut forms = Vec::new();
    for line in block.lines() {
        let line = line.strip_prefix("follow-me ").unwrap();
        // What follows a wide gap is a description.
        let line = line.split("   ").next().unwrap();
        // Alternatives, but not those inside brackets.
        let (mut segments, mut depth, mut start) = (Vec::new(), 0, 0);
        for (i, c) in line.char_indices() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                '|' if depth == 0 && line[..i].ends_with(' ') => {
                    segments.push(line[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        segments.push(line[start..].trim());
        let mut parent: Option<Vec<String>> = None;
        for segment in segments {
            let words: Vec<&str> = segment.split_whitespace().collect();
            let named: Vec<String> = words
                .iter()
                .take_while(|w| !w.starts_with(['<', '[', '-']))
                .map(|w| w.to_string())
                .collect();
            let path = match &parent {
                None => named,
                Some(first) if named.is_empty() => first.clone(),
                Some(first) => [&first[..first.len() - 1], &named[..]].concat(),
            };
            let flags = words
                .iter()
                .map(|w| w.trim_start_matches('['))
                .filter(|w| w.starts_with('-') && w.len() > 1)
                .map(|w| w.trim_end_matches(']').to_string())
                .collect();
            parent.get_or_insert_with(|| path.clone());
            forms.push((path, flags));
        }
    }
    forms
}

#[test]
fn the_readme_command_list_matches_the_program() {
    let tmp = tempfile::tempdir().unwrap();
    let help = |path: &[String]| {
        let mut args: Vec<&str> = path.iter().map(String::as_str).collect();
        args.push("--help");
        let out = run(tmp.path(), &args);
        assert!(
            out.status.success(),
            "follow-me {}: {}",
            path.join(" "),
            stderr(&out)
        );
        stdout(&out)
    };
    let forms = readme_commands();
    assert!(forms.len() > 30, "{forms:?}");
    for (path, flags) in &forms {
        let text = help(path);
        for flag in flags {
            assert!(
                text.contains(&format!("{flag} ")) || text.contains(&format!("{flag},")),
                "follow-me {} has no {flag}",
                path.join(" ")
            );
        }
    }
    // And every command is in the README.
    for parent in [
        vec![],
        vec!["templates".to_string()],
        vec!["hub".to_string()],
    ] {
        let text = help(&parent);
        let commands = text
            .split("Commands:\n")
            .nth(1)
            .unwrap()
            .split("\n\n")
            .next()
            .unwrap();
        for line in commands.lines() {
            let name = line.split_whitespace().next().unwrap();
            if name == "help" {
                continue;
            }
            let path = [&parent[..], &[name.to_string()]].concat();
            assert!(
                forms.iter().any(|(p, _)| p.starts_with(&path)),
                "the README doesn't list follow-me {}",
                path.join(" ")
            );
        }
    }
}

#[test]
fn hub_commands_edit_hub_toml_and_check_says_what_cant_be_used() {
    let tmp = tempfile::tempdir().unwrap();
    preset(tmp.path(), "tabs");
    let hub = || fs::read_to_string(tmp.path().join("hub.toml")).unwrap_or_default();

    let add = run(
        tmp.path(),
        &["hub", "add", "ctrl+alt+1", "tabs", "--replace"],
    );
    assert!(add.status.success(), "{}", stderr(&add));
    assert!(stdout(&add).contains("plays tabs"), "{}", stdout(&add));
    assert!(
        stdout(&add).contains("`follow-me hub on`"),
        "the hub starts off"
    );
    assert!(hub().contains("tabs"), "{}", hub());

    let missing = run(tmp.path(), &["hub", "add", "F13", "nope"]);
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("no preset named"));

    assert!(run(tmp.path(), &["hub", "on"]).status.success());
    let list = stdout(&run(tmp.path(), &["hub", "list"]));
    assert!(list.starts_with("hub on\n"), "{list}");
    assert!(list.contains("-> tabs"), "{list}");
    assert!(run(tmp.path(), &["hub", "check"]).status.success());

    // A mapping whose preset has gone can't be used: exit 1.
    fs::remove_dir_all(tmp.path().join("presets/tabs")).unwrap();
    let check = run(tmp.path(), &["hub", "check"]);
    assert_eq!(check.status.code(), Some(1));
    assert!(
        stdout(&check).contains("can't be used"),
        "{}",
        stdout(&check)
    );

    assert!(run(tmp.path(), &["hub", "rm", "Ctrl+Alt+1"])
        .status
        .success());
    assert!(!run(tmp.path(), &["hub", "rm", "Ctrl+Alt+1"])
        .status
        .success());
    assert!(run(tmp.path(), &["hub", "check"]).status.success());
    assert!(run(tmp.path(), &["hub", "off"]).status.success());
    assert!(stdout(&run(tmp.path(), &["hub", "list"])).starts_with("hub off\n"));
}
