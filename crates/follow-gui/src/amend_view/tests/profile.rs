//! Workloads for profiling the editor, sized to run for a few
//! seconds in release. Run one with `cargo test --release -p follow-gui --
//! --ignored --nocapture profile_editor_frames`, under `perf record` for a
//! flame graph.

use super::*;
use follow_core::event::TimedEvent;
use follow_core::recording::Header;
use std::time::Instant;

/// 1 kHz relative motion wandering over the screen, a left-button drag every
/// 2 s and a key tap every second: about 1000 events a second.
fn long_recording(seconds: u64) -> Recording {
    let mut events = Vec::new();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % 5) as i32 - 2
    };
    let keys =
        ["KeyW", "KeyA", "KeyS", "KeyD", "Space", "KeyE"].map(|k| Key::from_name(k).unwrap());
    let (mut x, mut y) = (0.0f64, 0.0f64);
    for ms in 0..seconds * 1000 {
        let t = ms * 1000;
        let s = ms as f64 / 1000.0;
        let (tx, ty) = (
            600.0 * (s * 0.37).sin() + 150.0 * (s * 2.3).cos(),
            350.0 * (s * 0.53).cos() + 120.0 * (s * 1.7).sin(),
        );
        let (dx, dy) = (
            (tx - x).round() as i32 + noise(),
            (ty - y).round() as i32 + noise(),
        );
        x += f64::from(dx);
        y += f64::from(dy);
        events.push(TimedEvent {
            t,
            event: InputEvent::MoveRel { dx, dy },
        });
        let button = |down| InputEvent::Button {
            button: MouseButton::Left,
            down,
        };
        match ms % 2000 {
            500 => events.push(TimedEvent {
                t,
                event: button(true),
            }),
            800 => events.push(TimedEvent {
                t,
                event: button(false),
            }),
            _ => {}
        }
        let key = keys[(ms / 1000) as usize % keys.len()];
        match ms % 1000 {
            100 => events.push(TimedEvent {
                t,
                event: InputEvent::Key { key, down: true },
            }),
            180 => events.push(TimedEvent {
                t,
                event: InputEvent::Key { key, down: false },
            }),
            _ => {}
        }
    }
    Recording {
        header: Header::new(false),
        events,
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// The editor in a window of a usual size, tessellated as eframe does.
struct Window {
    v: AmendView,
    ctx: egui::Context,
    at: Pos2,
    modifiers: egui::Modifiers,
}

const SCREEN: Rect = Rect {
    min: Pos2::ZERO,
    max: Pos2::new(1500.0, 950.0),
};

impl Window {
    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(SCREEN),
            events,
            modifiers: self.modifiers,
            ..Default::default()
        };
        let v = &mut self.v;
        let mut output = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut overlay = OverlayMode::Off;
                v.ui(ui, false, &mut overlay);
            });
        });
        let shapes = std::mem::take(&mut output.shapes);
        let _ = self.ctx.tessellate(shapes, output.pixels_per_point);
        output
    }

    fn move_to(&mut self, to: Pos2) {
        self.at = to;
        self.frame(vec![egui::Event::PointerMoved(to)]);
    }

    fn button(&mut self, pressed: bool) {
        self.frame(vec![egui::Event::PointerButton {
            pos: self.at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: self.modifiers,
        }]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, steps: usize) {
        self.move_to(from);
        self.button(true);
        for i in 1..=steps {
            self.move_to(from + (to - from) * (i as f32 / steps as f32));
        }
        self.button(false);
    }

    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        self.modifiers = modifiers;
        self.frame(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        self.modifiers = egui::Modifiers::NONE;
        self.frame(vec![]);
    }

    fn canvas(&mut self) -> Rect {
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(SCREEN),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut overlay = OverlayMode::Off;
                    self.v.ui(ui, false, &mut overlay);
                });
            },
        );
        let fill = self.ctx.style().visuals.extreme_bg_color;
        output
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Rect(r) if r.fill == fill && r.rect.height() >= 150.0 => Some(r.rect),
                _ => None,
            })
            .expect("the canvas")
    }
}

fn frames(w: &mut Window, what: &str, n: usize, mut each: impl FnMut(&mut Window, usize)) {
    let mut worst = 0.0f64;
    let start = Instant::now();
    for i in 0..n {
        let t = Instant::now();
        each(w, i);
        worst = worst.max(ms(t.elapsed()));
    }
    eprintln!(
        "{what}: {n} frames, {:.2} ms a frame, worst {worst:.1} ms",
        ms(start.elapsed()) / n as f64
    );
}

fn open(seconds: u64) -> Window {
    let r = long_recording(seconds);
    eprintln!("{} events", r.events.len());
    let t = Instant::now();
    let v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    eprintln!("AmendView::new: {:.1} ms", ms(t.elapsed()));
    let mut w = Window {
        v,
        ctx: egui::Context::default(),
        at: Pos2::ZERO,
        modifiers: egui::Modifiers::NONE,
    };
    let t = Instant::now();
    w.frame(vec![]);
    eprintln!("first frame: {:.1} ms", ms(t.elapsed()));
    w.frame(vec![]);
    w
}

#[test]
#[ignore]
fn profile_editor_frames() {
    let mut w = open(300);
    frames(&mut w, "idle", 150, |w, _| {
        w.frame(vec![]);
    });
    let canvas = w.canvas();
    frames(&mut w, "pointer moving over the canvas", 150, |w, i| {
        let f = i as f32 / 150.0;
        let at = canvas.lerp_inside(Vec2::new(0.1 + 0.8 * f, 0.5 + 0.3 * (f * 20.0).sin()));
        w.move_to(at);
    });
    w.move_to(Pos2::new(SCREEN.max.x - 2.0, SCREEN.max.y - 2.0));
    w.v.playing = true;
    frames(&mut w, "previewing", 150, |w, _| {
        w.frame(vec![]);
    });
    w.v.playing = false;
}

#[test]
#[ignore]
fn profile_editor_edits() {
    let mut w = open(300);
    let canvas = w.canvas();
    let timed = |w: &mut Window, what: &str, f: &dyn Fn(&mut Window)| {
        let t = Instant::now();
        f(w);
        eprintln!("{what}: {:.1} ms", ms(t.elapsed()));
    };
    for round in 0..2 {
        timed(&mut w, "box tool", &|w| {
            w.key(egui::Key::B, egui::Modifiers::NONE)
        });
        let (a, b) = (
            canvas.lerp_inside(Vec2::new(0.55, 0.35)),
            canvas.lerp_inside(Vec2::new(0.75, 0.65)),
        );
        timed(&mut w, "box select, 10 moves", &|w| w.drag(a, b, 10));
        eprintln!("  selected passes: {}", w.v.selection.passes());
        timed(&mut w, "select tool", &|w| {
            w.key(egui::Key::V, egui::Modifiers::NONE)
        });
        let mid = a + (b - a) / 2.0;
        timed(&mut w, "drag the selection, 10 moves", &|w| {
            w.drag(mid, mid + Vec2::new(60.0, 30.0), 10)
        });
        timed(&mut w, "idle frame after", &|w| {
            w.frame(vec![]);
        });
        timed(&mut w, "Delete", &|w| {
            w.key(egui::Key::Delete, egui::Modifiers::NONE)
        });
        timed(&mut w, "undo", &|w| {
            w.key(egui::Key::Z, egui::Modifiers::COMMAND)
        });
        timed(&mut w, "undo", &|w| {
            w.key(egui::Key::Z, egui::Modifiers::COMMAND)
        });
        timed(&mut w, "redo", &|w| {
            w.key(egui::Key::Y, egui::Modifiers::COMMAND)
        });
        timed(&mut w, "Escape", &|w| {
            w.key(egui::Key::Escape, egui::Modifiers::NONE)
        });
        let _ = round;
    }
}
