//! The native overlay's layered drawing against drawing each frame whole, and
//! workloads for profiling it: `cargo test --release -p follow-gui
//! profile_overlay -- --ignored --nocapture`, under `perf record` for a flame
//! graph.

use crate::amend_view::{AmendView, PointerTracker, Surface, Tool};
use crate::scene::{Item, Layers, Scene};
use eframe::egui::Pos2;
use follow_core::event::{InputEvent, MouseButton, TimedEvent};
use follow_core::keys::Key;
use follow_core::preset::MouseMode;
use follow_core::recording::{Header, Recording};
use follow_core::screens::{Area, MonitorView};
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

/// A scene as a preview would show it `done` of the way through: the played
/// part over the lines, arrowheads passed recoloured, and the cursor moved on.
/// The playhead belongs to the editor, so this is made from a still scene,
/// putting things where `AmendView::scene` does.
fn previewing(still: &Scene, done: f32) -> Scene {
    let mut items = still.items.clone();
    let Some(cursor) = items
        .iter()
        .rposition(|i| matches!(i, Item::Polygon { points, .. } if points.len() == 4))
    else {
        return still.clone();
    };
    let Item::Polygon { colour: played, .. } = items[cursor].clone() else {
        unreachable!()
    };
    // Above the lines, below the arrowheads, or the start's dot without them.
    let at = items
        .iter()
        .position(|i| matches!(i, Item::Arrow { .. }))
        .or_else(|| {
            items
                .iter()
                .position(|i| matches!(i, Item::Disc { colour, .. } if *colour == played))
        })
        .unwrap_or(cursor);
    let path: Vec<[f32; 2]> = items[..at]
        .iter()
        .filter_map(|i| match i {
            Item::Line { points, .. } if points.len() > 2 => Some(points.iter().copied()),
            _ => None,
        })
        .flatten()
        .collect();
    let path = &path[..(path.len() as f32 * done) as usize];
    let arrows = items
        .iter()
        .filter(|i| matches!(i, Item::Arrow { .. }))
        .count();
    let mut passed = (arrows as f32 * done) as usize;
    for item in &mut items {
        if let Item::Arrow { colour, .. } = item {
            if passed > 0 {
                *colour = played;
                passed -= 1;
            }
        }
    }
    if let (Some(&c), Item::Polygon { points, .. }) = (path.last(), &mut items[cursor]) {
        *points = vec![
            c,
            [c[0], c[1] + 17.0],
            [c[0] + 4.5, c[1] + 13.0],
            [c[0] + 11.5, c[1] + 12.0],
        ];
    }
    if path.len() >= 2 {
        items.insert(
            at,
            Item::Line {
                points: path.to_vec(),
                width: 1.5,
                colour: played,
            },
        );
    }
    Scene { items }
}

struct Desk {
    screen: (f64, f64, f64, f64),
    window: (f64, f64),
    px_per_unit: f64,
}

impl Desk {
    fn new(width: f64, height: f64) -> Self {
        Desk {
            screen: (0.0, 0.0, width, height),
            window: (1.0, 1.0),
            px_per_unit: 1.0,
        }
    }

    fn size(&self) -> (i32, i32) {
        (self.screen.2 as i32 - 2, self.screen.3 as i32 - 2)
    }

    fn scene(&self, v: &mut AmendView) -> Scene {
        let surface = v.overlay_view(self.window, self.screen, self.px_per_unit);
        v.scene(&surface)
    }

    /// The scenes of a drag on the overlay, one a step, ending with the scene
    /// after letting go.
    fn drag(&self, v: &mut AmendView, from: Pos2, to: Pos2, steps: usize) -> Vec<Scene> {
        let kind = Surface::Overlay {
            px_per_unit: self.px_per_unit as f32,
        };
        let mut tracker = PointerTracker::default();
        let input = |v: &mut AmendView, p| {
            let surface = v.overlay_view(self.window, self.screen, self.px_per_unit);
            v.pointer_input(&p, &surface, kind);
        };
        input(v, tracker.press(from));
        let mut scenes = Vec::new();
        for i in 1..=steps {
            let at = from + (to - from) * (i as f32 / steps as f32);
            input(v, tracker.moved(at, false));
            scenes.push(self.scene(v));
        }
        input(v, tracker.release(to));
        scenes.push(self.scene(v));
        scenes
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// Times drawing each scene layered, one after another, then whole.
fn frames(layers: &mut Layers, desk: &Desk, scenes: &[Scene], opacity: f32, what: &str) {
    let (w, h) = desk.size();
    let t = Instant::now();
    for scene in scenes {
        let image = layers.draw(scene, w, h, opacity);
        assert_eq!(image.len(), (w * h * 4) as usize);
    }
    let layered = ms(t.elapsed());
    let t = Instant::now();
    for scene in scenes {
        let _ = scene.rasterize(w, h, opacity);
    }
    let whole = ms(t.elapsed());
    let n = scenes.len() as f64;
    eprintln!(
        "{w}x{h} {what}: {:.2} ms a frame drawn whole, {:.2} ms layered",
        whole / n,
        layered / n
    );
}

fn check(layers: &mut Layers, desk: &Desk, scene: &Scene, opacity: f32, what: &str) {
    let (w, h) = desk.size();
    let image = layers.draw(scene, w, h, opacity);
    let reference = scene.rasterize(w, h, opacity);
    assert!(
        image == reference,
        "{what}: not the same as drawing it whole"
    );
    for p in image.as_chunks::<4>().0 {
        assert!(p[..3].iter().all(|c| *c <= p[3]), "{what}: {p:?}");
    }
}

#[test]
fn layered_frames_are_exactly_the_scene_drawn_whole() {
    let mut v = AmendView::new("p".into(), long_recording(20), MouseMode::Relative, true);
    let desk = Desk::new(500.0, 400.0);
    let mut layers = Layers::default();
    let still = desk.scene(&mut v);
    check(&mut layers, &desk, &still, 0.8, "still");
    for arrows in [true, false] {
        v.show_arrows = arrows;
        let still = desk.scene(&mut v);
        for opacity in [0.8, 0.35] {
            for done in [0.1, 0.4, 0.41, 0.75, 1.0] {
                let what = format!("preview {done}, arrows {arrows}, opacity {opacity}");
                check(
                    &mut layers,
                    &desk,
                    &previewing(&still, done),
                    opacity,
                    &what,
                );
            }
        }
    }
    v.show_arrows = true;
    // Drawing a line, then dragging a box, each step and then letting go.
    v.set_tool(Tool::Pen);
    for (i, scene) in desk
        .drag(&mut v, Pos2::new(50.0, 50.0), Pos2::new(300.0, 200.0), 6)
        .iter()
        .enumerate()
    {
        check(&mut layers, &desk, scene, 0.8, &format!("pen step {i}"));
    }
    v.set_tool(Tool::Box);
    for (i, scene) in desk
        .drag(&mut v, Pos2::new(100.0, 80.0), Pos2::new(400.0, 300.0), 6)
        .iter()
        .enumerate()
    {
        check(&mut layers, &desk, scene, 0.8, &format!("box step {i}"));
    }
    // Moving what's selected changes every line at every step.
    v.set_tool(Tool::Select);
    v.select_all();
    let at = desk.scene(&mut v);
    check(&mut layers, &desk, &at, 0.8, "all selected");
    let centre = Pos2::new(250.0, 200.0);
    for (i, scene) in desk
        .drag(&mut v, centre, centre + eframe::egui::vec2(40.0, 25.0), 5)
        .iter()
        .enumerate()
    {
        check(&mut layers, &desk, scene, 0.8, &format!("move step {i}"));
    }
}

/// The still layer is drawn again whenever what's in it changes, and only then.
#[test]
fn the_still_layer_is_redrawn_when_it_changes() {
    let mut v = AmendView::new("p".into(), long_recording(20), MouseMode::Relative, true);
    let mut desk = Desk::new(500.0, 400.0);
    let mut layers = Layers::default();
    let mut opacity = 0.8;
    let redrawn = |layers: &mut Layers, desk: &Desk, v: &mut AmendView, opacity, what| {
        let before = layers.rebuilds();
        let still = desk.scene(v);
        check(layers, desk, &still, opacity, what);
        // A preview's frames keep it.
        let kept = layers.rebuilds();
        for done in [0.2, 0.5, 0.7] {
            check(layers, desk, &previewing(&still, done), opacity, what);
        }
        assert!(layers.rebuilds() <= kept + 1, "{what}: kept in a preview");
        layers.rebuilds() > before
    };
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "first"));
    // The same again: nothing to redraw.
    let still = desk.scene(&mut v);
    let before = layers.rebuilds();
    check(&mut layers, &desk, &still, opacity, "unchanged");
    check(
        &mut layers,
        &desk,
        &previewing(&still, 0.9),
        opacity,
        "later",
    );
    assert_eq!(layers.rebuilds(), before, "unchanged");

    v.select_all();
    v.erase_selection();
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "an edit"));
    v.undo();
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "undo"));
    opacity = 0.5;
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "opacity"));
    desk.px_per_unit = 1.5;
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "scale"));
    desk.window = (40.0, 30.0);
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "view"));
    v.set_screens(MonitorView::default().screens(
        &[Area::new(0, 0, 250, 400), Area::new(250, 0, 250, 400)],
        None,
    ));
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "monitors"));
    desk.screen = (0.0, 0.0, 450.0, 380.0);
    assert!(redrawn(&mut layers, &desk, &mut v, opacity, "desktop size"));
}

#[test]
#[ignore]
fn profile_overlay_frames() {
    let run = |seconds: u64, sizes: &[(f64, f64)]| {
        let recording = long_recording(seconds);
        eprintln!("{seconds} s script");
        for &(width, height) in sizes {
            let mut v = AmendView::new("p".into(), recording.clone(), MouseMode::Relative, true);
            let desk = Desk::new(width, height);
            let mut layers = Layers::default();
            let still = desk.scene(&mut v);
            let (w, h) = desk.size();
            let t = Instant::now();
            let _ = layers.draw(&still, w, h, 0.8);
            eprintln!("{w}x{h} first frame: {:.2} ms", ms(t.elapsed()));
            let preview: Vec<Scene> = (0..60)
                .map(|i| previewing(&still, i as f32 / 60.0))
                .collect();
            frames(&mut layers, &desk, &preview, 0.8, "previewing");
            let end: Vec<Scene> = (0..20)
                .map(|i| previewing(&still, 0.9 + i as f32 / 200.0))
                .collect();
            frames(&mut layers, &desk, &end, 0.8, "the last tenth of a preview");
            v.set_tool(Tool::Pen);
            let drawing = desk.drag(
                &mut v,
                Pos2::new(w as f32 * 0.2, h as f32 * 0.3),
                Pos2::new(w as f32 * 0.7, h as f32 * 0.6),
                30,
            );
            frames(&mut layers, &desk, &drawing[..30], 0.8, "drawing a line");
            v.undo();
            v.set_tool(Tool::Box);
            let boxing = desk.drag(
                &mut v,
                Pos2::new(w as f32 * 0.3, h as f32 * 0.3),
                Pos2::new(w as f32 * 0.6, h as f32 * 0.7),
                30,
            );
            frames(&mut layers, &desk, &boxing[..30], 0.8, "box select");
            v.set_tool(Tool::Select);
            v.select_all();
            let centre = Pos2::new(w as f32 / 2.0, h as f32 / 2.0);
            let moving = desk.drag(&mut v, centre, centre + eframe::egui::vec2(60.0, 30.0), 10);
            frames(&mut layers, &desk, &moving[..10], 0.8, "moving all of it");
        }
    };
    run(300, &[(1920.0, 1080.0), (3840.0, 1080.0)]);
    // A short script, where the picture is mostly empty.
    run(10, &[(1920.0, 1080.0)]);
}
