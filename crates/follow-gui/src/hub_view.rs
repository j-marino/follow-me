//! The Hub window: combinations that play presets from any window.

use crate::templates_view::label;
use crate::theme::{AMBER, RED};
use crate::worker::{Command, Shared, Worker};
use eframe::egui::{self, RichText};
use follow_app::controller::HubState;
use follow_core::hotkey::Hotkeys;
use follow_core::hub::{check, Combo, Countdown, DuringRun, Hub, Mapping, Verdict};
use follow_core::preset::PresetStore;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

pub struct Presets<'a> {
    pub names: &'a [String],
    pub selected: Option<&'a str>,
}

pub struct HubView {
    pub open: bool,
    hub: Hub,
    loaded: bool,
    /// The row waiting for a combination to be pressed.
    listening: Option<usize>,
    error: Option<String>,
    /// Whether the login task starts the hub, asked once per opening.
    autostart: Option<bool>,
    /// Off the UI thread: schtasks takes seconds without administrator rights,
    /// and the UAC prompt waits for the user.
    autostart_job: Option<Receiver<anyhow::Result<bool>>>,
    /// Whether another program has a combination, asked once per combination.
    taken: HashMap<Combo, bool>,
    installed: fn() -> bool,
    saved: SavedHub,
}

/// `hub.toml` as saved, for the Playback tab, which draws every frame.
#[derive(Default)]
struct SavedHub {
    /// None where the file can't be read.
    hub: Option<Hub>,
    /// What the file was when read; None until it's been read.
    stamp: Option<Option<crate::app::Stamp>>,
    checked: Option<Instant>,
}

impl Default for HubView {
    fn default() -> Self {
        HubView {
            open: false,
            hub: Hub::default(),
            loaded: false,
            listening: None,
            error: None,
            autostart: None,
            autostart_job: None,
            taken: HashMap::new(),
            installed: follow_backend::hub_autostart_installed,
            saved: SavedHub::default(),
        }
    }
}

impl HubView {
    pub fn is_listening(&self) -> bool {
        self.listening.is_some()
    }

    pub fn add_for(&mut self, store: &PresetStore, worker: &Worker, preset: &str) {
        self.open_window(store);
        self.add_row(preset, worker);
    }

    fn add_row(&mut self, preset: &str, worker: &Worker) {
        self.hub.mappings.push(Mapping::new("", preset));
        self.listening = Some(self.hub.mappings.len() - 1);
        worker.send(Command::ListenForCombo);
    }

    fn open_window(&mut self, store: &PresetStore) {
        if !self.open || !self.loaded {
            self.load(store);
        }
        self.open = true;
    }

    fn load(&mut self, store: &PresetStore) {
        match store.hub() {
            Ok((hub, problems)) => {
                self.hub = hub;
                self.error = problems.first().cloned();
            }
            Err(e) => {
                self.hub = Hub::default();
                self.error = Some(format!("{e:#}"));
            }
        }
        self.loaded = true;
        self.autostart = None;
    }

    fn start_autostart_job(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> anyhow::Result<bool> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            // The main window's frame draws the Hub's too.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
        self.autostart_job = Some(rx);
    }

    fn poll_autostart(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.autostart_job {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Ok(Ok(on)) => self.autostart = Some(on),
                Ok(Err(e)) => self.error = Some(format!("{e:#}")),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
            self.autostart_job = None;
        }
        if self.autostart.is_none() {
            let installed = self.installed;
            self.start_autostart_job(ctx, move || Ok(installed()));
        }
    }

    pub fn toggle(&mut self, store: &PresetStore, worker: &Worker) {
        if self.open {
            self.close(worker);
        } else {
            self.open_window(store);
        }
    }

    fn close(&mut self, worker: &Worker) {
        self.open = false;
        self.loaded = false;
        if self.listening.take().is_some() {
            worker.send(Command::StopListeningForCombo);
        }
    }

    /// The saved hub, read again when it's saved here or, looked at about once
    /// a second, when another program such as `follow-me hub` changes it.
    fn saved_hub(&mut self, store: &PresetStore) -> Option<&Hub> {
        let saved = &mut self.saved;
        if saved
            .checked
            .is_none_or(|at| at.elapsed() >= crate::app::DISK_EVERY)
        {
            saved.checked = Some(Instant::now());
            let stamp = crate::app::file_stamp(&store.hub_path());
            if saved.stamp != Some(stamp) {
                saved.stamp = Some(stamp);
                saved.hub = store.hub().ok().map(|(hub, _)| hub);
            }
        }
        saved.hub.as_ref()
    }

    /// Reads `hub.toml` again on the next look.
    pub fn forget_saved(&mut self) {
        self.saved = SavedHub::default();
    }

    pub fn combos_for(&mut self, store: &PresetStore, preset: &str) -> Vec<String> {
        let Some(hub) = self.saved_hub(store) else {
            return Vec::new();
        };
        hub.mappings
            .iter()
            .filter(|m| m.preset == preset && m.enabled)
            .filter_map(|m| m.combo().ok())
            .map(|c| c.friendly())
            .collect()
    }

    fn save(&mut self, store: &PresetStore, worker: &Worker) {
        match store.save_hub(&self.hub) {
            Ok(()) => {
                self.error = None;
                self.forget_saved();
                worker.send(Command::ReloadHub);
            }
            Err(e) => self.error = Some(format!("Not saved: {e:#}")),
        }
    }

    /// Whether the Hub should stay running after the window closes.
    pub fn keep_running(store: &PresetStore) -> bool {
        store.hub().is_ok_and(|(h, _)| h.on && h.background)
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        store: &PresetStore,
        presets: Presets<'_>,
        hotkeys: &Hotkeys,
        shared: &Shared,
        worker: &Worker,
    ) {
        if !self.open {
            return;
        }
        let Presets {
            names: presets,
            selected,
        } = presets;
        if !self.loaded {
            self.load(store);
        }
        let mut changed = false;
        if let Some(combo) = shared.heard_combo {
            worker.take_heard_combo();
            if let Some(row) = self.listening.take() {
                if let Some(m) = self.hub.mappings.get_mut(row) {
                    m.combo = combo.to_string();
                    changed = true;
                }
            }
        }
        let mut open = true;
        let mut closing = false;
        let supported = shared.hub_state != HubState::Unsupported;
        if supported {
            self.poll_autostart(ctx);
        }
        crate::popout::popout(
            ctx,
            egui::ViewportId::from_hash_of("hub"),
            "Hub",
            [660.0, 520.0],
            &mut open,
            |ui, own_window| {
                if own_window
                    && self.listening.is_none()
                    && ui.input_mut(|i| {
                        i.consume_shortcut(&egui::KeyboardShortcut::new(
                            egui::Modifiers::COMMAND,
                            egui::Key::H,
                        ))
                    })
                {
                    closing = true;
                }
                ui.horizontal(|ui| {
                    if supported {
                        changed |= ui
                            .checkbox(&mut self.hub.on, RichText::new("Hub on").strong())
                            .on_hover_text(
                                "Plays presets when their combinations are pressed, in any window",
                            )
                            .changed();
                        match shared.hub_state {
                            HubState::On => {
                                ui.weak("Listening for combinations in every window.");
                            }
                            HubState::Elsewhere => {
                                ui.colored_label(AMBER, "Running in the background.");
                                if ui
                                    .button("Stop background")
                                    .on_hover_text("This window takes the hub over")
                                    .clicked()
                                {
                                    worker.send(Command::StopBackground);
                                }
                            }
                            _ => {}
                        }
                    } else {
                        ui.label(
                            "On this system follow-me doesn't catch combinations itself. \
                             In your desktop's keyboard shortcut settings, bind each \
                             combination to the command `follow-me play <preset>`.",
                        );
                    }
                });
                ui.add_space(6.0);
                let others: Vec<(usize, Option<Combo>)> = self
                    .hub
                    .mappings
                    .iter()
                    .enumerate()
                    .map(|(i, m)| (i, m.combo().ok()))
                    .collect();
                let mut remove = None;
                for i in 0..self.hub.mappings.len() {
                    ui.push_id(i, |ui| {
                        let (row_changed, delete) =
                            self.row(ui, i, presets, hotkeys, &others, worker);
                        changed |= row_changed;
                        if delete {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    self.hub.mappings.remove(i);
                    match self.listening {
                        Some(l) if l == i => {
                            self.listening = None;
                            worker.send(Command::StopListeningForCombo);
                        }
                        Some(l) if l > i => self.listening = Some(l - 1),
                        _ => {}
                    }
                    changed = true;
                }
                if self.hub.mappings.is_empty() {
                    ui.weak("No combinations yet.");
                }
                ui.add_space(4.0);
                if ui
                    .add_enabled(!presets.is_empty(), egui::Button::new("Add combination"))
                    .clicked()
                {
                    let preset = selected
                        .filter(|s| presets.iter().any(|p| p == s))
                        .or(presets.first().map(String::as_str))
                        .unwrap_or_default();
                    self.add_row(preset, worker);
                    changed = true;
                }
                for s in &shared.hub_skipped {
                    ui.colored_label(AMBER, format!("Not used: {s}"));
                }
                if let Some(error) = &self.error {
                    ui.colored_label(RED, error);
                }
                if supported {
                    ui.add_space(6.0);
                    ui.separator();
                    changed |= ui
                        .checkbox(
                            &mut self.hub.background,
                            "Keep the hub running when this window closes",
                        )
                        .changed();
                    let busy = self.autostart_job.is_some();
                    let mut autostart = self.autostart.unwrap_or(false);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !busy,
                                egui::Checkbox::new(&mut autostart, "Start the hub when I log in"),
                            )
                            .on_hover_text(
                                "Replaces any `follow-me daemon --install` task. \
                                 Windows may ask for administrator permission.",
                            )
                            .changed()
                        {
                            self.error = None;
                            self.start_autostart_job(ctx, move || {
                                let result = if autostart {
                                    std::env::current_exe()
                                        .map_err(anyhow::Error::from)
                                        .and_then(|exe| follow_backend::install_hub_autostart(&exe))
                                } else {
                                    follow_backend::uninstall_autostart()
                                };
                                result.map(|_| autostart)
                            });
                        }
                        if busy {
                            ui.spinner();
                            ui.weak(if self.autostart.is_none() {
                                "checking…"
                            } else {
                                "waiting for Windows…"
                            });
                        }
                    });
                    ui.add_space(4.0);
                    ui.weak(
                        "Combinations work in every window, but not in ones run as \
                         administrator. The key that finishes a combination is kept from \
                         the window unless \"Also type it\" is ticked. Keys held with Ctrl, \
                         Alt or Shift also count as your input during a run; F13 to F24 and \
                         the side buttons don't.",
                    );
                }
            },
        );
        if changed {
            self.save(store, worker);
        }
        if !open || closing {
            self.close(worker);
        }
    }

    /// One mapping: whether it changed, and whether it's to be deleted.
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        presets: &[String],
        hotkeys: &Hotkeys,
        others: &[(usize, Option<Combo>)],
        worker: &Worker,
    ) -> (bool, bool) {
        let mut changed = false;
        let mut delete = false;
        let listening = self.listening == Some(i);
        let m = &mut self.hub.mappings[i];
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(&mut m.enabled, "")
                .on_hover_text("Enabled")
                .changed();
            if listening {
                ui.colored_label(AMBER, "Press a combination…");
                if ui.small_button("Cancel").clicked() {
                    self.listening = None;
                    worker.send(Command::StopListeningForCombo);
                }
            } else {
                let shown = match m.combo() {
                    Ok(c) => c.friendly(),
                    Err(_) if m.combo.is_empty() => "Choose…".to_string(),
                    Err(_) => m.combo.clone(),
                };
                if ui
                    .add_sized([150.0, 22.0], egui::Button::new(shown))
                    .on_hover_text("Click, then press the combination")
                    .clicked()
                {
                    self.listening = Some(i);
                    worker.send(Command::ListenForCombo);
                }
            }
            ui.label("plays");
            egui::ComboBox::from_id_salt("preset")
                .selected_text(&m.preset)
                .width(150.0)
                .show_ui(ui, |ui| {
                    for p in presets {
                        changed |= ui.selectable_value(&mut m.preset, p.clone(), p).changed();
                    }
                });
            egui::ComboBox::from_id_salt("countdown")
                .selected_text(match m.countdown {
                    Countdown::None => "At once",
                    Countdown::Preset => "After its countdown",
                })
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut m.countdown, Countdown::None, "At once")
                        .on_hover_text("Once the combination is let go")
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut m.countdown,
                            Countdown::Preset,
                            "After its countdown",
                        )
                        .changed();
                })
                .response
                .on_hover_text("When it starts");
            egui::ComboBox::from_id_salt("during")
                .selected_text(match m.during_run {
                    DuringRun::Ignore => "Not over another",
                    DuringRun::Replace => "Replaces another",
                })
                .show_ui(ui, |ui| {
                    changed |= ui
                        .selectable_value(&mut m.during_run, DuringRun::Ignore, "Not over another")
                        .on_hover_text("Does nothing while another preset plays")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut m.during_run, DuringRun::Replace, "Replaces another")
                        .on_hover_text("Stops the other preset, then starts")
                        .changed();
                })
                .response
                .on_hover_text(
                    "While another preset plays. Pressing it while its own preset plays stops it.",
                );
            changed |= ui
                .checkbox(&mut m.pass_through, "Also type it")
                .on_hover_text("The window also gets the key or button")
                .changed();
            if ui.small_button("×").on_hover_text("Remove").clicked() {
                delete = true;
            }
        });
        let m = &self.hub.mappings[i];
        let verdict = match m.combo() {
            _ if listening => Verdict::Ok,
            Err(_) if m.combo.is_empty() => Verdict::Refused("choose a combination".into()),
            Err(e) => Verdict::Refused(e),
            Ok(combo) => {
                let earlier: Vec<(Combo, String)> = others
                    .iter()
                    .filter(|(j, _)| *j < i && self.hub.mappings[*j].enabled)
                    .filter_map(|(j, c)| Some(((*c)?, self.hub.mappings[*j].preset.clone())))
                    .collect();
                match check(&combo, hotkeys, &earlier) {
                    Verdict::Ok
                        if *self
                            .taken
                            .entry(combo)
                            .or_insert_with(|| follow_backend::taken_elsewhere(&combo)) =>
                    {
                        Verdict::Warn(
                            "another program uses this: it stops working there while the hub is on"
                                .into(),
                        )
                    }
                    v => v,
                }
            }
        };
        if !listening && !presets.contains(&m.preset) {
            ui.colored_label(RED, format!("There's no preset named {}.", m.preset));
        }
        match verdict {
            Verdict::Ok => {}
            Verdict::Warn(w) => {
                ui.colored_label(AMBER, format!("{}.", label(&w)));
            }
            Verdict::Refused(r) => {
                ui.colored_label(RED, format!("Can't be used: {r}."));
            }
        }
        ui.add_space(2.0);
        (changed, delete)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::popout::real_windows;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    static ANSWER: AtomicBool = AtomicBool::new(false);

    /// A login-task check that takes as long as the test wants, as schtasks
    /// does without administrator rights.
    fn slow_check() -> bool {
        let start = Instant::now();
        while !ANSWER.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    #[test]
    fn the_window_opens_at_once_while_the_login_task_is_checked() {
        let root = std::env::temp_dir().join(format!("fm-hub-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = PresetStore::new(root.clone());
        let worker = Worker::idle();
        let shared = worker.shared.lock().unwrap().clone();
        let ctx = egui::Context::default();
        let mut view = HubView {
            installed: slow_check,
            ..HubView::default()
        };
        view.toggle(&store, &worker);
        let frame = |view: &mut HubView| {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                let presets = Presets {
                    names: &[],
                    selected: None,
                };
                view.show(ctx, &store, presets, &Hotkeys::default(), &shared, &worker);
            });
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "checking…"))
        };
        let started = Instant::now();
        // A new window is measured on its first frame and drawn on the next.
        frame(&mut view);
        assert!(frame(&mut view), "it says it's checking");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "and doesn't wait"
        );
        assert_eq!(view.autostart, None);

        ANSWER.store(true, Ordering::SeqCst);
        let started = Instant::now();
        while view.autostart.is_none() && started.elapsed() < Duration::from_secs(5) {
            frame(&mut view);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(view.autostart, Some(true), "the answer arrives later");
        assert!(!frame(&mut view));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_login_task_change_that_fails_leaves_the_box_as_it_was() {
        let ctx = egui::Context::default();
        let mut view = HubView {
            autostart: Some(false),
            ..HubView::default()
        };
        view.start_autostart_job(&ctx, || anyhow::bail!("refused"));
        let started = Instant::now();
        while view.autostart_job.is_some() && started.elapsed() < Duration::from_secs(5) {
            view.poll_autostart(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(view.autostart, Some(false));
        assert!(view.error.as_deref().is_some_and(|e| e.contains("refused")));
    }

    #[test]
    fn the_hub_is_a_window_of_its_own_that_closes_like_one() {
        let root = std::env::temp_dir().join(format!("fm-hub-popout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = PresetStore::new(root.clone());
        let worker = Worker::idle();
        let shared = worker.shared.lock().unwrap().clone();
        let ctx = egui::Context::default();
        real_windows::install(&ctx);
        let mut view = HubView {
            installed: || false,
            ..HubView::default()
        };
        let frame = |view: &mut HubView, to_hub: Option<egui::RawInput>| {
            if let Some(raw) = to_hub {
                real_windows::send(egui::ViewportId::from_hash_of("hub"), raw);
            }
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                let presets = Presets {
                    names: &[],
                    selected: None,
                };
                view.show(ctx, &store, presets, &Hotkeys::default(), &shared, &worker);
            });
            let in_main = output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Hub on"));
            let opened: Vec<String> = real_windows::opened()
                .into_iter()
                .filter_map(|b| b.title)
                .collect();
            (opened, in_main)
        };

        view.toggle(&store, &worker);
        let (opened, in_main) = frame(&mut view, None);
        assert_eq!(opened, ["Hub"]);
        assert!(!in_main, "nothing of it is drawn in the main window");

        let ctrl_h = egui::RawInput {
            modifiers: egui::Modifiers::COMMAND,
            events: vec![egui::Event::Key {
                key: egui::Key::H,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        frame(&mut view, Some(ctrl_h));
        assert!(!view.open, "Ctrl+H in its window closes it");

        view.toggle(&store, &worker);
        frame(&mut view, None);
        let mut close = egui::RawInput::default();
        close.viewports.insert(
            egui::ViewportId::from_hash_of("hub"),
            egui::ViewportInfo {
                events: vec![egui::ViewportEvent::Close],
                ..Default::default()
            },
        );
        frame(&mut view, Some(close));
        assert!(!view.open, "closing its window closes it");
        let (opened, _) = frame(&mut view, None);
        assert!(opened.is_empty(), "and it stays shut");
        let _ = std::fs::remove_dir_all(root);
    }
}
