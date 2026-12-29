//! Workloads for profiling, sized to run for a few seconds in release. Run one
//! with `cargo test --release -p follow-core --test profile -- --ignored
//! --nocapture profile_parse`, under `perf record` for a flame graph.

use follow_core::amend::{path, presses, remove_jitter, Smoothing};
use follow_core::event::{CapturedEvent, InputEvent, MouseButton, TimedEvent};
use follow_core::history::Slice;
use follow_core::hotkey::Hotkeys;
use follow_core::hub::{Combo, Matcher};
use follow_core::keys::Key;
use follow_core::math::{compile, Step};
use follow_core::mathify::{to_math, Style};
use follow_core::player::{play, Controls, LogInjector, PlayPlan, Repeat, VirtualClock};
use follow_core::preset::{MouseMode, PresetStore};
use follow_core::recorder::Recorder;
use follow_core::recording::{Header, Recording, RecordingWriter};
use follow_core::selection::Selection;
use follow_core::templates::TemplateStore;
use follow_core::timeops::{self, Gap, Join, Subdivide};
use follow_core::trace::{decode_png, to_recording, trace, TraceOptions};
use follow_core::transform::{transform, Affine};
use follow_core::vary::VaryConfig;
use std::time::Instant;

/// A hand-made-looking recording: 1 kHz relative motion wandering over the
/// screen, a left-button drag every 2 s and a key tap every second.
pub fn long_recording(seconds: u64) -> Recording {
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
        match ms % 2000 {
            500 => events.push(TimedEvent {
                t,
                event: InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            }),
            800 => events.push(TimedEvent {
                t,
                event: InputEvent::Button {
                    button: MouseButton::Left,
                    down: false,
                },
            }),
            _ => {}
        }
        match ms % 1000 {
            100 => events.push(TimedEvent {
                t,
                event: InputEvent::Key {
                    key: keys[(ms / 1000) as usize % keys.len()],
                    down: true,
                },
            }),
            180 => events.push(TimedEvent {
                t,
                event: InputEvent::Key {
                    key: keys[(ms / 1000) as usize % keys.len()],
                    down: false,
                },
            }),
            _ => {}
        }
    }
    Recording {
        header: Header::new(false),
        events,
    }
}

fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    eprintln!("{what}: {:.1} ms", start.elapsed().as_secs_f64() * 1e3);
    out
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fm-profile-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[ignore]
fn profile_parse() {
    let r = long_recording(300);
    eprintln!("{} events", r.events.len());
    let text = timed("to_jsonl", || r.to_jsonl().unwrap());
    eprintln!("{} MB", text.len() / 1_000_000);
    for _ in 0..3 {
        let back = timed("parse", || Recording::parse(&text).unwrap());
        assert_eq!(back.events.len(), r.events.len());
    }
}

#[test]
#[ignore]
fn profile_timeops() {
    let r = long_recording(300);
    let d = r.duration_us();
    let ranges: Vec<_> = (0..50)
        .map(|i| i * d / 50 + 100_000..i * d / 50 + 400_000)
        .collect();
    for _ in 0..3 {
        timed("cut_many 50 ranges", || {
            timeops::cut_many(&r, &ranges, Gap::Close, Join::Meet).unwrap()
        });
        timed("cut 1 range", || {
            timeops::cut(&r, &(d / 2..d / 2 + 1_000_000), Gap::Close, Join::Meet).unwrap()
        });
        let changes: Vec<_> = ranges.iter().map(|r| (r.clone(), 600_000)).collect();
        timed("retime_many 50 ranges, fill", || {
            timeops::retime_many(&r, &changes, Subdivide::Fill).unwrap()
        });
        timed("trim", || {
            timeops::trim(&r, &(d / 10..d - d / 10), Join::Meet).unwrap()
        });
    }
}

#[test]
#[ignore]
fn profile_transform_and_history() {
    let r = long_recording(300);
    let d = r.duration_us();
    let selection = Selection::new((0..20).map(|i| i * d / 20..i * d / 20 + 3_000_000), d);
    for _ in 0..3 {
        let moved = timed("transform translate", || {
            transform(
                &r,
                false,
                &selection,
                &Affine::translate(40.0, -25.0),
                false,
                true,
                1.0,
            )
            .unwrap()
        });
        timed("transform rotate follows", || {
            transform(
                &r,
                false,
                &selection,
                &Affine::rotate(15.0, (0.0, 0.0)),
                true,
                true,
                1.0,
            )
            .unwrap()
        });
        let now = moved.edit.recording;
        let slice = timed("history back_to", || Slice::back_to(&r, &now));
        timed("history restore", || slice.restore(&now));
        timed("path", || path(&r, false));
        timed("presses", || presses(&r));
        timed("remove_jitter medium", || {
            remove_jitter(&r, false, Smoothing::Medium)
        });
    }
}

#[test]
#[ignore]
fn profile_mathify_and_compile() {
    let r = long_recording(120);
    let lines = timed("to_math lines", || to_math(&r, false, Style::Lines));
    let curves = timed("to_math curves", || to_math(&r, false, Style::Curves));
    eprintln!("{} / {} steps", lines.steps.len(), curves.steps.len());
    for _ in 0..3 {
        timed("compile curves", || compile(&curves.steps, None).unwrap());
    }
    let many: Vec<Step> = (0..20_000)
        .map(|i| Step::Line {
            dx: f64::from(i % 50),
            dy: -f64::from(i % 30),
            duration: "15ms".into(),
        })
        .collect();
    timed("compile 20k lines", || compile(&many, None).unwrap());
}

fn test_png(size: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let mut put = |x: i64, y: i64| {
        for oy in -2..=2 {
            for ox in -2..=2 {
                let (px, py) = (x + ox, y + oy);
                if px >= 0 && py >= 0 && px < i64::from(size) && py < i64::from(size) {
                    let o = ((py as u32 * size + px as u32) * 4) as usize;
                    pixels[o..o + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
    };
    let c = f64::from(size) / 2.0;
    for ring in 1..12 {
        let radius = f64::from(ring) * c / 13.0;
        for a in 0..20_000 {
            let a = f64::from(a) / 20_000.0 * std::f64::consts::TAU;
            put(
                (c + radius * a.cos()) as i64,
                (c + radius * (a * 3.0).sin()) as i64,
            );
        }
    }
    for line in 0..20 {
        let y = i64::from(line) * i64::from(size) / 20;
        for x in 0..i64::from(size) {
            put(x, y + x / 7);
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, size, size);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    out
}

#[test]
#[ignore]
fn profile_trace() {
    let png = test_png(2500);
    for _ in 0..2 {
        let mask = timed("decode_png", || decode_png(&png).unwrap());
        let strokes = timed("trace", || trace(mask));
        let r = timed("to_recording", || {
            to_recording(&strokes, &TraceOptions::default(), true).unwrap()
        });
        eprintln!("{} strokes, {} events", strokes.len(), r.events.len());
    }
}

#[test]
#[ignore]
fn profile_player() {
    let r = long_recording(300);
    let plan = PlayPlan {
        speed: 1.0,
        repeat: Repeat::Count(4),
        gap_us: 0,
        max_runtime_us: None,
        mouse: MouseMode::Relative,
        vary: VaryConfig::default(),
        mouse_resolved: false,
    };
    let clock = VirtualClock::default();
    let mut inj = LogInjector::default();
    let report = timed("play 4 x 300 s", || {
        play(&r, &plan, &mut inj, &clock, &Controls::default()).unwrap()
    });
    eprintln!("{} sent", report.events_sent);
}

#[test]
#[ignore]
fn profile_capture_path() {
    let combo = |s: &str| s.parse::<Combo>().unwrap();
    let mut matcher = Matcher::new();
    matcher.set_table(
        (1..=12)
            .map(|i| (combo(&format!("Ctrl+Alt+F{i}")), i as u16, false))
            .collect(),
    );
    let r = long_recording(300);
    let events: Vec<InputEvent> = r.events.iter().map(|e| e.event).collect();
    timed("matcher 10 x 300 s", || {
        let mut n = 0u64;
        for _ in 0..10 {
            for e in &events {
                if !matches!(matcher.on_event(e), follow_core::hub::Decision::Pass) {
                    n += 1;
                }
            }
        }
        n
    });
    let dir = scratch("recorder");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(dir.join("r.jsonl"))
        .unwrap();
    let writer = RecordingWriter::new(file, &Header::new(false)).unwrap();
    let mut rec = Recorder::new(writer, 0, Hotkeys::default());
    timed("recorder to a file, 300 s", || {
        for e in &r.events {
            rec.feed(&CapturedEvent::new(e.t, e.event)).unwrap();
        }
    });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
#[ignore]
fn profile_stores() {
    let dir = scratch("stores");
    let store = PresetStore::new(dir.clone());
    let small = compile(
        &[Step::Line {
            dx: 100.0,
            dy: 0.0,
            duration: "1s".into(),
        }],
        None,
    )
    .unwrap();
    let base = follow_core::preset::Preset::default();
    for i in 0..300 {
        let name = format!("preset {i}");
        store.save(&name, &base).unwrap();
        store.save_recording(&name, &base, &small).unwrap();
    }
    for _ in 0..3 {
        let names = timed("list 300 presets", || store.list().unwrap());
        timed("load each preset and stat its recording", || {
            for n in &names {
                let p = store.load(n).unwrap();
                let _ = store.recording_path(n, &p).unwrap().exists();
            }
        });
    }
    let templates = TemplateStore::new(&dir);
    let root = dir.join("templates");
    let text = "format = 1\n\n[[steps]]\nline = { dx = 10, dy = 0, duration = \"100ms\" }\n";
    for f in 0..20 {
        let folder = root.join(format!("game{f}"));
        std::fs::create_dir_all(&folder).unwrap();
        for t in 0..50 {
            // Throwaway files in a scratch folder, so nothing can be lost.
            #[allow(clippy::disallowed_methods)]
            std::fs::write(folder.join(format!("t{t}.toml")), text).unwrap();
        }
    }
    for _ in 0..3 {
        let scan = timed("scan 1000 templates", || templates.scan(None).unwrap());
        eprintln!("{} entries", scan.entries.len());
    }
    let big = long_recording(300);
    store.save_recording("preset 0", &base, &big).unwrap();
    for _ in 0..3 {
        timed("load_recording 300 s", || {
            store.load_recording("preset 0", &base).unwrap()
        });
    }
    let _ = std::fs::remove_dir_all(dir);
}
