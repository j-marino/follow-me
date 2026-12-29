use super::*;
use crate::amend_view::Surface;
use follow_core::keys::Key;
use overlay::overlay_area;
use std::cell::Cell;

thread_local! {
    static DISK: Cell<usize> = const { Cell::new(0) };
}

/// Counts files looked at, for tests that frames don't.
pub(super) fn disk_touched() {
    DISK.with(|d| d.set(d.get() + 1));
}

fn disk_touches() -> usize {
    DISK.with(Cell::get)
}

#[test]
fn the_overlay_never_exactly_covers_the_desktop() {
    let screen = (-1920.0, 0.0, 3840.0, 1080.0);
    let (x, y, w, h) = overlay_area(screen);
    assert!(x > screen.0 && y > screen.1);
    assert!(x + w < screen.0 + screen.2 && y + h < screen.1 + screen.3);
}

/// An app on its own folder, with "a" open and a line drawn but not saved.
struct Rig {
    app: App,
    ctx: egui::Context,
    root: std::path::PathBuf,
    /// "a" as it is on disk, and with the unsaved line.
    saved: Recording,
    edited: Recording,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn wobbly(y: i32) -> Recording {
    Recording {
        header: Header::new(false),
        events: (1..=120)
            .map(|i| follow_core::event::TimedEvent {
                t: i * 8000,
                event: follow_core::event::InputEvent::MoveRel {
                    dx: 4,
                    dy: if i % 2 == 0 { y } else { -y },
                },
            })
            .collect(),
    }
}

fn rig() -> Rig {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("follow-me-gui-test-{}-{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = PresetStore::new(root.clone());
    for (name, y) in [("a", 1), ("b", 3)] {
        store.save(name, &Preset::default()).unwrap();
        store
            .save_recording(name, &Preset::default(), &wobbly(y))
            .unwrap();
    }
    let mut app = App::with_parts(store, Config::default(), Worker::idle(), None);
    app.refresh_names();
    assert!(app.select("a"));
    app.sync_amend();
    let mut rig = Rig {
        app,
        ctx: egui::Context::default(),
        root,
        saved: wobbly(1),
        edited: wobbly(1),
    };
    rig.edit();
    rig
}

impl Rig {
    fn edit(&mut self) {
        let view = self.app.amend.as_mut().unwrap();
        view.set_tool(Tool::Line);
        let rect = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let surface = view.make_view(rect);
        let mut pointer = PointerTracker::default();
        let (from, to) = (Pos2::new(100.0, 100.0), Pos2::new(300.0, 160.0));
        for p in [
            pointer.press(from),
            pointer.moved(to, false),
            pointer.release(to),
        ] {
            view.pointer_input(&p, &surface, Surface::Canvas);
        }
        assert!(view.is_dirty());
        self.edited = view.current().clone();
    }

    fn on_disk(&self, name: &str) -> Recording {
        let preset = self.app.store.load(name).unwrap();
        self.app.store.load_recording(name, &preset).unwrap()
    }

    fn steps_in(&self, name: &str) -> usize {
        self.app.store.load(name).unwrap().steps.len()
    }

    fn has_edits(&self) -> bool {
        self.app
            .amend
            .as_ref()
            .is_some_and(|a| a.is_dirty() && *a.current() == self.edited)
    }

    /// A folder where the backup goes, so saving "a" fails.
    fn break_saving(&self) {
        std::fs::create_dir(self.root.join("presets/a/recording.jsonl.bak")).unwrap();
    }
}

/// Every kind of [`Next`]: a new one doesn't compile until it's added here.
fn risky() -> Vec<Next> {
    let (a, b) = (|| "a".to_string(), || "b".to_string());
    let every = |next: &Next| match next {
        Next::Open(_)
        | Next::Edit(_)
        | Next::New
        | Next::Duplicate(_)
        | Next::Merge(_)
        | Next::Chain(_)
        | Next::Import
        | Next::FromImage
        | Next::RemoveJitter(..)
        | Next::ToMath(..)
        | Next::Record(_)
        | Next::AddTemplate(..)
        | Next::Close => (),
    };
    let risky = vec![
        Next::Open(b()),
        Next::Edit(b()),
        Next::New,
        Next::Duplicate(a()),
        Next::Duplicate(b()),
        Next::Merge(vec![a(), b()]),
        Next::Chain(vec![a(), b()]),
        Next::Import,
        Next::FromImage,
        Next::RemoveJitter(b(), Smoothing::Strong),
        Next::ToMath(b(), Style::Lines),
        Next::Record(a()),
        Next::AddTemplate(Box::new(line_template()), None),
        Next::Close,
    ];
    risky.iter().for_each(every);
    risky
}

fn line_template() -> follow_core::templates::Template {
    follow_core::templates::Template {
        description: String::new(),
        units_per_degree: None,
        steps: vec![follow_core::math::Step::Line {
            dx: 40.0,
            dy: 0.0,
            duration: "200ms".into(),
        }],
    }
}

#[test]
fn adding_a_template_is_one_undo_of_steps_and_mode() {
    let mut r = rig();
    r.app.amend.as_mut().unwrap().revert();
    r.app
        .ask_first(Next::AddTemplate(Box::new(line_template()), None));
    assert!(r.app.pending.is_none(), "nothing unsaved to ask about");
    assert_eq!(r.steps_in("a"), 1, "saved straight away");
    let e = r.app.editing.as_mut().unwrap();
    assert!(r
        .app
        .message
        .as_deref()
        .is_some_and(|m| m.contains("instead of its recording")));
    e.history.step(&mut e.draft, true);
    assert!(e.draft.steps.is_empty());
    e.history.step(&mut e.draft, false);
    assert_eq!(e.draft.steps.len(), 1);
}

#[test]
fn a_template_that_cant_be_added_changes_nothing() {
    let mut r = rig();
    r.app.amend.as_mut().unwrap().revert();
    let placed = follow_core::templates::Template {
        steps: vec![follow_core::math::Step::MoveTo { x: 3, y: 3 }],
        ..line_template()
    };
    let before = r.app.editing.as_ref().unwrap().draft.clone();
    r.app.ask_first(Next::AddTemplate(Box::new(placed), None));
    assert_eq!(r.app.editing.as_ref().unwrap().draft, before);
    assert!(r
        .app
        .message
        .as_deref()
        .is_some_and(|m| m.starts_with("Not added")));
}

#[test]
fn anything_that_would_lose_edits_asks_and_does_nothing_yet() {
    for next in risky() {
        let mut r = rig();
        r.app.ask_first(next.clone());
        assert!(r.app.pending.is_some(), "{next:?} didn't ask");
        assert!(r.has_edits() && r.app.is_editing("a"), "{next:?}");
        assert_eq!(r.on_disk("a"), r.saved, "{next:?}");
        assert_eq!(r.steps_in("a") + r.steps_in("b"), 0, "{next:?}");
        assert_eq!(r.app.store.list().unwrap().len(), 2, "{next:?}");

        r.app.answer(Answer::Cancel, &r.ctx);
        assert!(r.app.pending.is_none() && r.has_edits(), "{next:?}");
    }
}

#[test]
fn a_failed_save_goes_no_further() {
    for next in risky() {
        let mut r = rig();
        r.break_saving();
        r.app.ask_first(next.clone());
        r.app.answer(Answer::Save, &r.ctx);
        assert!(r.app.pending.is_some(), "{next:?} carried on");
        assert!(r.app.unsaved_error.is_some(), "{next:?} gave no reason");
        assert!(r.has_edits() && r.app.is_editing("a"), "{next:?}");
        assert_eq!(r.steps_in("b"), 0, "{next:?}");
        assert_eq!(r.app.store.list().unwrap().len(), 2, "{next:?}");
    }
}

#[test]
fn save_keeps_the_edits_then_carries_on() {
    // Import opens a file picker, so it's left out.
    for next in risky().into_iter().filter(|n| !matches!(n, Next::Import)) {
        let mut r = rig();
        r.app.ask_first(next.clone());
        r.app.answer(Answer::Save, &r.ctx);
        assert!(r.app.pending.is_none(), "{next:?}");
        assert_eq!(r.on_disk("a"), r.edited, "{next:?}");
    }
}

#[test]
fn dont_save_leaves_the_file_as_it_was() {
    for next in risky().into_iter().filter(|n| !matches!(n, Next::Import)) {
        let mut r = rig();
        r.app.ask_first(next.clone());
        r.app.answer(Answer::DontSave, &r.ctx);
        assert!(r.app.pending.is_none(), "{next:?}");
        assert_eq!(r.on_disk("a"), r.saved, "{next:?}");
    }
}

#[test]
fn converting_another_preset_converts_that_one() {
    for answer in [Answer::Save, Answer::DontSave] {
        let mut r = rig();
        r.app.ask_first(Next::ToMath("b".into(), Style::Lines));
        r.app.answer(answer, &r.ctx);
        assert!(r.steps_in("b") > 0, "{answer:?}");
        assert_eq!(r.steps_in("a"), 0, "{answer:?}");
    }
}

#[test]
fn removing_jitter_from_another_preset_smooths_that_one() {
    let mut r = rig();
    r.app
        .ask_first(Next::RemoveJitter("b".into(), Smoothing::Strong));
    r.app.answer(Answer::Save, &r.ctx);
    let view = r.app.amend.as_ref().unwrap();
    assert!(view.preset == "b" && view.is_dirty());
    assert_eq!(r.on_disk("a"), r.edited);
}

#[test]
fn a_preset_that_wont_open_doesnt_get_another_changed_instead() {
    let b = || "b".to_string();
    for next in [
        Next::ToMath(b(), Style::Lines),
        Next::RemoveJitter(b(), Smoothing::Strong),
        Next::Open(b()),
    ] {
        let mut r = rig();
        std::fs::write(r.root.join("presets/b/preset.toml"), "not toml [").unwrap();
        r.app.ask_first(next.clone());
        r.app.answer(Answer::DontSave, &r.ctx);
        assert!(r.has_edits() && r.app.is_editing("a"), "{next:?}");
        assert_eq!(r.steps_in("a"), 0, "{next:?}");
    }
}

#[test]
fn acting_on_the_open_preset_keeps_its_edits_without_asking() {
    let a = || "a".to_string();
    for next in [Next::Open(a()), Next::Edit(a()), Next::Record("b".into())] {
        let mut r = rig();
        r.app.ask_first(next.clone());
        assert!(r.app.pending.is_none() && r.has_edits(), "{next:?}");
    }
    let mut r = rig();
    r.app.ask_first(Next::RemoveJitter(a(), Smoothing::Strong));
    let view = r.app.amend.as_mut().unwrap();
    view.undo();
    assert_eq!(*view.current(), r.edited, "one Undo from the smoothing");
}

#[test]
fn converting_the_open_preset_stops_if_it_cant_save() {
    let mut r = rig();
    r.break_saving();
    r.app.ask_first(Next::ToMath("a".into(), Style::Lines));
    assert!(r.has_edits());
    assert_eq!(r.steps_in("a"), 0);
}

#[test]
fn renaming_keeps_edits_and_undo() {
    let mut r = rig();
    r.app.renaming = Some(("a".into(), "c".into()));
    r.app.commit_rename();
    r.app.sync_amend();
    assert!(r.has_edits() && r.app.is_editing("c"));
    r.app.save_unsaved().unwrap();
    assert_eq!(r.on_disk("c"), r.edited);
    let view = r.app.amend.as_mut().unwrap();
    view.undo();
    assert_eq!(*view.current(), r.saved);
}

#[test]
fn renaming_a_part_doesnt_break_the_chain_thats_open() {
    let mut r = rig();
    r.app.save_unsaved().unwrap();
    r.app.chain_selected(&["a".to_string(), "b".to_string()]);
    let chain = r.app.editing.as_ref().unwrap().name.clone();
    r.app.renaming = Some(("b".into(), "c".into()));
    r.app.commit_rename();
    r.app.editing.as_mut().unwrap().draft.speed = 2.0;
    r.app.save_changes();
    assert_eq!(r.app.store.load(&chain).unwrap().chain[1].preset, "c");
}

#[test]
fn setting_every_countdown_keeps_edits() {
    let mut r = rig();
    r.app.config.timers.play_countdown_secs = 9;
    r.app.apply_play_countdown();
    r.app.sync_amend();
    assert!(r.has_edits());
    assert_eq!(r.app.editing.as_ref().unwrap().draft.start_delay_secs, 9);
}

#[test]
fn a_hotkey_recording_isnt_saved_over_and_edits_go_to_undo() {
    let mut r = rig();
    let fresh = wobbly(7);
    r.app
        .store
        .save_recording("a", &Preset::default(), &fresh)
        .unwrap();
    r.app.ask_first(Next::New);
    r.app.recording_finished("a");
    assert!(r.app.pending.is_none(), "the question no longer applies");
    let view = r.app.amend.as_mut().unwrap();
    assert!(!view.is_dirty() && *view.current() == fresh);
    view.undo();
    assert!(r.has_edits());
}

#[test]
fn a_cancelled_recording_leaves_edits_alone() {
    let mut r = rig();
    r.app.recording_finished("a");
    assert!(r.has_edits());
}

/// Steps with a half-typed duration, which can't be saved.
fn rig_with_invalid_settings() -> Rig {
    let mut r = rig();
    r.app.save_unsaved().unwrap();
    r.app.sync_amend();
    let wait = |duration: &str| follow_core::math::Step::Wait {
        duration: duration.into(),
    };
    r.app.editing.as_mut().unwrap().draft.steps = vec![wait("1s"), wait("5q")];
    r.app.save_changes();
    r
}

#[test]
fn settings_that_cant_save_arent_dropped_without_asking() {
    for next in risky() {
        // This keeps the preset open, with its settings as they are.
        if matches!(next, Next::Record(_)) {
            continue;
        }
        let mut r = rig_with_invalid_settings();
        r.app.ask_first(next.clone());
        assert!(r.app.pending.is_some(), "{next:?} didn't ask");
        r.app.answer(Answer::Save, &r.ctx);
        assert!(r.app.unsaved_error.is_some(), "{next:?} carried on");
        let e = r.app.editing.as_ref().unwrap();
        assert!(e.name == "a" && e.draft.steps.len() == 2, "{next:?}");
        assert_eq!(r.app.store.list().unwrap().len(), 2, "{next:?}");
    }
}

#[test]
fn reopening_or_converting_keeps_settings_that_cant_save() {
    let a = || "a".to_string();
    for next in [
        Next::Open(a()),
        Next::Edit(a()),
        Next::ToMath(a(), Style::Lines),
    ] {
        let mut r = rig_with_invalid_settings();
        r.app.ask_first(next.clone());
        let steps = &r.app.editing.as_ref().unwrap().draft.steps;
        assert_eq!(steps.len(), 2, "{next:?}");
        assert_eq!(r.steps_in("a"), 0, "{next:?}");
    }
    let mut r = rig_with_invalid_settings();
    r.app.convert_steps();
    assert_eq!(r.app.editing.as_ref().unwrap().draft.steps.len(), 2);
}

#[test]
fn closing_without_saving_settings_that_cant_save_closes() {
    let mut r = rig_with_invalid_settings();
    r.app.ask_first(Next::Close);
    r.app.answer(Answer::DontSave, &r.ctx);
    let e = r.app.editing.as_ref().unwrap();
    assert!(e.draft == e.saved, "or closing would ask again, for ever");
}

#[test]
fn putting_a_bad_setting_back_lets_save_work_again() {
    let mut r = rig_with_invalid_settings();
    r.app.editing.as_mut().unwrap().draft.steps.clear();
    r.app.save_changes();
    assert!(r.app.save_unsaved().is_ok());
}

#[test]
fn file_names_become_valid_preset_names() {
    assert_eq!(name_from_path("/tmp/my drawing (2).png"), "my drawing -2");
    assert_eq!(name_from_path("/tmp/tree.png"), "tree");
    assert_eq!(name_from_path(""), "");
}

#[test]
fn changing_mouse_mode_updates_the_open_editor() {
    let mut r = rig();
    r.app.save_unsaved().unwrap();
    let mut recording = r.on_disk("a");
    recording.events.insert(
        0,
        follow_core::event::TimedEvent {
            t: 0,
            event: follow_core::event::InputEvent::MoveAbs { x: 900, y: 500 },
        },
    );
    r.app
        .store
        .save_recording("a", &Preset::default(), &recording)
        .unwrap();
    r.app.select("a");
    r.app.sync_amend();
    r.app.editing.as_mut().unwrap().draft.mouse_mode = MouseMode::Absolute;
    r.app.save_changes();
    r.app.sync_amend();
    assert!(r.app.amend.as_ref().unwrap().is_fixed());
}

fn shown_text(r: &mut Rig, draw: impl Fn(&mut egui::Ui, &mut Editing)) -> String {
    let ctx = r.ctx.clone();
    let e = r.app.editing.as_mut().unwrap();
    let mut text = String::new();
    for _ in 0..3 {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| draw(ui, e));
        });
        for shape in &output.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                text.push_str(t.galley.text());
                text.push('|');
            }
        }
    }
    text
}

#[test]
fn hub_window_takes_a_combination_and_settings_then_refuse_its_key() {
    let mut r = rig();
    r.app.hub_view.add_for(&r.app.store, &r.app.worker, "b");
    assert!(r.app.hub_view.is_listening());
    r.app.worker.shared.lock().unwrap().heard_combo = Some("F13".parse().unwrap());
    let shared = r.app.worker.shared.lock().unwrap().clone();
    let ctx = r.ctx.clone();
    let _ = ctx.run(egui::RawInput::default(), |ctx| r.app.windows(ctx, &shared));
    assert!(!r.app.hub_view.is_listening());
    assert!(r.app.worker.shared.lock().unwrap().heard_combo.is_none());
    let (hub, _) = r.app.store.hub().unwrap();
    assert_eq!(hub.mappings.len(), 1);
    assert_eq!(
        (&*hub.mappings[0].combo, &*hub.mappings[0].preset),
        ("F13", "b")
    );
    assert_eq!(r.app.hub_view.combos_for(&r.app.store, "b"), ["F13"]);

    let f13 = Key::from_name("F13").unwrap();
    let mut hotkeys = r.app.hotkeys;
    hotkeys.record = f13;
    r.app.set_hotkeys(hotkeys);
    assert_ne!(r.app.hotkeys.record, f13);
    assert!(r
        .app
        .settings_error
        .as_deref()
        .is_some_and(|e| e.contains("used by the hub, for b")));
}

fn press(r: &mut Rig, key: egui::Key, modifiers: egui::Modifiers) {
    let input = key_input(key, modifiers);
    let _ = r.ctx.run(input, |ctx| r.app.global_shortcuts(ctx, false));
}

fn key_input(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
    egui::RawInput {
        events: vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }],
        modifiers,
        ..Default::default()
    }
}

#[test]
fn esc_in_the_main_window_leaves_edit() {
    let mut r = rig();
    r.app.overlay = OverlayMode::Edit;
    press(&mut r, egui::Key::Escape, egui::Modifiers::NONE);
    assert_eq!(r.app.overlay, OverlayMode::Off);
}

#[test]
fn del_only_deletes_a_preset_when_the_list_was_clicked_last() {
    let mut r = rig();
    press(&mut r, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(
        r.app.confirm_delete.is_none(),
        "it was meant for the Editor"
    );
    r.app.list_focused = true;
    press(&mut r, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(r.app.confirm_delete.is_some());
}

#[test]
fn the_main_windows_shortcuts_do_what_the_readme_says() {
    let mut r = rig();
    press(&mut r, egui::Key::F2, egui::Modifiers::NONE);
    assert_eq!(r.app.renaming, Some(("a".into(), "a".into())));
    r.app.renaming = None;
    press(&mut r, egui::Key::N, egui::Modifiers::COMMAND);
    assert!(
        matches!(r.app.pending, Some(Next::New)),
        "asks first, as \"a\" has edits"
    );
    r.app.answer(Answer::Cancel, &r.ctx);
    press(&mut r, egui::Key::Comma, egui::Modifiers::COMMAND);
    assert!(r.app.settings_open);
    press(&mut r, egui::Key::H, egui::Modifiers::COMMAND);
    assert!(r.app.hub_view.open);
    press(&mut r, egui::Key::H, egui::Modifiers::COMMAND);
    assert!(!r.app.hub_view.open);
}

/// As DEVELOPMENT.md promises.
#[test]
fn keys_for_the_template_manager_never_reach_the_presets() {
    let mut r = rig();
    r.app.list_focused = true;
    r.app.manager.focused = true;
    press(&mut r, egui::Key::Delete, egui::Modifiers::NONE);
    press(&mut r, egui::Key::F2, egui::Modifiers::NONE);
    assert!(r.app.confirm_delete.is_none() && r.app.renaming.is_none());

    let undo_in_editor = |r: &mut Rig| {
        let ctx = r.ctx.clone();
        let input = key_input(egui::Key::Z, egui::Modifiers::COMMAND);
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| r.app.amend_tab(ui));
        });
    };
    undo_in_editor(&mut r);
    assert!(r.has_edits(), "the drawing keeps its edit");
    r.app.manager.focused = false;
    undo_in_editor(&mut r);
    assert!(!r.has_edits(), "which Ctrl+Z takes back otherwise");

    r.app.tab = Tab::Steps;
    let e = r.app.editing.as_mut().unwrap();
    e.history.settle(&e.draft);
    e.draft.steps = vec![follow_core::math::Step::Wait {
        duration: "1s".into(),
    }];
    e.history.settle(&e.draft);
    let undo_in_steps = |r: &mut Rig| {
        let ctx = r.ctx.clone();
        let names = r.app.preset_names();
        let input = key_input(egui::Key::Z, egui::Modifiers::COMMAND);
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                r.app.tab_body(ui, false, &names, false, &mut None);
            });
        });
        r.app.editing.as_ref().unwrap().draft.steps.len()
    };
    r.app.manager.focused = true;
    assert_eq!(undo_in_steps(&mut r), 1, "the steps keep theirs");
    r.app.manager.focused = false;
    assert_eq!(undo_in_steps(&mut r), 0);
}

/// As README.md, Settings, says.
#[test]
fn typing_keys_and_other_hotkeys_are_refused() {
    let mut r = rig();
    let before = r.app.hotkeys;
    for (key, why) in [("KeyA", "is for typing"), ("F10", "another hotkey")] {
        let mut hotkeys = before;
        hotkeys.record = Key::from_name(key).unwrap();
        r.app.set_hotkeys(hotkeys);
        assert_eq!(r.app.hotkeys, before, "{key}");
        let error = r.app.settings_error.take().unwrap_or_default();
        assert!(error.contains(why), "{key}: {error}");
    }
    let mut hotkeys = before;
    hotkeys.record = Key::from_name("F6").unwrap();
    r.app.set_hotkeys(hotkeys);
    assert_eq!(r.app.hotkeys.record, hotkeys.record);
    assert_eq!(
        r.app.store.config().unwrap().hotkeys(),
        hotkeys,
        "and saved"
    );
}

#[test]
fn absolute_steps_arent_offered_a_switch_that_breaks_them() {
    let mut r = rig();
    let e = r.app.editing.as_mut().unwrap();
    e.draft.mouse_mode = MouseMode::Absolute;
    e.draft.steps = vec![follow_core::math::Step::MoveTo { x: 5, y: 5 }];
    let store = PresetStore::new(r.root.clone());
    let text = shown_text(&mut r, |ui, e| {
        math_ui(ui, e, &store, false, true);
    });
    assert!(!text.contains("switch to it"), "{text}");
}

#[test]
fn a_pin_saves_its_mouse_mode_with_the_recording_and_undoes_both() {
    let mut r = rig();
    r.app.amend.as_mut().unwrap().revert();
    let mode_on_disk = |r: &Rig| r.app.store.load("a").unwrap().mouse_mode;
    let view = r.app.amend.as_mut().unwrap();
    view.select_all();
    view.pin_to_screen();
    assert!(view.is_dirty());
    assert_eq!(
        mode_on_disk(&r),
        MouseMode::Relative,
        "not until it's saved"
    );
    r.app.sync_amend();
    assert!(r.app.amend.as_ref().unwrap().is_fixed(), "still pinned");

    r.app.save_unsaved().unwrap();
    assert_eq!(mode_on_disk(&r), MouseMode::Absolute);
    assert_eq!(r.on_disk("a"), *r.app.amend.as_ref().unwrap().current());
    assert_eq!(
        r.app.editing.as_ref().unwrap().draft.mouse_mode,
        MouseMode::Absolute,
        "the Playback tab shows it"
    );
    r.app.sync_amend();
    assert!(!r.app.has_unsaved());

    r.app.amend.as_mut().unwrap().undo();
    r.app.sync_amend();
    r.app.save_unsaved().unwrap();
    assert_eq!(mode_on_disk(&r), MouseMode::Relative);
    assert_eq!(r.on_disk("a"), r.saved);
}

#[test]
fn a_pin_that_cant_be_saved_leaves_the_preset_as_it_was() {
    let mut r = rig();
    r.app.amend.as_mut().unwrap().revert();
    let view = r.app.amend.as_mut().unwrap();
    view.select_all();
    view.pin_to_screen();
    r.break_saving();
    assert!(r.app.save_unsaved().is_err());
    assert_eq!(
        r.app.store.load("a").unwrap().mouse_mode,
        MouseMode::Relative
    );
    assert_eq!(r.on_disk("a"), r.saved);
    assert_eq!(
        r.app.editing.as_ref().unwrap().saved.mouse_mode,
        MouseMode::Relative
    );
    assert!(r.app.has_unsaved_edits(), "the pin is still there to save");
}

fn wait(duration: &str) -> follow_core::math::Step {
    follow_core::math::Step::Wait {
        duration: duration.into(),
    }
}

#[test]
fn math_undo_takes_back_a_gesture_at_a_time_and_keeps_the_last_100() {
    let mut draft = Preset::default();
    let mut history = MathHistory::default();
    history.settle(&draft);
    for n in 1..=150 {
        draft.steps = vec![wait("1s"); n];
        history.settle(&draft);
    }
    assert_eq!(history.undo.len(), 100);
    history.step(&mut draft, true);
    assert_eq!(draft.steps.len(), 149);

    draft.steps.clear();
    draft.mouse_mode = MouseMode::Absolute;
    draft.units_per_degree = Some(2.0);
    history.settle(&draft);
    assert!(history.redo.is_empty(), "a new change drops Redo");
    history.step(&mut draft, true);
    assert_eq!(
        (draft.steps.len(), draft.mouse_mode, draft.units_per_degree),
        (149, MouseMode::Relative, None),
        "one gesture, one undo"
    );
}

#[test]
fn shift_click_selects_a_range_from_the_first_row_clicked() {
    let mut r = rig();
    r.app.save_unsaved().unwrap();
    for name in ["c", "d"] {
        r.app.store.save(name, &Preset::default()).unwrap();
    }
    r.app.refresh_names();
    r.app.selection = vec!["b".into()];
    r.app.row_clicked("d", egui::Modifiers::SHIFT);
    assert_eq!(r.app.selection, ["b", "c", "d"]);
    r.app.row_clicked("a", egui::Modifiers::SHIFT);
    assert_eq!(r.app.selection, ["b", "a"], "still from b");
    r.app.row_clicked("d", egui::Modifiers::COMMAND);
    assert_eq!(r.app.selection, ["b", "a", "d"]);
    r.app.row_clicked("a", egui::Modifiers::COMMAND);
    assert_eq!(r.app.selection, ["b", "d"]);
}

#[test]
fn right_clicking_outside_the_selection_acts_on_that_row_only() {
    let mut r = rig();
    r.app.selection = vec!["a".into(), "b".into()];
    assert_eq!(r.app.right_clicked_group("b"), ["a", "b"]);
    r.app.selection = vec!["a".into()];
    assert_eq!(r.app.right_clicked_group("b"), ["b"]);
}

#[test]
fn typing_a_new_name_replaces_the_old_one() {
    let mut r = rig();
    r.app.start_rename("a");
    let ctx = r.ctx.clone();
    for events in [vec![], vec![egui::Event::Text("x".into())]] {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| r.app.side_panel(ctx, false));
    }
    assert_eq!(r.app.renaming, Some(("a".into(), "x".into())));
}

#[test]
fn a_chain_loop_isnt_saved_but_a_missing_part_is() {
    let mut r = rig();
    let part = |name: &str| ChainItem {
        preset: name.into(),
        count: 1,
        gap_ms: 0,
    };
    r.app.editing.as_mut().unwrap().draft.chain = vec![part("a")];
    r.app.save_changes();
    let e = r.app.editing.as_ref().unwrap();
    assert!(e.error.as_deref().is_some_and(|e| e.contains("chain loop")));
    assert!(r.app.store.load("a").unwrap().chain.is_empty());

    r.app.editing.as_mut().unwrap().draft.chain = vec![part("gone")];
    r.app.save_changes();
    let e = r.app.editing.as_ref().unwrap();
    assert!(e.error.is_none() && e.preview_error.is_some());
    assert_eq!(r.app.store.load("a").unwrap().chain[0].preset, "gone");
}

#[test]
fn undoing_back_to_whats_saved_clears_the_error() {
    let mut r = rig_with_invalid_settings();
    assert!(r.app.editing.as_ref().unwrap().error.is_some());
    let e = r.app.editing.as_mut().unwrap();
    e.draft = e.saved.clone();
    r.app.save_changes();
    let e = r.app.editing.as_ref().unwrap();
    assert!(e.error.is_none() && e.preview_error.is_none());
}

#[test]
fn valid_settings_are_saved_rather_than_asked_about() {
    let mut r = rig();
    r.app.amend.as_mut().unwrap().revert();
    r.app.editing.as_mut().unwrap().draft.speed = 2.0;
    r.app.ask_first(Next::Open("b".into()));
    assert!(r.app.pending.is_none() && r.app.is_editing("b"));
    assert_eq!(r.app.store.load("a").unwrap().speed, 2.0);
}

#[test]
fn recording_over_the_open_preset_asks_only_about_its_drawing() {
    let mut r = rig_with_invalid_settings();
    r.app.ask_first(Next::Record("a".into()));
    assert!(r.app.pending.is_none(), "its settings stay open");
}

#[test]
fn dont_save_before_recording_puts_the_drawing_back() {
    let mut r = rig();
    r.app.ask_first(Next::Record("a".into()));
    r.app.answer(Answer::DontSave, &r.ctx);
    let view = r.app.amend.as_ref().unwrap();
    assert!(!view.is_dirty() && *view.current() == r.saved);
}

#[test]
fn adding_a_template_shows_the_steps_in_the_editor() {
    let mut r = rig();
    r.app.amend.as_mut().unwrap().revert();
    r.app
        .ask_first(Next::AddTemplate(Box::new(line_template()), None));
    assert!(r.app.amend.is_none(), "reloaded when next shown");
}

#[test]
fn shortcuts_wait_while_a_question_is_asked() {
    let mut r = rig();
    r.app.ask_first(Next::New);
    press(&mut r, egui::Key::Comma, egui::Modifiers::COMMAND);
    press(&mut r, egui::Key::N, egui::Modifiers::COMMAND);
    assert!(!r.app.settings_open);
    assert!(matches!(r.app.pending, Some(Next::New)));
}

#[test]
fn the_overlay_hotkey_steps_through_off_view_and_edit() {
    let mut r = rig();
    let mut modes = Vec::new();
    for _ in 0..3 {
        r.app.overlay_hotkey(false);
        modes.push(r.app.overlay);
    }
    assert_eq!(
        modes,
        [OverlayMode::View, OverlayMode::Edit, OverlayMode::Off]
    );

    r.app.overlay = OverlayMode::View;
    r.app.overlay_hotkey(true);
    assert_eq!(r.app.overlay, OverlayMode::Off, "not Edit during a run");

    r.app.ask_first(Next::New);
    r.app.overlay_hotkey(false);
    assert_eq!(r.app.overlay, OverlayMode::Off, "not over a question");
}

#[derive(Default)]
struct Seen {
    click_through: Vec<bool>,
    frames: usize,
    events: Vec<follow_backend::OverlayEvent>,
    closed: bool,
}

struct FakeOverlay(std::rc::Rc<std::cell::RefCell<Seen>>);

impl follow_backend::NativeOverlay for FakeOverlay {
    fn show_frame(&mut self, _: &[u8]) {
        self.0.borrow_mut().frames += 1;
    }
    fn set_click_through(&mut self, through: bool) {
        self.0.borrow_mut().click_through.push(through);
    }
    fn set_let_through(&mut self, _: &[(i32, i32, i32, i32)]) {}
    fn events(&mut self) -> Vec<follow_backend::OverlayEvent> {
        std::mem::take(&mut self.0.borrow_mut().events)
    }
    fn size(&self) -> (i32, i32) {
        (4, 4)
    }
}

impl Drop for FakeOverlay {
    fn drop(&mut self) {
        self.0.borrow_mut().closed = true;
    }
}

impl Rig {
    fn fake_overlay(&mut self, mode: OverlayMode) -> std::rc::Rc<std::cell::RefCell<Seen>> {
        let seen = std::rc::Rc::default();
        self.app.native = Some(Box::new(FakeOverlay(std::rc::Rc::clone(&seen))));
        self.app.overlay = mode;
        seen
    }

    fn overlay_frame(&mut self, busy: bool) {
        let ctx = self.ctx.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            self.app.overlay_viewport(ctx, busy);
        });
    }
}

#[test]
fn a_run_makes_the_overlay_click_through() {
    let mut r = rig();
    let seen = r.fake_overlay(OverlayMode::Edit);
    r.overlay_frame(true);
    assert_eq!(r.app.overlay, OverlayMode::View);
    assert_eq!(seen.borrow().click_through, [true]);
}

#[test]
fn a_question_closes_the_overlay_and_leaves_edit() {
    let mut r = rig();
    let seen = r.fake_overlay(OverlayMode::Edit);
    r.app.ask_first(Next::New);
    r.overlay_frame(false);
    assert!(seen.borrow().closed, "it would cover the question");
    assert_eq!(r.app.overlay, OverlayMode::View, "to come back in");
}

#[test]
fn starting_edit_opens_a_new_overlay_window() {
    let mut r = rig();
    let seen = r.fake_overlay(OverlayMode::View);
    r.overlay_frame(false);
    assert!(!seen.borrow().closed);
    r.app.overlay = OverlayMode::Edit;
    r.overlay_frame(false);
    assert!(seen.borrow().closed);
}

#[test]
fn esc_on_the_overlay_closes_it() {
    let mut r = rig();
    let seen = r.fake_overlay(OverlayMode::Edit);
    seen.borrow_mut().events = vec![follow_backend::OverlayEvent::Escape];
    r.overlay_frame(false);
    assert_eq!(r.app.overlay, OverlayMode::Off);
}

#[test]
fn the_overlay_redraws_at_most_30_times_a_second() {
    let mut r = rig();
    let seen = r.fake_overlay(OverlayMode::View);
    r.overlay_frame(false);
    r.app.config.overlay_opacity = 0.3;
    r.overlay_frame(false);
    assert_eq!(seen.borrow().frames, 1, "the change waits");
    r.app.native_drawn_at = Some(Instant::now() - Duration::from_millis(40));
    r.overlay_frame(false);
    assert_eq!(seen.borrow().frames, 2, "then is drawn");
}

#[test]
fn the_overlay_tools_hide_in_view_and_minimising_them_leaves_edit() {
    use crate::popout::real_windows;
    let mut r = rig();
    real_windows::install(&r.ctx);
    let _seen = r.fake_overlay(OverlayMode::View);
    let tools_visible = || {
        real_windows::opened()
            .into_iter()
            .find(|b| b.title.as_deref() == Some(follow_backend::OVERLAY_TOOLS_TITLE))
            .and_then(|b| b.visible)
    };
    r.overlay_frame(false);
    assert_eq!(tools_visible(), Some(false));

    r.app.overlay = OverlayMode::Edit;
    r.app.native_through = Some(false);
    r.overlay_frame(false);
    assert_eq!(tools_visible(), Some(true));

    let mut minimised = egui::RawInput::default();
    minimised.viewports.insert(
        overlay::tools_viewport(),
        egui::ViewportInfo {
            minimized: Some(true),
            ..Default::default()
        },
    );
    real_windows::send(overlay::tools_viewport(), minimised);
    r.overlay_frame(false);
    assert_eq!(
        r.app.overlay,
        OverlayMode::Off,
        "Edit has the mouse otherwise"
    );
}

/// A frame of the whole window, as `update` draws it, and its text.
fn whole_frame(r: &mut Rig) -> String {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(1400.0, 900.0),
        )),
        ..Default::default()
    };
    let app = &mut r.app;
    let output = r.ctx.run(input, |ctx| {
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
        app.save_changes();
    });
    let mut text = String::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(t) = &shape.shape {
            text.push_str(t.galley.text());
            text.push('|');
        }
    }
    text
}

/// Long enough for files to be looked at again.
fn wait_for_recheck() {
    std::thread::sleep(DISK_EVERY + Duration::from_millis(50));
}

fn hub_for(combo: &str, preset: &str) -> follow_core::hub::Hub {
    let mut hub = follow_core::hub::Hub::default();
    hub.mappings
        .push(follow_core::hub::Mapping::new(combo, preset));
    hub
}

#[test]
fn frames_of_the_playback_and_editor_tabs_read_no_files() {
    let mut r = rig();
    r.app.store.save_hub(&hub_for("F13", "a")).unwrap();
    for tab in [Tab::Playback, Tab::Editor] {
        r.app.tab = tab;
        whole_frame(&mut r);
        let before = disk_touches();
        // Anything read from here on would fail.
        let away = r.root.with_extension("away");
        std::fs::rename(&r.root, &away).unwrap();
        let mut text = String::new();
        for _ in 0..5 {
            text = whole_frame(&mut r);
        }
        std::fs::rename(&away, &r.root).unwrap();
        assert_eq!(disk_touches(), before, "no file was looked at");
        if tab == Tab::Playback {
            assert!(text.contains("Played by F13"), "{text}");
        }
        assert!(r.app.editing.as_ref().unwrap().preview_error.is_none());
        assert!(r.has_edits());
    }
}

#[test]
fn the_playback_tab_shows_hub_changes_from_the_window_and_from_elsewhere() {
    let mut r = rig();
    r.app.tab = Tab::Playback;
    assert!(whole_frame(&mut r).contains("No combinations play this."));

    // From the Hub window: shown at once.
    r.app.hub_view.add_for(&r.app.store, &r.app.worker, "a");
    r.app.worker.shared.lock().unwrap().heard_combo = Some("F13".parse().unwrap());
    whole_frame(&mut r);
    assert!(r.app.store.hub().unwrap().0.mappings.len() == 1, "saved");
    assert!(whole_frame(&mut r).contains("Played by F13"));
    r.app.hub_view.toggle(&r.app.store, &r.app.worker);

    // From `follow-me hub` or an editor: shown within about a second.
    r.app.store.save_hub(&hub_for("Ctrl+F14", "a")).unwrap();
    wait_for_recheck();
    assert!(whole_frame(&mut r).contains("Played by Ctrl+F14"));
    std::fs::remove_file(r.app.store.hub_path()).unwrap();
    wait_for_recheck();
    assert!(whole_frame(&mut r).contains("No combinations play this."));
}

#[test]
fn a_recording_changed_by_another_program_is_shown() {
    let mut r = rig();
    assert!(r.app.select("b"));
    r.app.tab = Tab::Editor;
    whole_frame(&mut r);
    assert!(r.app.amend.as_ref().unwrap().matches(&wobbly(3)));
    let changed = wobbly(7);
    r.app
        .store
        .save_recording("b", &Preset::default(), &changed)
        .unwrap();
    wait_for_recheck();
    whole_frame(&mut r);
    assert!(r.app.amend.as_ref().unwrap().matches(&changed));
    // And in the preview once it's looked at again.
    assert!(r.app.select("b"));
    assert_eq!(
        r.app.editing.as_ref().unwrap().analysis,
        Some(crate::preview::analyse(&changed))
    );
}

#[test]
fn selecting_another_preset_never_shows_the_last_ones_recording() {
    let mut r = rig();
    r.app.save_unsaved().unwrap();
    r.app.tab = Tab::Editor;
    for (name, y) in [("b", 3), ("a", 1), ("b", 3)] {
        assert!(r.app.select(name));
        whole_frame(&mut r);
        let view = r.app.amend.as_ref().unwrap();
        assert_eq!(view.preset, name);
        if name == "b" {
            assert!(view.matches(&wobbly(y)));
        } else {
            assert!(view.matches(&r.edited));
        }
    }
}

#[test]
fn selecting_a_preset_then_showing_it_reads_its_recording_once() {
    let mut r = rig();
    r.app.tab = Tab::Editor;
    let before = r.app.recordings.parsed;
    assert!(r.app.select("b"));
    whole_frame(&mut r);
    assert_eq!(r.app.recordings.parsed, before + 1);
    assert!(r.app.amend.as_ref().unwrap().matches(&wobbly(3)));
}
