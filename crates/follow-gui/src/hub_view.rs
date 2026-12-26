//! The Hub window: combinations that play presets from any window.

use crate::theme::{AMBER, RED};
use crate::worker::{Command, Shared, Worker};
use eframe::egui::{self, RichText};
use follow_app::controller::HubState;
use follow_core::hotkey::Hotkeys;
use follow_core::hub::{check, Combo, Countdown, DuringRun, Hub, Mapping, Verdict};
use follow_core::preset::PresetStore;
use std::collections::HashMap;

/// The presets there are, and the one selected.
pub struct Presets<'a> {
    pub names: &'a [String],
    pub selected: Option<&'a str>,
}

#[derive(Default)]
pub struct HubView {
    pub open: bool,
    hub: Hub,
    loaded: bool,
    /// The row waiting for a combination to be pressed.
    listening: Option<usize>,
    error: Option<String>,
    /// Whether the login task starts the hub, asked once per opening.
    autostart: Option<bool>,
    /// Whether another program has a combination, asked once per combination.
    taken: HashMap<Combo, bool>,
}

impl HubView {
    pub fn is_listening(&self) -> bool {
        self.listening.is_some()
    }

    /// Opens it with a new row for a preset, to be given a combination.
    pub fn add_for(&mut self, store: &PresetStore, worker: &Worker, preset: &str) {
        self.open_window(store);
        self.hub.mappings.push(Mapping::new("", preset));
        let row = self.hub.mappings.len() - 1;
        self.listening = Some(row);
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

    /// The combinations that play a preset, as people know them.
    pub fn combos_for(store: &PresetStore, preset: &str) -> Vec<String> {
        let Ok((hub, _)) = store.hub() else {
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
        let Presets {
            names: presets,
            selected,
        } = presets;
        if !self.open {
            return;
        }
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
        let supported = shared.hub_state != HubState::Unsupported;
        egui::Window::new("Hub")
            .open(&mut open)
            .collapsible(false)
            .default_width(640.0)
            .vscroll(true)
            .show(ctx, |ui| {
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
                        .unwrap_or_default()
                        .to_string();
                    self.hub.mappings.push(Mapping::new("", &preset));
                    self.listening = Some(self.hub.mappings.len() - 1);
                    worker.send(Command::ListenForCombo);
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
                    let mut autostart = *self
                        .autostart
                        .get_or_insert_with(follow_backend::hub_autostart_installed);
                    if ui
                        .checkbox(&mut autostart, "Start the hub when I log in")
                        .on_hover_text("Replaces any `follow-me daemon --install` task")
                        .changed()
                    {
                        let result = if autostart {
                            std::env::current_exe()
                                .map_err(anyhow::Error::from)
                                .and_then(|exe| follow_backend::install_hub_autostart(&exe))
                        } else {
                            follow_backend::uninstall_autostart()
                        };
                        match result {
                            Ok(_) => self.autostart = Some(autostart),
                            Err(e) => self.error = Some(format!("{e:#}")),
                        }
                    }
                    ui.add_space(4.0);
                    ui.weak(
                        "Combinations work in every window, but not in ones run as \
                         administrator. The key that finishes a combination is kept from \
                         the window unless \"Also type it\" is ticked. Keys held with Ctrl, \
                         Alt or Shift also count as your input during a run; F13 to F24 and \
                         the side buttons don't.",
                    );
                }
            });
        if changed {
            self.save(store, worker);
        }
        if !open {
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
        // What's wrong with it, if anything.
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
                ui.colored_label(AMBER, capitalised(&w));
            }
            Verdict::Refused(r) => {
                ui.colored_label(RED, format!("Can't be used: {r}."));
            }
        }
        ui.add_space(2.0);
        (changed, delete)
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect::<String>() + ".",
        None => String::new(),
    }
}
