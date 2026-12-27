//! What schema.md says, against what the code does.

use crate::amend::presses;
use crate::math::MOTION_INTERVAL_US;
use crate::templates::format::compiled;
use crate::templates::limits::{self, grouped};
use crate::templates::step::{ACTIONS, BUTTONS};
use crate::templates::{parse, schema, EXAMPLE};
use std::collections::BTreeSet;

fn step(body: &str) -> String {
    format!("format = 1\n\n[[steps]]\n{body}\n")
}

/// The rows of the table under `heading`, split into cells.
fn table(heading: &str) -> Vec<Vec<String>> {
    let schema = schema();
    let (_, after) = schema.split_once(heading).expect(heading);
    after
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .skip(2)
        .map(|line| {
            let cells: Vec<String> = line.split('|').map(|c| c.trim().to_string()).collect();
            cells[1..cells.len() - 1].to_vec()
        })
        .collect()
}

/// What's in backticks in some text.
fn quoted(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// The settings a step with this action takes, from the error for another.
fn accepted(action: &str) -> BTreeSet<String> {
    let problems = parse(
        "t",
        step(&format!("action = \"{action}\"\nzzz = 1")).as_bytes(),
    )
    .unwrap_err();
    let unknown = problems
        .iter()
        .find(|p| p.message.contains("unknown setting `zzz`"))
        .unwrap_or_else(|| panic!("{action}: {problems:?}"));
    let (_, list) = unknown.message.split_once("takes only ").unwrap();
    list.split(", ").map(String::from).collect()
}

#[test]
fn each_action_takes_exactly_the_settings_the_schema_lists() {
    let rows = table("## Steps");
    let actions: Vec<&str> = rows.iter().map(|row| quoted(&row[0])[0]).collect();
    assert_eq!(actions, ACTIONS);
    for row in &rows {
        let action = quoted(&row[0])[0];
        let mut listed: BTreeSet<String> = quoted(&row[1..].join(" "))
            .into_iter()
            .map(|setting| setting.split(' ').next().unwrap().to_string())
            .collect();
        listed.insert("action".into());
        assert_eq!(listed, accepted(action), "{action}");
    }
}

#[test]
fn each_default_in_the_schema_is_what_leaving_it_out_gives() {
    // Enough for each action to be valid, with another way where a default
    // would otherwise be given twice.
    let least = |action: &str| -> &[&str] {
        match action {
            "hold" => &[
                "keys = [\"KeyE\"]\nduration = \"1s\"",
                "buttons = [\"left\"]\nduration = \"1s\"",
            ],
            "tap" => &["keys = [\"KeyE\"]", "buttons = [\"left\"]"],
            "circle" => &["radius = 5\nduration = \"1s\""],
            "turn" => &["duration = \"1s\""],
            "scroll" => &[""],
            _ => &[],
        }
    };
    let mut checked = 0;
    for row in table("## Steps") {
        let action = quoted(&row[0])[0];
        for default in quoted(&row[2]).into_iter().filter(|q| q.contains(" = ")) {
            let name = default.split(' ').next().unwrap();
            let body = least(action)
                .iter()
                .find(|body| !body.contains(&format!("{name} =")))
                .unwrap_or_else(|| panic!("{action} has no example without {name}"));
            let without = step(&format!("action = \"{action}\"\n{body}"));
            let with = step(&format!("action = \"{action}\"\n{body}\n{default}"));
            let parsed = |text: &str| parse("t", text.as_bytes()).unwrap().steps;
            assert_eq!(parsed(&with), parsed(&without), "{action}: {default}");
            checked += 1;
        }
    }
    assert_eq!(checked, 12);
}

#[test]
fn the_schemas_limits_are_the_ones_enforced() {
    let limit = |name: &str| -> String {
        let rows = table("## Limits");
        let row = rows.iter().find(|row| row[0] == name).expect(name);
        row[1].clone()
    };
    let g = |n: usize| grouped(n as u64);
    assert_eq!(
        limit("The file"),
        format!("{} MiB of UTF-8", limits::BYTES >> 20)
    );
    assert_eq!(
        limit("Written steps"),
        format!(
            "{}, up to {} levels deep",
            g(limits::WRITTEN_STEPS),
            limits::LEVELS
        )
    );
    assert_eq!(
        limit("Steps after repeats"),
        grouped(limits::STEPS_AFTER_REPEATS)
    );
    assert_eq!(
        limit(&format!(
            "Motion samples, one for each {} ms moving",
            MOTION_INTERVAL_US / 1_000
        )),
        grouped(limits::SAMPLES)
    );
    assert_eq!(limit("Events"), grouped(limits::EVENTS));
    assert_eq!(limit("Total duration"), format!("{} hours", limits::HOURS));
    assert_eq!(
        limit("A duration's text"),
        format!("{} characters", limits::DURATION_CHARS)
    );
    assert_eq!(
        limit("Keys and buttons in a step"),
        format!("{}, none twice", limits::INPUTS)
    );
    assert_eq!(
        limit("Movement in a step, after calibration"),
        format!(
            "{} counts either way, so a `radius` up to {}",
            grouped(limits::COUNTS),
            grouped(limits::COUNTS / 2)
        )
    );
    assert_eq!(
        limit("`move_to`"),
        format!("{} pixels either way", grouped(limits::PIXELS))
    );
    assert_eq!(
        limit("`scroll`"),
        format!("{} notches either way", grouped(limits::NOTCHES))
    );
    assert_eq!(
        limit("An id, such as `example_game/do_action_x`"),
        format!(
            "{} parts and {} bytes, each part up to {} bytes. Case doesn't matter",
            limits::PARTS,
            limits::ID_BYTES,
            limits::PART_BYTES
        )
    );
    let file = table("## The file");
    let description = file.iter().find(|row| row[0] == "`description`").unwrap();
    assert_eq!(
        description[1],
        format!(
            "Optional. One line, up to {} characters",
            limits::DESCRIPTION_CHARS
        )
    );
}

#[test]
fn the_schema_lists_every_button_and_the_example_is_its_own() {
    let schema = schema();
    let buttons: Vec<&str> = BUTTONS.iter().map(|(_, name)| *name).collect();
    assert!(schema.contains(&format!("## Buttons\n```\n{}\n```", buttons.join(" "))));
    assert!(schema.contains(&format!("```toml\n{}\n```", EXAMPLE.trim_end())));
    assert!(!schema.contains("{{"));
}

#[test]
fn steps_play_as_the_schema_says() {
    let seconds = |body: &str| {
        let (_, recording) = compiled("t", step(body).as_bytes()).unwrap();
        recording.duration_us() / 1_000_000
    };
    let wait = |s: u32| format!("{{ action = \"wait\", duration = \"{s}s\" }}");
    // A together lasts as long as the longest, and a repeat runs count times.
    assert_eq!(
        seconds(&format!(
            "action = \"together\"\nsteps = [{}, {}]",
            wait(1),
            wait(3)
        )),
        3
    );
    assert_eq!(
        seconds(&format!(
            "action = \"repeat\"\ncount = 4\nsteps = [{}, {}]",
            wait(1),
            wait(2)
        )),
        12
    );
    // Every press is let go by itself.
    let (_, recording) = compiled("example", EXAMPLE.as_bytes()).unwrap();
    let all = presses(&recording);
    assert!(!all.is_empty());
    assert!(all.iter().all(|press| press.up.is_some()), "{all:?}");
}
