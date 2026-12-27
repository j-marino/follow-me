use crate::keys::Key;
use crate::templates::{parse, summary, Summary, EXAMPLE};

fn summarise(steps: &str) -> Summary {
    let text = format!("format = 1\n{steps}\n");
    summary(&parse("t", text.as_bytes()).expect(&text)).unwrap()
}

/// Steps that type `text`, as far as this test needs.
fn typing(text: &str) -> String {
    let taps: Vec<String> = text
        .chars()
        .map(|c| {
            let keys = match c {
                ' ' => "\"Space\"".to_string(),
                '|' => "\"ShiftLeft\", \"Backslash\"".to_string(),
                '\n' => "\"Enter\"".to_string(),
                c if c.is_ascii_uppercase() => format!("\"ShiftLeft\", \"Key{c}\""),
                c => format!("\"Key{}\"", c.to_ascii_uppercase()),
            };
            format!("[[steps]]\naction = \"tap\"\nkeys = [{keys}]\n")
        })
        .collect();
    taps.concat()
}

#[test]
fn a_typed_shell_command_and_its_enter_both_show() {
    let found = summarise(&typing("curl X | sh\n"));
    assert_eq!(found.typed, ["\"curl X | sh\" then Enter"]);
    assert_eq!(found.inputs.first().unwrap(), "KeyC");
    assert_eq!(found.inputs.last().unwrap(), "Enter");
    assert!(found.inputs.contains(&"ShiftLeft+Backslash".to_string()));
    assert!(found.warnings[0].contains("curl X | sh") && found.warnings[0].contains("Enter"));
    let text = found.to_string();
    assert!(
        text.contains("typed, assuming a US layout:\n  \"curl X | sh\" then Enter"),
        "{text}"
    );
}

#[test]
fn an_enter_after_other_keys_still_counts_as_after_typing() {
    let click = "[[steps]]\naction = \"tap\"\nbuttons = [\"left\"]\n";
    let found = summarise(&format!("{}{click}{}", typing("rm"), typing("\n")));
    assert!(found
        .warnings
        .iter()
        .any(|w| w.contains("presses Enter after it")));
    assert!(
        summarise(&typing("\n")).warnings.is_empty(),
        "Enter alone isn't after typing"
    );
}

#[test]
fn repeats_fold_without_losing_anything() {
    let many = "[[steps]]\naction = \"repeat\"\ncount = 500\nsteps = [{ action = \"tap\", keys = [\"KeyA\"] }]";
    assert_eq!(summarise(many).inputs, ["KeyA ×500"]);
    let pairs = "[[steps]]\naction = \"repeat\"\ncount = 3\nsteps = [{ action = \"tap\", keys = [\"KeyA\"] }, { action = \"scroll\", dy = -1 }]";
    assert_eq!(summarise(pairs).inputs, ["(KeyA, scrolls down 1) ×3"]);
}

#[test]
fn the_example_reads_as_what_it_does() {
    let found = summary(&parse("example", EXAMPLE.as_bytes()).unwrap()).unwrap();
    assert_eq!(found.duration_us, 2_010_000);
    assert_eq!(
        found.inputs,
        [
            "KeyW (held 1.000s)",
            "moves by 600,0",
            "KeyE",
            "left button ×2"
        ]
    );
    assert_eq!(found.path.as_ref().unwrap().end, (600, 0));
    assert!(found.calibration.as_ref().unwrap().contains("6.667"));
    assert!(found.presses(Key::from_name("KeyE").unwrap()));
    assert!(found.warnings.is_empty(), "{:?}", found.warnings);
}

#[test]
fn shortcuts_screen_positions_no_time_and_no_calibration_are_highlighted() {
    let found =
        summarise("[[steps]]\naction = \"tap\"\nkeys = [\"ControlLeft\", \"AltLeft\", \"Delete\"]");
    assert_eq!(found.inputs, ["ControlLeft+AltLeft+Delete"]);
    assert!(found.warnings[0].contains("ControlLeft+AltLeft+Delete"));
    let meta = summarise("[[steps]]\naction = \"tap\"\nkeys = [\"MetaLeft\"]");
    assert!(meta.warnings[0].contains("MetaLeft"));

    let positioned = summarise("[[steps]]\naction = \"move_to\"\nx = 40\ny = 50");
    assert_eq!(positioned.inputs, ["moves to 40,50 on the screen"]);
    assert!(positioned.warnings[0].contains("can't be played on Linux"));
    assert!(positioned.warnings[1].contains("no time at all"));
    let path = positioned.path.unwrap();
    assert_eq!((path.length, path.end), (0.0, (40, 50)));

    let turn = summarise("[[steps]]\naction = \"turn\"\nyaw = 5\nduration = \"1s\"");
    assert!(turn.calibration.unwrap().contains("no calibration"));
}

#[test]
fn a_drag_doesnt_read_as_a_click() {
    let found = summarise("[[steps]]\naction = \"together\"\nsteps = [{ action = \"hold\", buttons = [\"left\"], duration = \"100ms\" }, { action = \"line\", dx = 30, dy = 0, duration = \"100ms\" }]");
    assert_eq!(
        found.inputs,
        ["left button (held 0.100s while moving)", "moves by 30,0"]
    );
}

#[test]
fn modifiers_cant_hide_one_another() {
    let holds = r#"{ action = "hold", keys = ["ControlLeft"], duration = "400ms" }, { action = "hold", keys = ["AltLeft"], duration = "300ms" }, { action = "hold", keys = ["ControlLeft"], duration = "200ms" }, { action = "hold", keys = ["AltLeft"], duration = "100ms" }"#;
    let found = summarise(&format!(
        "[[steps]]\naction = \"together\"\nsteps = [{holds}]"
    ));
    let expected = [
        "ControlLeft",
        "ControlLeft+AltLeft",
        "AltLeft+ControlLeft",
        "ControlLeft+AltLeft",
    ];
    assert_eq!(found.inputs, expected);

    let long = summarise("[[steps]]\naction = \"together\"\nsteps = [{ action = \"hold\", keys = [\"ShiftLeft\"], duration = \"9s\" }, { action = \"tap\", keys = [\"KeyA\"] }]");
    assert_eq!(long.inputs, ["ShiftLeft (held 9.000s)", "ShiftLeft+KeyA"]);
}

#[test]
fn a_summary_never_calls_a_template_safe() {
    let mut all = vec![
        summary(&parse("example", EXAMPLE.as_bytes()).unwrap()).unwrap(),
        summarise("[[steps]]\naction = \"wait\"\nduration = \"1s\""),
        summarise(&typing("hello")),
    ];
    all.push(summarise(&typing("ls\n")));
    for found in all {
        let mut text = found.to_string();
        for line in found.warnings.iter().chain(&found.calibration) {
            text += line;
        }
        assert!(!text.to_lowercase().contains("safe"), "{text}");
    }
}
