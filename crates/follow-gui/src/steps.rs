//! The math-mode step editor.

use eframe::egui;
use follow_core::event::MouseButton;
use follow_core::keys::{Key, KEYS};
use follow_core::math::{compile, Step};

const BUTTONS: [(MouseButton, &str); 5] = [
    (MouseButton::Left, "Left"),
    (MouseButton::Right, "Right"),
    (MouseButton::Middle, "Middle"),
    (MouseButton::Back, "Back"),
    (MouseButton::Forward, "Forward"),
];

const KINDS: [&str; 11] = [
    "Wait", "Hold", "Tap", "Line", "Circle", "Curve", "Move to", "Turn", "Scroll", "Together",
    "Repeat",
];

fn kind(step: &Step) -> &'static str {
    match step {
        Step::Wait { .. } => "Wait",
        Step::Hold { .. } => "Hold",
        Step::Tap { .. } => "Tap",
        Step::Line { .. } => "Line",
        Step::Circle { .. } => "Circle",
        Step::Curve { .. } => "Curve",
        Step::MoveTo { .. } => "Move to",
        Step::Turn { .. } => "Turn",
        Step::Scroll { .. } => "Scroll",
        Step::Together { .. } => "Together",
        Step::Repeat { .. } => "Repeat",
    }
}

fn key(name: &str) -> Key {
    Key::from_name(name).expect("template keys are in the key table")
}

pub fn new_step(kind: &str) -> Step {
    match kind {
        "Hold" => Step::Hold {
            keys: vec![key("KeyW")],
            buttons: vec![],
            duration: "1s".into(),
        },
        "Tap" => Step::Tap {
            keys: vec![key("KeyE")],
            buttons: vec![],
            hold: "50ms".into(),
        },
        "Line" => Step::Line {
            dx: 100.0,
            dy: 0.0,
            duration: "500ms".into(),
        },
        "Circle" => Step::Circle {
            radius: 100.0,
            turns: 1.0,
            start_degrees: 0.0,
            clockwise: true,
            duration: "2s".into(),
        },
        "Curve" => Step::Curve {
            dx: 200.0,
            dy: 0.0,
            c1x: 60.0,
            c1y: -100.0,
            c2x: 140.0,
            c2y: -100.0,
            duration: "1s".into(),
        },
        "Move to" => Step::MoveTo { x: 100, y: 100 },
        "Turn" => Step::Turn {
            yaw: 90.0,
            pitch: 0.0,
            duration: "500ms".into(),
        },
        "Scroll" => Step::Scroll { dx: 0, dy: 1 },
        "Together" => Step::Together { steps: vec![] },
        "Repeat" => Step::Repeat {
            count: 2,
            steps: vec![],
        },
        _ => Step::Wait {
            duration: "1s".into(),
        },
    }
}

/// A named, ready-made script.
type Template = (&'static str, Vec<Step>);

/// How fast shapes are drawn, in mouse counts per second. At 125 updates a second
/// this stays under 6 counts per update, where Windows' pointer acceleration can
/// start to bend the path.
const DRAW_SPEED: f64 = 300.0;

/// A straight stroke at the drawing speed.
fn stroke(dx: f64, dy: f64) -> Step {
    Step::Line {
        dx,
        dy,
        duration: format!("{}ms", (dx.hypot(dy) / DRAW_SPEED * 1000.0).ceil()),
    }
}

/// A curved stroke, with its control points relative to where it starts.
fn bend(to: (f64, f64), c1: (f64, f64), c2: (f64, f64), ms: u32) -> Step {
    Step::Curve {
        dx: to.0,
        dy: to.1,
        c1x: c1.0,
        c1y: c1.1,
        c2x: c2.0,
        c2y: c2.1,
        duration: format!("{ms}ms"),
    }
}

/// Holds the left button while following `path`, so it draws in a paint program.
fn drawn(path: Vec<Step>) -> Vec<Step> {
    let end = compile(&path, None)
        .ok()
        .and_then(|r| r.events.last().map(|e| e.t))
        .expect("template paths are valid");
    vec![Step::Together {
        steps: vec![
            Step::Hold {
                keys: vec![],
                buttons: vec![MouseButton::Left],
                duration: format!("{}ms", end / 1000),
            },
            // A repeat, because the steps of a Together all start at once.
            Step::Repeat {
                count: 1,
                steps: path,
            },
        ],
    }]
}

/// Strokes through whole-number points and back to the first. Each stroke's
/// length is whole, so the shape closes exactly.
fn closed(points: &[(f64, f64)]) -> Vec<Step> {
    let next = points.iter().cycle().skip(1);
    let path = points
        .iter()
        .zip(next)
        .map(|(a, b)| stroke(b.0 - a.0, b.1 - a.1))
        .collect();
    drawn(path)
}

/// A regular polygon or star with its first point at the top, visiting every
/// `skip`th corner: 1 is the outline, and 2 of 5 corners is a five-pointed star.
fn regular(corners: u32, skip: u32, radius: f64) -> Vec<Step> {
    let at = |i: u32| {
        let a = f64::from(i * skip) / f64::from(corners) * std::f64::consts::TAU;
        (
            (radius * a.sin()).round(),
            (radius * (1.0 - a.cos())).round(),
        )
    };
    closed(&(0..corners).map(at).collect::<Vec<_>>())
}

/// Shapes, drawn from wherever the pointer is.
fn shapes() -> Vec<Template> {
    vec![
        (
            "Circle",
            drawn(vec![Step::Circle {
                radius: 120.0,
                turns: 1.0,
                start_degrees: 0.0,
                clockwise: true,
                duration: "3s".into(),
            }]),
        ),
        (
            "Square",
            closed(&[(0.0, 0.0), (200.0, 0.0), (200.0, 200.0), (0.0, 200.0)]),
        ),
        (
            "Rectangle",
            closed(&[(0.0, 0.0), (320.0, 0.0), (320.0, 180.0), (0.0, 180.0)]),
        ),
        ("Triangle", regular(3, 1, 140.0)),
        (
            "Diamond",
            closed(&[(0.0, 0.0), (120.0, 150.0), (0.0, 300.0), (-120.0, 150.0)]),
        ),
        ("Pentagon", regular(5, 1, 130.0)),
        ("Hexagon", regular(6, 1, 130.0)),
        ("Star", regular(5, 2, 150.0)),
        (
            "Heart",
            drawn(vec![
                bend((0.0, 220.0), (190.0, -120.0), (150.0, 120.0), 2000),
                bend((0.0, -220.0), (-150.0, -100.0), (-190.0, -340.0), 2000),
            ]),
        ),
        (
            "Figure of eight",
            drawn(vec![
                Step::Circle {
                    radius: 80.0,
                    turns: 1.0,
                    start_degrees: 90.0,
                    clockwise: false,
                    duration: "2s".into(),
                },
                Step::Circle {
                    radius: 80.0,
                    turns: 1.0,
                    start_degrees: -90.0,
                    clockwise: true,
                    duration: "2s".into(),
                },
            ]),
        ),
        (
            "Wave",
            drawn(
                [-1.0, 1.0, -1.0, 1.0]
                    .map(|up: f64| bend((100.0, 0.0), (35.0, 90.0 * up), (65.0, 90.0 * up), 500))
                    .to_vec(),
            ),
        ),
        (
            "Zigzag",
            drawn(
                [-1.0, 1.0, -1.0, 1.0, -1.0, 1.0]
                    .map(|up: f64| stroke(60.0, 80.0 * up))
                    .to_vec(),
            ),
        ),
    ]
}

/// Everyday actions: keys, clicks and scrolling.
fn actions() -> Vec<Template> {
    let tap = |keys: &[&str]| Step::Tap {
        keys: keys.iter().map(|k| key(k)).collect(),
        buttons: vec![],
        hold: "50ms".into(),
    };
    let click = || Step::Tap {
        keys: vec![],
        buttons: vec![MouseButton::Left],
        hold: "30ms".into(),
    };
    let wait = |d: &str| Step::Wait { duration: d.into() };
    let scroll = |dy| Step::Repeat {
        count: 10,
        steps: vec![Step::Scroll { dx: 0, dy }, wait("100ms")],
    };
    vec![
        (
            "Click 10 times",
            vec![Step::Repeat {
                count: 10,
                steps: vec![click(), wait("200ms")],
            }],
        ),
        ("Double-click", vec![click(), wait("60ms"), click()]),
        (
            "Scroll down, then back up",
            vec![scroll(-1), wait("500ms"), scroll(1)],
        ),
        (
            "Open and close a browser tab",
            vec![
                tap(&["ControlLeft", "KeyT"]),
                wait("500ms"),
                tap(&["ControlLeft", "KeyW"]),
                wait("500ms"),
            ],
        ),
        (
            "Switch to the last window",
            vec![tap(&["AltLeft", "Tab"]), wait("500ms")],
        ),
        (
            "Select all and copy",
            vec![
                tap(&["ControlLeft", "KeyA"]),
                wait("100ms"),
                tap(&["ControlLeft", "KeyC"]),
            ],
        ),
    ]
}

/// Ready-made scripts, each a working starting point, in groups for the menu.
pub fn templates() -> Vec<(&'static str, Vec<Template>)> {
    vec![("Shapes", shapes()), ("Actions", actions())]
}

fn keys_and_buttons(
    ui: &mut egui::Ui,
    id: egui::Id,
    keys: &mut Vec<Key>,
    buttons: &mut Vec<MouseButton>,
) {
    ui.horizontal_wrapped(|ui| {
        let mut remove = None;
        for (i, k) in keys.iter().enumerate() {
            if ui
                .small_button(format!("{k}  ×"))
                .on_hover_text("Remove this key")
                .clicked()
            {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            keys.remove(i);
        }
        egui::ComboBox::from_id_salt(id.with("add-key"))
            .selected_text("Add key")
            .height(300.0)
            .show_ui(ui, |ui| {
                for info in KEYS {
                    if ui.selectable_label(false, info.name).clicked() {
                        let k = Key(info.hid);
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                }
            });
        ui.separator();
        ui.label("Mouse:");
        for (button, label) in BUTTONS {
            let mut on = buttons.contains(&button);
            if ui.checkbox(&mut on, label).changed() {
                buttons.retain(|b| *b != button);
                if on {
                    buttons.push(button);
                }
            }
        }
    });
}

fn text(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(70.0));
}

fn number(ui: &mut egui::Ui, label: &str, value: &mut f64) {
    ui.label(label);
    ui.add(egui::DragValue::new(value).speed(1.0).max_decimals(2));
}

pub fn steps_ui(ui: &mut egui::Ui, steps: &mut Vec<Step>, id: egui::Id) {
    let mut remove = None;
    let mut swap = None;
    let count = steps.len();
    for (i, step) in steps.iter_mut().enumerate() {
        let id = id.with(i);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("{}.", i + 1));
                let current = kind(step);
                egui::ComboBox::from_id_salt(id.with("kind"))
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for k in KINDS {
                            if ui.selectable_label(k == current, k).clicked() && k != current {
                                *step = new_step(k);
                            }
                        }
                    });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("×").on_hover_text("Delete step").clicked() {
                        remove = Some(i);
                    }
                    if ui
                        .add_enabled(i + 1 < count, egui::Button::new("Down").small())
                        .clicked()
                    {
                        swap = Some((i, i + 1));
                    }
                    if ui
                        .add_enabled(i > 0, egui::Button::new("Up").small())
                        .clicked()
                    {
                        swap = Some((i - 1, i));
                    }
                });
            });
            // On its own line, so long steps wrap instead of overflowing.
            ui.horizontal_wrapped(|ui| fields(ui, step));
            match step {
                Step::Hold { keys, buttons, .. } | Step::Tap { keys, buttons, .. } => {
                    keys_and_buttons(ui, id, keys, buttons);
                }
                Step::Together { steps } | Step::Repeat { steps, .. } => {
                    ui.indent(id.with("inner"), |ui| steps_ui(ui, steps, id.with("inner")));
                }
                _ => {}
            }
        });
    }
    if let Some(i) = remove {
        steps.remove(i);
    }
    if let Some((a, b)) = swap {
        steps.swap(a, b);
    }
    ui.menu_button("Add step", |ui| {
        for k in KINDS {
            if ui.button(k).clicked() {
                steps.push(new_step(k));
                ui.close();
            }
        }
    });
}

fn fields(ui: &mut egui::Ui, step: &mut Step) {
    match step {
        Step::Wait { duration } => text(ui, "for", duration),
        Step::Hold { duration, .. } => text(ui, "for", duration),
        Step::Tap { hold, .. } => text(ui, "held for", hold),
        Step::Line { dx, dy, duration } => {
            number(ui, "dx", dx);
            number(ui, "dy", dy);
            text(ui, "over", duration);
        }
        Step::Circle {
            radius,
            turns,
            start_degrees,
            clockwise,
            duration,
        } => {
            number(ui, "radius", radius);
            number(ui, "turns", turns);
            number(ui, "start°", start_degrees);
            ui.checkbox(clockwise, "clockwise");
            text(ui, "over", duration);
        }
        Step::Curve {
            dx,
            dy,
            c1x,
            c1y,
            c2x,
            c2y,
            duration,
        } => {
            number(ui, "to x", dx);
            number(ui, "y", dy);
            number(ui, "via x", c1x);
            number(ui, "y", c1y);
            number(ui, "and x", c2x);
            number(ui, "y", c2y);
            text(ui, "over", duration);
        }
        Step::MoveTo { x, y } => {
            ui.label("screen x");
            ui.add(egui::DragValue::new(x));
            ui.label("y");
            ui.add(egui::DragValue::new(y));
        }
        Step::Turn {
            yaw,
            pitch,
            duration,
        } => {
            number(ui, "yaw°", yaw);
            number(ui, "pitch°", pitch);
            text(ui, "over", duration);
        }
        Step::Scroll { dx, dy } => {
            ui.label("up");
            ui.add(egui::DragValue::new(dy));
            ui.label("right");
            ui.add(egui::DragValue::new(dx));
        }
        Step::Together { .. } => {
            ui.label("these run at the same time:");
        }
        Step::Repeat { count, .. } => {
            ui.add(egui::DragValue::new(count).range(1..=1_000_000));
            ui.label("times:");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::InputEvent;
    use follow_core::math::compile_with;

    #[test]
    fn every_new_step_and_template_is_valid_where_it_should_be() {
        for k in KINDS {
            let step = new_step(k);
            assert_eq!(kind(&step), k);
            let result = if k == "Move to" {
                compile_with(&[step], None, true)
            } else {
                compile(&[step], Some(6.667))
            };
            assert!(result.is_ok(), "{k}");
        }
        for (_, group) in templates() {
            for (name, steps) in group {
                assert!(compile(&steps, None).is_ok(), "{name}");
            }
        }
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
    fn shapes_draw_throughout_at_a_safe_speed() {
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
            if name == "Wave" || name == "Zigzag" {
                assert_eq!(y, 0, "{name}");
            } else {
                assert_eq!((x, y), (0, 0), "{name}");
            }
        }
    }
}
