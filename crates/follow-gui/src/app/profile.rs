//! Whole-window workloads for profiling: frames of the main window as `update`
//! draws them, with many presets, a long recording and a full hub. Run one with
//! `cargo test --release -p follow-gui -- --ignored --nocapture profile_app`.

use super::*;
use follow_core::event::{InputEvent, MouseButton, TimedEvent};
use follow_core::hub::{Hub, Mapping};

fn long_recording(seconds: u64) -> Recording {
    let mut events = Vec::new();
    let (mut x, mut y) = (0.0f64, 0.0f64);
    for ms in 0..seconds * 1000 {
        let t = ms * 1000;
        let s = ms as f64 / 1000.0;
        let (tx, ty) = (
            600.0 * (s * 0.37).sin() + 150.0 * (s * 2.3).cos(),
            350.0 * (s * 0.53).cos() + 120.0 * (s * 1.7).sin(),
        );
        let (dx, dy) = ((tx - x).round() as i32, (ty - y).round() as i32);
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
    }
    Recording {
        header: Header::new(false),
        events,
    }
}

struct Rig {
    app: App,
    ctx: egui::Context,
    root: std::path::PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn rig() -> Rig {
    let root = std::env::temp_dir().join(format!("follow-me-gui-profile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = PresetStore::new(root.clone());
    let small = long_recording(2);
    for i in 0..200 {
        let name = format!("preset {i:03}");
        store.save(&name, &Preset::default()).unwrap();
        store
            .save_recording(&name, &Preset::default(), &small)
            .unwrap();
    }
    store.save("big", &Preset::default()).unwrap();
    store
        .save_recording("big", &Preset::default(), &long_recording(300))
        .unwrap();
    let mut hub = Hub::default();
    for i in 0..40 {
        hub.mappings.push(Mapping::new(
            &format!("Ctrl+Alt+Digit{}", i % 10),
            &format!("preset {i:03}"),
        ));
    }
    store.save_hub(&hub).unwrap();
    let t = Instant::now();
    let mut app = App::with_parts(store, Config::default(), Worker::idle(), None);
    app.refresh_names();
    eprintln!("App::with_parts + refresh_names: {:.1} ms", ms(t.elapsed()));
    Rig {
        app,
        ctx: egui::Context::default(),
        root,
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

impl Rig {
    /// What `update` does, less the pacer and the native overlay.
    fn frame(&mut self) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(1500.0, 950.0),
            )),
            ..Default::default()
        };
        let app = &mut self.app;
        let output = self.ctx.run(input, |ctx| {
            let shared = app.worker.shared.lock().unwrap().clone();
            app.global_shortcuts(ctx, false);
            app.check_monitors(ctx);
            app.clickable.clear();
            app.top_bar(ctx, &shared);
            app.status_bar(ctx);
            app.side_panel(ctx, false);
            app.central(ctx, false);
            app.windows(ctx, &shared);
            app.template_windows(ctx);
            app.image_window(ctx);
            app.overlay_viewport(ctx, false);
            app.save_changes();
        });
        let _ = self.ctx.tessellate(output.shapes, output.pixels_per_point);
    }

    fn frames(&mut self, what: &str, n: usize) {
        let t = Instant::now();
        let mut worst = 0.0f64;
        for _ in 0..n {
            let f = Instant::now();
            self.frame();
            worst = worst.max(ms(f.elapsed()));
        }
        eprintln!(
            "{what}: {:.2} ms a frame, worst {worst:.1} ms",
            ms(t.elapsed()) / n as f64
        );
    }
}

#[test]
#[ignore]
fn profile_app_frames() {
    let mut r = rig();
    r.frames("nothing selected", 60);
    r.app.tab = Tab::Editor;
    let t = Instant::now();
    assert!(r.app.select("big"));
    let selected = t.elapsed();
    let f = Instant::now();
    r.frame();
    eprintln!(
        "select big: {:.1} ms, then first Editor frame: {:.1} ms, {:.1} ms in all",
        ms(selected),
        ms(f.elapsed()),
        ms(t.elapsed())
    );
    r.frames("Editor tab, idle", 150);
    r.app.tab = Tab::Playback;
    r.frames("Playback tab, idle", 150);
    r.app.tab = Tab::Editor;
    let t = Instant::now();
    r.app.hub_view.toggle(&r.app.store, &r.app.worker);
    r.frame();
    eprintln!("Hub opened, first frame: {:.1} ms", ms(t.elapsed()));
    r.frames("Editor tab with the Hub open", 150);
    r.app.hub_view.toggle(&r.app.store, &r.app.worker);
    let t = Instant::now();
    r.app.manager_open = true;
    r.frame();
    eprintln!(
        "template manager opened, first frame: {:.1} ms",
        ms(t.elapsed())
    );
    r.frames("Editor tab with the template manager open", 100);
}
