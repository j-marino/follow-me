//! `follow-me templates`, run as the real binary on a folder of its own.
// Tests set up files directly; only saves need to be atomic.
#![allow(clippy::disallowed_methods)]

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(30);
const WAIT: &str = "format = 1\n\n[[steps]]\naction = \"wait\"\nduration = \"1s\"\n";

struct Home {
    tmp: tempfile::TempDir,
}

/// What a run printed and how it exited.
struct Ran {
    code: Option<i32>,
    out: String,
    err: String,
}

impl From<Output> for Ran {
    fn from(output: Output) -> Self {
        Ran {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }
}

impl Home {
    fn new() -> Self {
        Home {
            tmp: tempfile::tempdir().unwrap(),
        }
    }

    /// An empty `FOLLOW_ME_HOME`, apart from what a test makes in it.
    fn config(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn work(&self) -> &Path {
        self.tmp.path()
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env("FOLLOW_ME_HOME", self.config())
            .current_dir(self.work());
        command
    }

    fn run(&self, args: &[&str]) -> Ran {
        self.pipe(args, b"")
    }

    fn pipe(&self, args: &[&str], input: &[u8]) -> Ran {
        let mut command = self.command(env!("CARGO_BIN_EXE_follow-me"));
        command.args(args);
        within_time(command, input)
    }

    fn templates(&self, args: &[&str]) -> Ran {
        self.run(&[&["templates"], args].concat())
    }

    fn ok(&self, args: &[&str]) -> String {
        let ran = self.templates(args);
        assert_eq!(ran.code, Some(0), "{args:?}: {}", ran.err);
        ran.out
    }

    fn template(&self, id: &str) -> PathBuf {
        self.config().join("templates").join(format!("{id}.toml"))
    }

    fn ids(&self) -> Vec<String> {
        let json: serde_json::Value = serde_json::from_str(&self.ok(&["list", "--json"])).unwrap();
        let rows = json.as_array().unwrap().iter();
        rows.map(|row| row["id"].as_str().unwrap().to_string())
            .collect()
    }
}

/// Runs it, killing it if it hangs.
fn within_time(mut command: Command, input: &[u8]) -> Ran {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    // It can stop reading at the size limit, so a failed write is fine.
    std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        out.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        err.read_to_end(&mut bytes).unwrap();
        bytes
    });
    let began = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if began.elapsed() > TIMEOUT {
            child.kill().unwrap();
            panic!("it hung: {command:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Ran::from(Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    })
}

fn repo_file(id: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../templates/{id}.toml"))
}

fn built_in_ids() -> Vec<&'static str> {
    follow_core::templates::STARTERS
        .iter()
        .map(|(id, _)| *id)
        .collect()
}

#[test]
fn a_new_install_lists_all_18_exactly_as_in_the_repo() {
    let home = Home::new();
    let mut listed = home.ids();
    let mut expected = built_in_ids();
    listed.sort();
    expected.sort();
    assert_eq!(listed, expected);
    assert_eq!(listed.len(), 18);
    for id in expected {
        assert_eq!(
            fs::read(home.template(id)).unwrap(),
            fs::read(repo_file(id)).unwrap(),
            "{id}"
        );
    }
    assert_eq!(home.ok(&["validate", "--all"]), "18 ok, 0 broken\n");
}

#[test]
fn a_deleted_one_stays_gone_and_the_repos_file_brings_it_back() {
    let home = Home::new();
    assert!(home
        .ok(&["rm", "shapes/star"])
        .starts_with("removed shapes/star"));
    assert_eq!(
        home.ok(&["empty-removed", "--yes"]),
        "deleted 1 from Removed, for good\n"
    );
    for _restart in 0..3 {
        let ids = home.ids();
        assert!(!ids.contains(&"shapes/star".to_string()), "{ids:?}");
        assert_eq!(ids.len(), 17);
    }
    assert_eq!(home.ok(&["removed"]), "");

    fs::copy(repo_file("shapes/star"), home.template("shapes/star")).unwrap();
    assert!(home.ids().contains(&"shapes/star".to_string()));
    home.ok(&["use", "shapes/star", "star"]);
}

#[test]
fn deleting_both_folders_is_real_too() {
    let home = Home::new();
    home.ok(&["rm", "shapes", "--yes"]);
    home.ok(&["rm", "ACTIONS", "--yes"]);
    home.ok(&["empty-removed", "--yes"]);
    assert_eq!(home.ok(&["list"]), "");
    assert_eq!(home.ok(&["list", "--json"]), "[]\n");
}

/// The route at the top of the schema, as it's written there.
fn route() -> Vec<Vec<String>> {
    let schema = follow_core::templates::schema();
    let block = schema
        .split("```sh\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    block
        .lines()
        .map(|line| {
            let line = line.split('#').next().unwrap();
            let words = line.split_whitespace().skip(1);
            words.map(String::from).collect()
        })
        .collect()
}

fn follow_the_route(from_stdin: bool) {
    let home = Home::new();
    let route = route();
    assert_eq!(route.len(), 5);
    let example = home.ok(&["schema", "--example"]);
    fs::write(home.work().join("draft.toml"), &example).unwrap();
    let mut last = String::new();
    for step in &route {
        let args: Vec<&str> = step
            .iter()
            .map(|word| {
                if from_stdin && word == "draft.toml" {
                    "-"
                } else {
                    word.as_str()
                }
            })
            .collect();
        let input = if args.contains(&"-") {
            example.as_bytes()
        } else {
            &b""[..]
        };
        let ran = home.pipe(&args, input);
        assert_eq!(ran.code, Some(0), "{args:?}: {}", ran.err);
        assert!(!ran.err.contains("error"), "{args:?}: {}", ran.err);
        last = ran.out;
    }
    assert!(last.contains("over 2.010s; nothing was sent"), "{last}");
    assert_eq!(
        last.matches(r#""button":"left","down":true"#).count(),
        2,
        "{last}"
    );
    assert_eq!(
        fs::read_to_string(home.template("example_game/do_action_x")).unwrap(),
        example
    );
    assert_eq!(home.ok(&["show", "example_game/do_action_x"]), example);

    let preset = fs::read_to_string(home.config().join("presets/do-action-x/preset.toml")).unwrap();
    let preset = follow_core::preset::Preset::parse(&preset).unwrap();
    assert_eq!(preset.units_per_degree, Some(6.667));
    assert_eq!(preset.start_delay_secs, 3, "from Settings");
    assert_eq!(preset.repeat, Default::default());
    assert_eq!(preset.safety, Default::default());
}

#[test]
fn the_agents_five_commands_work_from_a_file() {
    follow_the_route(false);
}

#[test]
fn the_agents_five_commands_work_from_stdin() {
    follow_the_route(true);
}

#[test]
fn the_readme_has_the_route_word_for_word() {
    let readme =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md")).unwrap();
    let schema = follow_core::templates::schema();
    let block = schema
        .split("```sh\n")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    assert!(readme.replace("\r\n", "\n").contains(block));
}

#[test]
fn a_file_copied_in_is_listed_and_works() {
    let home = Home::new();
    home.ok(&["list"]);
    let path = home.template("example_game/do_action_x");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, home.ok(&["schema", "--example"])).unwrap();
    let list = home.ok(&["list", "example_game"]);
    assert!(list.starts_with("example_game/do_action_x  ok"), "{list}");
    assert!(list.contains("2.010s  Walk forward"), "{list}");
    assert_eq!(list.lines().count(), 1);
    home.ok(&["use", "Example_Game/DO_ACTION_X", "copied"]);
}

#[test]
fn a_file_copied_in_before_the_first_run_is_listed_with_the_starters() {
    let home = Home::new();
    fs::create_dir_all(home.config().join("templates/mine")).unwrap();
    fs::write(home.template("mine/wait"), WAIT).unwrap();
    let ids = home.ids();
    assert!(ids.contains(&"mine/wait".to_string()));
    assert_eq!(ids.len(), 19);
}

#[test]
fn schema_example_validates() {
    let home = Home::new();
    let example = home.ok(&["schema", "--example"]);
    let ran = home.pipe(&["templates", "validate", "-"], example.as_bytes());
    assert_eq!(
        (ran.code, ran.out.as_str()),
        (Some(0), "stdin: ok, 2.010s\n")
    );
    assert!(
        ran.err.starts_with("warning: its units_per_degree, 6.667"),
        "{}",
        ran.err
    );
    assert!(
        !home.config().exists(),
        "and checking a draft writes nothing"
    );
}

#[test]
fn errors_name_the_file_line_and_step_and_say_how_to_fix_them() {
    let home = Home::new();
    let w = "format = 1\n\n[[steps]]\naction = \"wait\"\nduration = \"1s\"\n\n[[steps]]\naction = \"tap\"\n\n\n\nkeys = [\"W\"]\n";
    // As in the plan: the setting is on line 31, in step 4.
    let scrolls = "[[steps]]\naction = \"scroll\"\n".repeat(3);
    let last = "[[steps]]\naction = \"wait\"\nduration = \"1s\"\ndescription = \"late\"\n";
    let misplaced = format!("format = 1\n{}{scrolls}{last}", "\n".repeat(20));
    let ran = home.pipe(&["templates", "validate", "-"], w.as_bytes());
    assert_eq!(ran.code, Some(1));
    assert_eq!(
        ran.err,
        "error: stdin:12: step 2 (tap): unknown key \"W\". Did you mean \"KeyW\"?\n"
    );
    assert_eq!(ran.out, "");

    fs::write(home.work().join("a.toml"), &misplaced).unwrap();
    let ran = home.templates(&["validate", "a.toml"]);
    assert_eq!(ran.code, Some(1));
    assert_eq!(
        ran.err,
        "error: a.toml:31: step 4 (wait): unknown setting `description`. File settings go above the first [[steps]]\n"
    );
}

#[test]
fn every_problem_gets_its_own_error_line() {
    let home = Home::new();
    let text =
        "format = 1\n[[steps]]\naction = \"tap\"\nkeys = [\"W\"]\n[[steps]]\naction = \"wait\"\n";
    fs::write(home.work().join("two.toml"), text).unwrap();
    let expected = "error: two.toml:4: step 1 (tap): unknown key \"W\". Did you mean \"KeyW\"?\n\
error: two.toml:5: step 2 (wait): `duration` is missing. Add duration = \"1s\"\n";
    for args in [
        &["validate", "two.toml"][..],
        &["add", "mine/two", "two.toml"],
    ] {
        let ran = home.templates(args);
        assert_eq!(
            (ran.code, ran.err.as_str()),
            (Some(1), expected),
            "{args:?}"
        );
    }
    assert!(!home.config().join("templates/mine").exists());
}

#[test]
fn exit_codes_are_0_for_success_1_for_failure_and_2_for_bad_arguments() {
    let home = Home::new();
    fs::write(home.work().join("ok.toml"), WAIT).unwrap();
    fs::write(home.work().join("bad.toml"), "format = 1\n").unwrap();
    let turn = "format = 1\n[[steps]]\naction = \"turn\"\nyaw = 9\nduration = \"1s\"\n";
    fs::write(home.work().join("turn.toml"), turn).unwrap();
    #[rustfmt::skip]
    let cases: &[(&[&str], i32, &str)] = &[
        (&["schema"], 0, ""),
        (&["list"], 0, ""),
        (&["list", "shapes"], 0, ""),
        (&["list", "nowhere"], 1, "no template or folder is called \"nowhere\""),
        (&["list", "shapes/star"], 1, "is a template rather than a folder"),
        (&["list", "../.."], 2, "can't have . or .."),
        (&["show", "Shapes/STAR"], 0, ""),
        (&["show", "shapes"], 1, "is a folder"),
        (&["show", "shapes/nope"], 1, "`follow-me templates list` shows what there is"),
        (&["show", "shapes/star.toml"], 2, "leave off .toml"),
        (&["show"], 2, "required"),
        (&["validate", "ok.toml"], 0, ""),
        (&["validate", "bad.toml"], 1, "error: bad.toml:1: a template needs at least one step"),
        (&["validate", "missing.toml"], 1, "can't read missing.toml"),
        (&["validate", "."], 1, "isn't an ordinary file"),
        (&["validate"], 2, "required"),
        (&["validate", "ok.toml", "--all"], 2, "cannot be used with"),
        (&["add", "mine/ok", "ok.toml"], 0, ""),
        (&["add", "MINE/OK", "ok.toml"], 1, "already taken. Choose another id, or use --replace"),
        (&["add", "mine", "ok.toml", "--replace"], 1, "is a folder"),
        (&["add", "mine/ok/x", "ok.toml"], 1, "nothing can be inside it"),
        (&["add", "mine/ok", "ok.toml", "--replace"], 0, ""),
        (&["add", "CON", "ok.toml"], 2, "Windows reserves it"),
        (&["add", "a\\b", "ok.toml"], 2, "put / between folders"),
        (&["add", "mine/x"], 2, "required"),
        (&["add", "mine/x", "ok.toml", "--steps", "1"], 2, "cannot be used with"),
        (&["add", "mine/x", "--steps", "1"], 2, "--from-preset"),
        (&["add", "mine/x", "--from-preset", "p", "--steps", "3-1"], 2, "such as 2-4,6"),
        (&["add", "mine/x", "--from-preset", "nope"], 1, "no preset named"),
        (&["add", "mine/turn", "turn.toml"], 0, "warning: it turns with no calibration"),
        (&["use", "mine/ok", "waiting"], 0, ""),
        (&["use", "mine/ok", "waiting"], 1, "already exists: choose another name"),
        (&["use", "mine/ok", "../up"], 2, "can't be used as a name"),
        (&["use", "mine/ok", "NUL"], 2, "Windows reserves it"),
        (&["use", "mine/turn", "t"], 1, "--units-per-degree 6.667"),
        (&["use", "mine/turn", "t", "--units-per-degree", "0"], 2, "above 0"),
        (&["use", "mine/turn", "t", "--units-per-degree", "999999"], 1, "give a smaller --units-per-degree"),
        (&["use", "mine/turn", "t", "--units-per-degree", "5"], 0, ""),
        (&["use", "mine/nope", "x"], 1, "no template or folder"),
        (&["rm", "mine"], 2, "run it again with --yes"),
        (&["rm", "mine/nope"], 1, "no template or folder"),
        (&["rm", ".removed"], 2, "start with a dot"),
        (&["restore", "../../x"], 1, "nothing in Removed"),
        (&["restore", "20200101-000000-1", "--as", "a:b"], 2, "not a path on this computer"),
        (&["empty-removed"], 2, "run it again with --yes"),
        (&["removed"], 0, ""),
        (&["validate", "--all"], 0, ""),
        (&["nonsense"], 2, "unrecognized"),
    ];
    for (args, code, says) in cases {
        let ran = home.templates(args);
        assert_eq!(ran.code, Some(*code), "{args:?}: {}", ran.err);
        assert!(ran.err.contains(says), "{args:?}: {}", ran.err);
        if *code != 0 {
            assert_eq!(ran.out, "", "{args:?}: errors go to stderr");
        } else {
            assert!(!ran.err.contains("error"), "{args:?}: {}", ran.err);
        }
    }
    fs::write(home.template("mine/broken"), "format = 1\n").unwrap();
    let all = home.templates(&["validate", "--all"]);
    assert_eq!(all.code, Some(1));
    assert_eq!(all.out, "20 ok, 1 broken\n");
    assert!(all.err.contains("broken.toml:1: "), "{}", all.err);
    assert!(home.ok(&["list"]).contains("broken"), "listing still works");
}

#[test]
fn steps_2_to_3_of_a_preset_are_saved_exactly() {
    let home = Home::new();
    let steps = r#"units_per_degree = 4.5
[[steps]]
action = "tap"
keys = ["KeyA"]

[[steps]]
action = "together"
steps = [{ action = "hold", keys = ["KeyW"], duration = "1s" }, { action = "line", dx = 5.25, dy = -1, duration = "90ms" }]

[[steps]]
action = "repeat"
count = 3
steps = [{ action = "scroll", dy = -2 }]

[[steps]]
action = "turn"
yaw = 12.5
duration = "1s"
"#;
    let dir = home.config().join("presets/x");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("preset.toml"), steps).unwrap();
    let preset = follow_core::preset::Preset::parse(steps).unwrap();
    let saved = |id: &str| {
        follow_core::templates::parse(id, &fs::read(home.template(id)).unwrap()).unwrap()
    };

    home.ok(&["add", "mine/part", "--from-preset", "x", "--steps", "2-3"]);
    assert_eq!(saved("mine/part").steps, preset.steps[1..3]);
    assert_eq!(
        saved("mine/part").units_per_degree,
        None,
        "no turn, so no calibration"
    );

    home.ok(&["add", "mine/some", "--from-preset", "x", "--steps", "4,1"]);
    assert_eq!(
        saved("mine/some").steps,
        [preset.steps[0].clone(), preset.steps[3].clone()],
        "in order"
    );
    assert_eq!(saved("mine/some").units_per_degree, Some(4.5));

    home.ok(&["add", "mine/all", "--from-preset", "x"]);
    assert_eq!(saved("mine/all").steps, preset.steps);

    let past = home.templates(&["add", "mine/past", "--from-preset", "x", "--steps", "2-9"]);
    assert_eq!(past.code, Some(2));
    assert!(
        past.err.contains("give numbers from 1 to 4"),
        "{}",
        past.err
    );
    assert_eq!(
        fs::read_to_string(dir.join("preset.toml")).unwrap(),
        steps,
        "the preset is untouched"
    );
}

#[test]
fn only_a_presets_own_steps_can_be_saved() {
    let home = Home::new();
    let positioned = "mouse_mode = \"absolute\"\n[[steps]]\naction = \"move_to\"\nx = 5\ny = 6\n\n[[steps]]\naction = \"line\"\ndx = 9\ndy = 0\nduration = \"1s\"\n";
    let chain = "[[chain]]\npreset = \"positioned\"\n[[steps]]\naction = \"scroll\"\n";
    for (name, text) in [("positioned", positioned), ("chain", chain), ("empty", "")] {
        let dir = home.config().join("presets").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("preset.toml"), text).unwrap();
    }
    for (name, says) in [
        ("chain", "a chain has no steps of its own"),
        ("empty", "no math steps to save"),
    ] {
        let ran = home.templates(&["add", "mine/x", "--from-preset", name]);
        assert_eq!(ran.code, Some(1), "{name}");
        assert!(ran.err.contains(says), "{name}: {}", ran.err);
    }
    let loose = home.templates(&[
        "add",
        "mine/loose",
        "--from-preset",
        "positioned",
        "--steps",
        "2",
    ]);
    assert_eq!(loose.code, Some(0));
    assert!(
        loose.err.contains("start from wherever the pointer is"),
        "{}",
        loose.err
    );
}

#[test]
fn rm_then_restore_gives_identical_bytes() {
    let home = Home::new();
    let odd = format!("\u{feff}# mine\r\n{}", WAIT.replace('\n', "\r\n"));
    let added = home.pipe(&["templates", "add", "mine/odd", "-"], odd.as_bytes());
    assert_eq!(added.code, Some(0), "{}", added.err);
    let removed = home.ok(&["rm", "mine/odd"]);
    assert!(!home.template("mine/odd").exists());
    let listed = home.ok(&["removed"]);
    let entry = listed.split_whitespace().next().unwrap();
    assert!(removed.contains(&format!("restore {entry}")), "{removed}");
    assert_eq!(listed, format!("{entry}  mine/odd\n"));
    assert_eq!(home.ok(&["restore", entry]), "restored mine/odd\n");
    assert_eq!(fs::read(home.template("mine/odd")).unwrap(), odd.as_bytes());
    assert_eq!(home.ok(&["removed"]), "");
}

#[test]
fn show_summary_says_all_it_would_do() {
    let home = Home::new();
    let mut text = "format = 1\n".to_string();
    for key in ["KeyL", "KeyS", "Enter", "F10"] {
        text += &format!("[[steps]]\naction = \"tap\"\nkeys = [\"{key}\"]\n");
    }
    home.pipe(&["templates", "add", "mine/types", "-"], text.as_bytes());
    let ran = home.templates(&["show", "mine/types", "--summary"]);
    assert_eq!(ran.code, Some(0));
    for line in [
        "takes 0.200s",
        "  KeyL\n  KeyS\n  Enter\n  F10\n",
        "\"ls\" then Enter",
    ] {
        assert!(ran.out.contains(line), "{line}: {}", ran.out);
    }
    assert!(ran.err.contains("presses Enter after it"), "{}", ran.err);
    assert!(
        ran.err
            .contains("presses F10, which is follow-me's play and pause hotkey"),
        "{}",
        ran.err
    );
}

#[test]
fn a_template_that_types_is_never_played_by_adding_or_using_it() {
    let home = Home::new();
    let text = "format = 1\n[[steps]]\naction = \"tap\"\nkeys = [\"Enter\"]\n";
    assert_eq!(
        home.pipe(&["templates", "add", "mine/enter", "-"], text.as_bytes())
            .code,
        Some(0)
    );
    home.ok(&["use", "mine/enter", "enter"]);
    assert!(!home.config().join("runs.log").exists());
}

#[cfg(unix)]
fn hostile_files() -> Vec<(&'static str, Vec<u8>)> {
    let dotted = format!("{{{}=", ["a"; 79].join("."));
    let megabyte = 1024 * 1024;
    let repeat = "{ action = \"repeat\", count = 200000, steps = [";
    let step = |body: &str| format!("format = 1\n[[steps]]\n{body}\n").into_bytes();
    vec![
        ("dotted braces", format!("steps=[{}1{}]", dotted.repeat(78), "}".repeat(78)).into_bytes()),
        ("brackets", format!("x={}", "[".repeat(500_000)).into_bytes()),
        ("a deep header", format!("[[{}]]", vec!["steps"; 60_000].join(".")).into_bytes()),
        ("bad lines", "@\n".repeat(megabyte / 2).into_bytes()),
        ("headers", "[[steps]]\n".repeat(megabyte / 10).into_bytes()),
        ("too big", vec![b'#'; megabyte + 1]),
        ("endless", vec![b' '; 8 * megabyte]),
        ("bytes", (0..=255u8).cycle().take(100_000).collect()),
        ("billions", format!("format=1\nsteps=[{}{}]", repeat.repeat(15), "] }".repeat(15)).into_bytes()),
        ("an hours-long line", step("action=\"repeat\"\ncount=200000\nsteps=[{action=\"line\",dx=0,dy=0,duration=\"16000s\"}]")),
        ("a long duration", step(&format!("action=\"wait\"\nduration=\"{}1ms\"", " ".repeat(300_000)))),
        ("huge numbers", step("action=\"line\"\ndx=1e300\ndy=1e10\nduration=\"8ms\"")),
        ("escapes", step("action=\"tap\"\nkeys=[\"\\u001b]0;owned\\u0007\", \"\\u202eW\"]")),
        ("a raw escape", b"format = 1\n# \x1b[2J\n".to_vec()),
    ]
}

#[cfg(unix)]
#[test]
fn hostile_files_are_errors_in_a_child_with_a_timeout_and_a_small_stack() {
    let home = Home::new();
    let file = home.work().join("hostile.toml");
    for (name, bytes) in hostile_files() {
        fs::write(&file, &bytes).unwrap();
        for (args, input) in [
            (&["validate", "hostile.toml"][..], &b""[..]),
            (&["add", "mine/hostile", "hostile.toml"], &b""[..]),
            (&["validate", "-"], &bytes[..]),
        ] {
            let mut command = home.command("sh");
            // A 1 MiB stack, which is Windows' default for the main thread.
            command
                .args([
                    "-c",
                    "ulimit -s 1024 && exec \"$0\" templates \"$@\"",
                    env!("CARGO_BIN_EXE_follow-me"),
                ])
                .args(args);
            let ran = within_time(command, input);
            assert_eq!(ran.code, Some(1), "{name} {args:?}: {}", ran.err);
            assert!(ran.err.starts_with("error: "), "{name}: {}", ran.err);
            assert!(ran.err.len() < 16_000, "{name} echoes the file");
            assert!(
                !ran.err
                    .chars()
                    .any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'),
                "{name}: {:?}",
                ran.err
            );
        }
    }
    assert!(!home.template("mine/hostile").exists());
}

#[cfg(unix)]
#[test]
fn hostile_files_dropped_in_dont_stop_the_others_loading() {
    let home = Home::new();
    home.ok(&["list"]);
    fs::create_dir_all(home.config().join("templates/evil")).unwrap();
    let files = hostile_files();
    for (i, (_, bytes)) in files.iter().enumerate() {
        fs::write(home.template(&format!("evil/{i}")), bytes).unwrap();
    }
    let mut command = home.command("sh");
    command.args([
        "-c",
        "ulimit -s 1024 && exec \"$0\" templates list --json",
        env!("CARGO_BIN_EXE_follow-me"),
    ]);
    let ran = within_time(command, b"");
    assert_eq!(ran.code, Some(0), "{}", ran.err);
    let json: serde_json::Value = serde_json::from_str(&ran.out).unwrap();
    let count = |status: &str| {
        json.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["status"] == status)
            .count()
    };
    assert_eq!((count("ok"), count("broken")), (18, files.len()));
    assert!(!ran.out.contains('\u{1b}') && !ran.out.contains('\u{202e}'));
}

#[cfg(unix)]
#[test]
fn nothing_a_file_says_reaches_the_terminal_as_an_escape() {
    let home = Home::new();
    home.ok(&["list"]);
    let sneaky = format!("# \u{202e}reversed\n{WAIT}");
    fs::write(home.template("sneaky"), &sneaky).unwrap();
    fs::write(home.template("\u{1b}]0;owned\u{7}"), WAIT).unwrap();
    let described = format!("description = \"zero\u{200b}width\"\n{WAIT}");
    fs::write(home.template("described"), described).unwrap();

    let shown = home.ok(&["show", "sneaky"]);
    assert_eq!(shown, sneaky.replace('\u{202e}', "\\u{202e}"));
    assert!(
        follow_core::templates::parse("shown", shown.as_bytes()).is_ok(),
        "and it's still the template"
    );

    let mut printed = vec![home.ok(&["list"]), home.ok(&["list", "--json"]), shown];
    printed.push(home.templates(&["validate", "--all"]).err);
    for text in &printed {
        assert!(
            !text
                .chars()
                .any(|c| (c.is_control() && c != '\n') || c == '\u{202e}' || c == '\u{200b}'),
            "{text:?}"
        );
    }
    serde_json::from_str::<serde_json::Value>(&printed[1]).expect("still JSON once it's escaped");
}

#[cfg(unix)]
#[test]
fn pipes_and_links_are_refused_without_waiting() {
    let home = Home::new();
    home.ok(&["list"]);
    let pipe = home.template("pipe");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("mkfifo")
        .arg(home.work().join("draft.toml"))
        .status()
        .unwrap()
        .success());
    let secret = home.work().join("secret");
    fs::write(&secret, "password = hunter2\n").unwrap();
    std::os::unix::fs::symlink(&secret, home.template("link")).unwrap();
    std::os::unix::fs::symlink(&secret, home.work().join("link.toml")).unwrap();
    for args in [
        &["show", "pipe"][..],
        &["show", "link"],
        &["validate", "draft.toml"],
        &["validate", "link.toml"],
        &["add", "mine/x", "link.toml"],
        &["add", "link", "link.toml", "--replace"],
    ] {
        let ran = home.templates(args);
        assert_eq!(ran.code, Some(1), "{args:?}");
        assert!(!ran.err.contains("hunter2"), "{args:?}: {}", ran.err);
    }
    let list = home.ok(&["list"]);
    assert!(
        list.contains("broken") && list.contains("skipped"),
        "{list}"
    );
    assert_eq!(fs::read_to_string(&secret).unwrap(), "password = hunter2\n");
}

#[cfg(unix)]
#[test]
fn a_reader_that_stops_early_isnt_a_crash() {
    let home = Home::new();
    let mut command = home.command("sh");
    command.args([
        "-c",
        "{ sleep 0.3; \"$0\" templates schema; echo \"exit=$?\" >&2; } | true",
        env!("CARGO_BIN_EXE_follow-me"),
    ]);
    let ran = within_time(command, b"");
    assert_eq!(ran.err, "exit=0\n");
}

#[cfg(unix)]
#[test]
fn programs_starting_at_once_dont_fail() {
    let home = Home::new();
    let children: Vec<_> = (0..8)
        .map(|_| {
            let mut command = home.command(env!("CARGO_BIN_EXE_follow-me"));
            command.args(["templates", "list"]);
            std::thread::spawn(move || within_time(command, b""))
        })
        .collect();
    for child in children {
        let ran = child.join().unwrap();
        assert_eq!((ran.code, ran.err.as_str()), (Some(0), ""));
    }
    assert_eq!(home.ids().len(), 18);
    assert_eq!(home.ok(&["validate", "--all"]), "18 ok, 0 broken\n");
}
