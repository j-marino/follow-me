//! The math-mode step editor.

use eframe::egui;
use follow_core::event::MouseButton;
use follow_core::keys::{Key, KEYS};
use follow_core::math::Step;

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

pub(crate) fn kind(step: &Step) -> &'static str {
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
    Key::from_name(name).expect("new steps' keys are in the key table")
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

pub(crate) enum RowChange {
    Remove(usize),
    Swap(usize, usize),
}

impl RowChange {
    pub(crate) fn apply<T>(self, list: &mut Vec<T>) {
        match self {
            RowChange::Remove(i) => {
                list.remove(i);
            }
            RowChange::Swap(a, b) => list.swap(a, b),
        }
    }
}

/// Remove, Down and Up, at the right of row `i` of `count`.
pub(crate) fn row_buttons(
    ui: &mut egui::Ui,
    i: usize,
    count: usize,
    remove_tip: &str,
) -> Option<RowChange> {
    let mut change = None;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.small_button("×").on_hover_text(remove_tip).clicked() {
            change = Some(RowChange::Remove(i));
        }
        if ui
            .add_enabled(i + 1 < count, egui::Button::new("Down").small())
            .clicked()
        {
            change = Some(RowChange::Swap(i, i + 1));
        }
        if ui
            .add_enabled(i > 0, egui::Button::new("Up").small())
            .clicked()
        {
            change = Some(RowChange::Swap(i - 1, i));
        }
    });
    change
}

pub fn steps_ui(ui: &mut egui::Ui, steps: &mut Vec<Step>, id: egui::Id) {
    let mut change = None;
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
                if let Some(c) = row_buttons(ui, i, count, "Delete step") {
                    change = Some(c);
                }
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
    if let Some(change) = change {
        change.apply(steps);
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
// Tests set up files directly; only saves need to be atomic.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;
    use follow_core::math::{compile, compile_with};
    use follow_core::templates::TemplateStore;
    use follow_core::templates::STARTERS;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn every_new_step_is_valid_where_it_should_be() {
        for k in KINDS {
            let step = new_step(k);
            assert_eq!(kind(&step), k);
            let result = if k == "Move to" {
                compile_with(&[step], None, true)
            } else {
                compile(&[step], Some(crate::templates_view::SUGGESTED_UNITS))
            };
            assert!(result.is_ok(), "{k}");
        }
    }

    /// The menu on a screen of its own, with a store of its own.
    struct Rig {
        ctx: egui::Context,
        root: PathBuf,
        /// What was chosen, as "unchanged id", "other id" or "save".
        picks: Vec<String>,
        texts: Vec<(String, egui::Rect)>,
        time: f64,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn rig() -> Rig {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("follow-me-menu-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut rig = Rig {
            ctx: egui::Context::default(),
            root,
            picks: Vec::new(),
            texts: Vec::new(),
            time: 0.0,
        };
        rig.frame(Vec::new());
        rig
    }

    impl Rig {
        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 900.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let root = self.root.clone();
            let mut pick = None;
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    pick = crate::templates_view::template_menu(ui, &root, true)
                });
            });
            if let Some(pick) = pick {
                use crate::templates_view::Pick;
                self.picks.push(match pick {
                    Pick::Unchanged(id) => format!("unchanged {id}"),
                    Pick::Other(id) => format!("other {id}"),
                    Pick::SaveSteps => "save".into(),
                    Pick::Manage => "manage".into(),
                });
            }
            self.texts = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    _ => None,
                })
                .collect();
        }

        fn shows(&self, text: &str) -> bool {
            self.texts.iter().any(|(shown, _)| shown == text)
        }

        fn click(&mut self, text: &str) {
            let found = self.texts.iter().find(|(shown, _)| shown == text);
            let Some(at) = found.map(|(_, rect)| rect.center()) else {
                panic!("{text} isn't shown, only {:?}", self.texts);
            };
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            self.frame(vec![egui::Event::PointerMoved(at)]);
            self.frame(vec![press(true)]);
            self.frame(vec![press(false)]);
            for _ in 0..3 {
                self.frame(Vec::new());
            }
        }

        fn file(&self, id: &str) -> PathBuf {
            self.root.join("templates").join(format!("{id}.toml"))
        }

        fn install(&self) {
            TemplateStore::new(&self.root).install_starters().unwrap();
        }
    }

    fn star() -> Vec<Step> {
        let (id, text) = STARTERS
            .iter()
            .find(|(id, _)| *id == "shapes/star")
            .unwrap();
        follow_core::templates::parse(id, text.as_bytes())
            .unwrap()
            .steps
    }

    #[test]
    fn one_click_still_adds_a_template_that_came_with_follow_me() {
        let mut rig = rig();
        rig.click("Add from template");
        assert!(rig.shows("Shapes") && rig.shows("Actions"));
        rig.click("Shapes");
        assert!(rig.shows("Figure of eight"));
        rig.click("Star");
        assert_eq!(rig.picks, ["unchanged shapes/star"]);
        let store = TemplateStore::new(&rig.root);
        assert_eq!(
            store.unchanged_starter("shapes/star").unwrap().steps,
            star()
        );
        assert!(!rig.shows("Shapes"), "and the menu closes");
    }

    #[test]
    fn the_menu_isnt_read_until_its_opened() {
        let mut rig = rig();
        for _ in 0..5 {
            rig.frame(Vec::new());
        }
        assert!(!rig.root.exists());
    }

    #[test]
    fn changed_and_dropped_in_templates_show_and_are_looked_at_first() {
        let mut rig = rig();
        rig.install();
        std::fs::remove_file(rig.file("shapes/star")).unwrap();
        let wave = std::fs::read_to_string(rig.file("shapes/wave")).unwrap();
        std::fs::write(rig.file("shapes/wave"), format!("{wave}# changed\n")).unwrap();
        std::fs::write(rig.file("shapes/mine"), &wave).unwrap();
        std::fs::create_dir_all(rig.root.join("templates/my_game/empty")).unwrap();
        std::fs::write(rig.file("shapes/broken"), "format = 1\n").unwrap();
        rig.click("Add from template");
        rig.click("Shapes");
        assert!(rig.shows("Circle") && rig.shows("Wave") && rig.shows("Mine"));
        assert!(rig.shows("Broken"), "greyed, not hidden");
        assert!(!rig.shows("Star"));
        rig.click("Wave");
        assert_eq!(rig.picks, ["other shapes/wave"]);
        rig.click("Add from template");
        rig.click("Shapes");
        rig.click("Broken");
        assert_eq!(rig.picks.len(), 1, "a broken one can't be chosen");
        if !rig.shows("My_game") {
            rig.click("Add from template");
        }
        rig.click("My_game");
        rig.click("Empty");
        assert!(rig.shows("Empty"));
    }

    #[test]
    fn deleting_every_template_leaves_an_empty_menu() {
        let mut rig = rig();
        rig.install();
        for (id, _) in STARTERS {
            std::fs::remove_file(rig.file(id)).unwrap();
        }
        rig.click("Add from template");
        // Their folders are still there, and say so.
        rig.click("Shapes");
        assert!(rig.shows("Empty") && !rig.shows("Circle"));
    }

    #[test]
    fn one_changed_while_the_menu_is_open_isnt_added() {
        let mut rig = rig();
        rig.click("Add from template");
        rig.click("Shapes");
        std::fs::write(rig.file("shapes/star"), "format = 1\n").unwrap();
        rig.frame(Vec::new());
        assert!(rig.shows("Star"), "the open menu isn't read each frame");
        rig.click("Star");
        // The app checks it again, and previews it as it's no longer the same.
        assert_eq!(rig.picks, ["unchanged shapes/star"]);
        assert!(TemplateStore::new(&rig.root)
            .unchanged_starter("shapes/star")
            .is_none());
    }
}
