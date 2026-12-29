//! The repo's templates against what the old code made, and the schema against
//! the steps there are.

use follow_core::event::{InputEvent, MouseButton, TimedEvent};
use follow_core::keys::{Key, KEYS};
use follow_core::math::{compile, Step};
use follow_core::templates::{parse, schema, STARTERS};
use serde::Deserialize;
use std::path::PathBuf;

/// A line of the fixture, which was written by the code that used to make these.
#[derive(Deserialize)]
struct BuiltIn {
    id: String,
    steps: Vec<Step>,
    events: Vec<TimedEvent>,
}

fn repo_file(id: &str) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../templates");
    repo.join(format!("{id}.toml"))
}

fn built_ins() -> Vec<BuiltIn> {
    include_str!("fixtures/builtin_templates.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn repo_steps(id: &str) -> Vec<Step> {
    let bytes = std::fs::read(repo_file(id)).unwrap();
    parse(id, &bytes).unwrap().steps
}

#[test]
fn all_18_repo_files_equal_what_the_old_code_made() {
    let built_ins = built_ins();
    assert_eq!(built_ins.len(), 18);
    for old in &built_ins {
        let steps = repo_steps(&old.id);
        assert_eq!(steps, old.steps, "{}", old.id);
        // As numbers compare equal with either sign of zero.
        let (now, then) = (
            serde_json::to_string(&steps),
            serde_json::to_string(&old.steps),
        );
        assert_eq!(now.unwrap(), then.unwrap(), "{}", old.id);
        assert_eq!(
            compile(&steps, None).unwrap().events,
            old.events,
            "{}",
            old.id
        );
    }
}

#[test]
fn what_comes_with_follow_me_is_exactly_the_repos_files() {
    let ids: Vec<String> = built_ins().into_iter().map(|old| old.id).collect();
    assert_eq!(STARTERS.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ids);
    for (id, text) in STARTERS {
        assert_eq!(
            std::fs::read(repo_file(id)).unwrap(),
            text.as_bytes(),
            "{id}"
        );
        assert!(
            !parse(id, text.as_bytes()).unwrap().description.is_empty(),
            "{id}"
        );
    }
    let mut on_disk = 0;
    for group in ["shapes", "actions"] {
        let folder = repo_file("x").with_file_name(group);
        on_disk += std::fs::read_dir(folder).unwrap().count();
    }
    assert_eq!(on_disk, STARTERS.len(), "every file there is compiled in");
}

fn shapes() -> Vec<(&'static str, Vec<Step>)> {
    STARTERS
        .iter()
        .filter(|(id, _)| id.starts_with("shapes/"))
        .map(|(id, _)| (*id, repo_steps(id)))
        .collect()
}

/// Where each shape's strokes go, and how far the button stays down.
fn trace(steps: &[Step]) -> (i64, i64, i32, bool) {
    let (mut x, mut y, mut fastest, mut held, mut drew_unheld) = (0, 0, 0, false, false);
    for e in compile(steps, None).unwrap().events {
        match e.event {
            InputEvent::MoveRel { dx, dy } if dx != 0 || dy != 0 => {
                x += i64::from(dx);
                y += i64::from(dy);
                fastest = fastest.max(dx.abs()).max(dy.abs());
                drew_unheld |= !held;
            }
            InputEvent::Button { down, .. } => held = down,
            _ => {}
        }
    }
    (x, y, fastest, drew_unheld || held)
}

#[test]
fn every_template_that_comes_with_it_is_valid() {
    for (id, _) in STARTERS {
        assert!(compile(&repo_steps(id), None).is_ok(), "{id}");
    }
}

#[test]
fn shapes_draw_throughout_at_a_safe_speed() {
    // Slower than where Windows' pointer acceleration can start to bend the path.
    assert_eq!(shapes().len(), 12);
    for (name, steps) in shapes() {
        let (_, _, fastest, button_wrong) = trace(&steps);
        assert!(fastest < 6, "{name} moves {fastest} counts in one update");
        assert!(!button_wrong, "{name} must hold the button the whole way");
    }
}

#[test]
fn closed_shapes_end_where_they_began() {
    for (name, steps) in shapes() {
        let (x, y, ..) = trace(&steps);
        if name == "shapes/wave" || name == "shapes/zigzag" {
            assert_eq!(y, 0, "{name}");
        } else {
            assert_eq!((x, y), (0, 0), "{name}");
        }
    }
}

/// One of every kind of step, with every setting.
fn every_step() -> Vec<Step> {
    let key = vec![Key::from_name("KeyW").unwrap()];
    let left = vec![MouseButton::Left];
    let d = || "1s".to_string();
    let all = vec![
        Step::Wait { duration: d() },
        Step::Hold {
            keys: key.clone(),
            buttons: left.clone(),
            duration: d(),
        },
        Step::Tap {
            keys: key,
            buttons: left,
            hold: d(),
        },
        Step::Line {
            dx: 1.0,
            dy: 2.0,
            duration: d(),
        },
        Step::Circle {
            radius: 1.0,
            turns: 2.0,
            start_degrees: 3.0,
            clockwise: false,
            duration: d(),
        },
        Step::Curve {
            dx: 1.0,
            dy: 2.0,
            c1x: 3.0,
            c1y: 4.0,
            c2x: 5.0,
            c2y: 6.0,
            duration: d(),
        },
        Step::MoveTo { x: 1, y: 2 },
        Step::Turn {
            yaw: 1.0,
            pitch: 2.0,
            duration: d(),
        },
        Step::Scroll { dx: 1, dy: 2 },
        Step::Together { steps: vec![] },
        Step::Repeat {
            count: 2,
            steps: vec![],
        },
    ];
    // A new kind of step doesn't compile until it's here, so goes in the schema.
    for step in &all {
        match step {
            Step::Wait { .. }
            | Step::Hold { .. }
            | Step::Tap { .. }
            | Step::Line { .. }
            | Step::Circle { .. }
            | Step::Curve { .. }
            | Step::MoveTo { .. }
            | Step::Turn { .. }
            | Step::Scroll { .. }
            | Step::Together { .. }
            | Step::Repeat { .. } => {}
        }
    }
    all
}

#[test]
fn every_key_of_every_step_is_in_the_schema() {
    let schema = schema();
    let all = every_step();
    let mut actions = std::collections::HashSet::new();
    for step in &all {
        let json = serde_json::to_value(step).unwrap();
        let action = json["action"].as_str().unwrap().to_string();
        let start = format!("| `{action}` |");
        let grouped = "| `together`, `repeat` |";
        let row = schema
            .lines()
            .find(|line| {
                line.starts_with(&start) || (line.starts_with(grouped) && line.contains(&action))
            })
            .unwrap_or_else(|| panic!("{action} has no row"));
        for key in json
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| *key != "action")
        {
            let documented =
                row.contains(&format!("`{key}`")) || row.contains(&format!("`{key} = "));
            assert!(documented, "{action}'s {key}: {row}");
        }
        actions.insert(action);
    }
    assert_eq!(actions.len(), 11);
}

#[test]
fn the_schema_has_every_key_and_button_the_route_and_the_limits() {
    let schema = schema();
    let words: std::collections::HashSet<&str> = schema.split_whitespace().collect();
    for key in KEYS {
        assert!(words.contains(key.name), "{}", key.name);
    }
    for button in ["left", "right", "middle", "back", "forward"] {
        assert!(words.contains(button), "{button}");
    }
    assert!(!schema.contains("{{"));
    let route = "follow-me templates schema\n\
follow-me templates validate draft.toml\n\
follow-me templates add example_game/do_action_x draft.toml     # or - for stdin\n\
follow-me templates use example_game/do_action_x do-action-x\n\
follow-me play do-action-x --dry-run                            # sends nothing\n";
    assert!(
        schema.find(route).expect("the route, word for word") < 400,
        "at the top"
    );
    for limit in [
        "1 MiB",
        "10,000",
        "16 levels",
        "200,000",
        "2,000,000",
        "500,000",
        "24 hours",
        "32 characters",
        "1,000,000",
        "100,000",
        "1,000 notches",
        "150 bytes",
    ] {
        assert!(schema.contains(limit), "{limit}");
    }
}
