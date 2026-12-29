use super::*;
use crate::bar::{LABEL_WIDTH, ROW_HEIGHT};
use follow_core::amend::drag_path;
use follow_core::math::{compile, Step};

mod caches;
mod drawing;
mod editing;
mod profile;
mod timeline;

fn circle() -> Recording {
    compile(
        &[Step::Circle {
            radius: 100.0,
            turns: 1.0,
            start_degrees: 0.0,
            clockwise: true,
            duration: "1s".into(),
        }],
        None,
    )
    .unwrap()
}

fn view() -> AmendView {
    AmendView::new("p".into(), circle(), MouseMode::Relative, true)
}

fn screens(areas: &[follow_core::screens::Area]) -> Screens {
    follow_core::screens::MonitorView::default().screens(areas, None)
}

fn canvas_rect() -> Rect {
    Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))
}

/// Drags on the canvas from one path coordinate to another.
fn drag_on(v: &mut AmendView, from: (f64, f64), to: (f64, f64), shift: bool) {
    let surface = v.make_view(canvas_rect());
    let (a, b) = (
        surface.to_screen(from.0, from.1),
        surface.to_screen(to.0, to.1),
    );
    let mut t = PointerTracker::default();
    let feed = |v: &mut AmendView, p: Pointer| v.pointer_input(&p, &surface, Surface::Canvas);
    feed(v, t.press(a));
    for i in 1..=5 {
        let pos = a + (b - a) * (i as f32 / 5.0);
        feed(v, t.moved(pos, shift));
    }
    feed(v, t.release(b));
}

fn click_on(v: &mut AmendView, at: (f64, f64)) {
    let surface = v.make_view(canvas_rect());
    let a = surface.to_screen(at.0, at.1);
    let mut t = PointerTracker::default();
    let p = t.press(a);
    v.pointer_input(&p, &surface, Surface::Canvas);
    let p = t.release(a);
    v.pointer_input(&p, &surface, Surface::Canvas);
}

/// The editor as the app shows it, driven by real pointer events.
struct Driven {
    v: AmendView,
    ctx: egui::Context,
    at: Pos2,
}

impl Driven {
    fn new(v: AmendView) -> Self {
        let mut d = Driven {
            v,
            ctx: egui::Context::default(),
            at: Pos2::ZERO,
        };
        d.frame(vec![]);
        d.frame(vec![]);
        d
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(canvas_rect()),
            events,
            ..Default::default()
        };
        let v = &mut self.v;
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut overlay = OverlayMode::Off;
                v.ui(ui, false, &mut overlay);
            });
        })
    }

    fn move_to(&mut self, to: Pos2) {
        self.at = to;
        self.frame(vec![egui::Event::PointerMoved(to)]);
    }

    fn button(&mut self, button: egui::PointerButton, pressed: bool) {
        self.frame(vec![egui::Event::PointerButton {
            pos: self.at,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]);
    }

    fn drag_with(&mut self, button: egui::PointerButton, from: Pos2, to: Pos2, steps: usize) {
        self.move_to(from);
        self.button(button, true);
        for i in 1..=steps {
            self.move_to(from + (to - from) * (i as f32 / steps as f32));
        }
        self.button(button, false);
        self.frame(vec![]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, steps: usize) {
        self.drag_with(egui::PointerButton::Primary, from, to, steps);
    }

    fn click(&mut self, at: Pos2) {
        self.drag(at, at, 1);
    }

    /// The first row's bars in the timing strip, and where time 0 and the end are.
    fn strip(&mut self) -> (Vec<Rect>, Pos2, f32) {
        let output = self.frame(vec![]);
        let mut bars: Vec<Rect> = Vec::new();
        let mut label = None;
        let mut right = 0.0f32;
        for clipped in &output.shapes {
            match &clipped.shape {
                egui::Shape::Rect(r)
                    if r.fill == colour32(MARKER) || r.fill == colour32(SELECTED) =>
                {
                    if r.rect.height() == ROW_HEIGHT - 4.0 {
                        bars.push(r.rect);
                        right = clipped.clip_rect.right();
                    }
                }
                egui::Shape::Text(t) if t.galley.text() == "Mouse left" => label = Some(t.pos),
                _ => {}
            }
        }
        let label = label.expect("a row for the left button");
        bars.retain(|b| (b.top() - label.y).abs() < 5.0);
        bars.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let left = label.x + LABEL_WIDTH;
        let middle = Pos2::new(left, bars[0].center().y);
        (bars, middle, right - bar::END_ROOM - left)
    }

    /// Where each piece of text shown is, with the text.
    fn texts(&mut self) -> Vec<(String, Rect)> {
        let output = self.frame(vec![]);
        output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_string(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                )),
                _ => None,
            })
            .collect()
    }

    fn text(&mut self, part: &str) -> Option<Rect> {
        self.texts()
            .into_iter()
            .find_map(|(text, rect)| text.contains(part).then_some(rect))
    }

    fn canvas(&mut self) -> Rect {
        let output = self.frame(vec![]);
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

fn left() -> Input {
    Input::Button(MouseButton::Left)
}

/// A press from 0.3s to 0.6s, in a script that's 1.2s long.
fn timed_press(moving: bool, others: u64) -> AmendView {
    let step = if moving {
        Step::Line {
            dx: 500.0,
            dy: 0.0,
            duration: "1200ms".into(),
        }
    } else {
        Step::Wait {
            duration: "1200ms".into(),
        }
    };
    let mut r = compile(&[step], None).unwrap();
    r = add_press(&r, left(), 300_000, 300_000).unwrap();
    let key = Input::Key(Key::from_name("KeyW").unwrap());
    for i in 0..others {
        r = add_press(&r, key, 620_000 + i * 28_000, 9_000).unwrap();
    }
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    // Where a drag lands exactly is what's tested.
    v.bar.snap = false;
    v
}

fn left_press(v: &AmendView) -> Press {
    *v.presses.iter().find(|p| p.input == left()).unwrap()
}

/// A script that wanders, with a press across much of it, and some ties.
fn wander(len: i32, absolute: bool, homed: bool) -> Recording {
    use follow_core::event::TimedEvent;
    let mut events = Vec::new();
    let (mut x, mut y, mut t) = (0, 0, 0);
    for i in 0..len {
        let (dx, dy) = match i * 5 / len {
            0 => (4, 1),
            1 => (1, 3),
            2 => (-2, 2),
            3 => (3, -3),
            _ => (5, 0),
        };
        (x, y) = (x + dx, y + dy);
        // Every seventh shares the microsecond before.
        t += if i % 7 == 0 { 0 } else { 8000 };
        let event = if absolute {
            InputEvent::MoveAbs {
                x: x + 200,
                y: y + 100,
            }
        } else {
            InputEvent::MoveRel { dx, dy }
        };
        events.push(TimedEvent { t, event });
    }
    let mut header = follow_core::recording::Header::new(homed);
    header.homed = homed;
    let r = Recording { header, events };
    add_press(&r, left(), t / 5, t / 2).unwrap()
}

fn wandering(absolute: bool, homed: bool) -> AmendView {
    wandering_for(300, absolute, homed)
}

fn wandering_for(len: i32, absolute: bool, homed: bool) -> AmendView {
    let mode = if absolute || homed {
        MouseMode::Absolute
    } else {
        MouseMode::Relative
    };
    let mut v = AmendView::new("p".into(), wander(len, absolute, homed), mode, true);
    v.bar.snap = false;
    v
}

impl Driven {
    fn bar(&mut self) -> bar::Geometry {
        self.frame(vec![]);
        self.v.bar_area.expect("the bar")
    }

    /// Where a time is in the range row, where the handles are.
    fn on_range(&self, g: &bar::Geometry, t: i64) -> Pos2 {
        Pos2::new(self.v.bar.x_at(g, t), g.rect.top() + 22.0)
    }

    fn trim(&mut self, side: Side, to: i64) {
        let g = self.bar();
        let from = match side {
            Side::Start => 0,
            Side::End => self.v.recording.duration_us() as i64,
        };
        let (from, to) = (self.on_range(&g, from), self.on_range(&g, to));
        self.drag(from, to, 9);
    }
}

fn drag(v: &mut AmendView, surface: &View, from: Pos2, to: Pos2) {
    let mut t = PointerTracker::default();
    for pointer in [t.press(from), t.moved(to, false), t.release(to)] {
        v.pointer_input(&pointer, surface, Surface::Canvas);
    }
}
