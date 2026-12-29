//! The Settings window, and the hotkeys it sets.

use super::{section, App, HotkeySlot};
use crate::monitor;
use crate::theme::{self, AMBER, RED};
use crate::worker::{Command, Shared};
use eframe::egui;
use follow_core::hotkey::Hotkeys;
use follow_core::keys::Key;
use follow_core::preset::Theme;
use std::time::Duration;

impl App {
    fn hotkey_row(
        &mut self,
        ui: &mut egui::Ui,
        slot: HotkeySlot,
        label: &str,
        tip: &str,
        key: Key,
    ) {
        ui.label(label).on_hover_text(tip);
        if self.listening == Some(slot) {
            ui.horizontal(|ui| {
                ui.colored_label(AMBER, "Press a key…");
                if ui.small_button("Cancel").clicked() {
                    self.listening = None;
                    self.worker.send(Command::StopListening);
                }
            });
        } else if ui
            .add_sized([110.0, 24.0], egui::Button::new(key.to_string()))
            .on_hover_text("Click, then press the new key")
            .clicked()
        {
            self.listening = Some(slot);
            self.settings_error = None;
            self.worker.send(Command::ListenForKey);
        }
        ui.end_row();
    }

    pub(super) fn take_heard_key(&mut self) {
        let heard = self.worker.shared.lock().unwrap().heard_key.take();
        let Some(key) = heard else {
            return;
        };
        let Some(slot) = self.listening.take() else {
            return;
        };
        let mut h = self.hotkeys;
        match slot {
            HotkeySlot::Record => h.record = key,
            HotkeySlot::PlayPause => h.play_pause = key,
            HotkeySlot::Overlay => h.overlay = key,
            HotkeySlot::Panic => h.panic = key,
        }
        self.set_hotkeys(h);
    }

    pub(super) fn set_hotkeys(&mut self, hotkeys: Hotkeys) {
        let new: Vec<Key> = [
            hotkeys.record,
            hotkeys.play_pause,
            hotkeys.overlay,
            hotkeys.panic,
        ]
        .into_iter()
        .filter(|k| !self.hotkeys.contains(*k))
        .collect();
        if let Some(key) = new.iter().find(|k| follow_core::hotkey::is_typing_key(**k)) {
            self.settings_error = Some(format!(
                "{key} is for typing, so it can't be a hotkey: it would act in every window. Try an F key."
            ));
            return;
        }
        if let Ok((hub, _)) = self.store.hub() {
            if let Some((key, m)) = new.iter().find_map(|k| Some((k, hub.uses_key(*k)?))) {
                self.settings_error = Some(format!("{key} is used by the hub, for {}.", m.preset));
                return;
            }
        }
        match self.config.set_hotkeys(hotkeys) {
            Ok(()) => {
                self.hotkeys = hotkeys;
                self.worker.send(Command::SetHotkeys(hotkeys));
                self.settings_error = None;
                self.save_config();
            }
            Err(_) => {
                self.settings_error = Some("That key is already used by another hotkey.".into());
            }
        }
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context, shared: &Shared) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let hotkeys = self.hotkeys;
        egui::Window::new("Settings")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(470.0)
            .vscroll(true)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                section(ui, "Hotkeys");
                ui.weak("These work from any window.");
                ui.add_space(4.0);
                egui::Grid::new("hotkeys").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    self.hotkey_row(ui, HotkeySlot::Record, "Record", "Start or stop recording", hotkeys.record);
                    self.hotkey_row(ui, HotkeySlot::PlayPause, "Play and pause", "Start the selected preset, or pause and resume it", hotkeys.play_pause);
                    self.hotkey_row(ui, HotkeySlot::Overlay, "On-screen overlay", "Step through off, view and edit", hotkeys.overlay);
                    self.hotkey_row(ui, HotkeySlot::Panic, "Panic stop", "Stops everything, straight away", hotkeys.panic);
                });
                ui.horizontal(|ui| {
                    if ui.button("Reset hotkeys").clicked() {
                        self.set_hotkeys(Hotkeys::default());
                    }
                    if let Some(error) = &self.settings_error {
                        ui.colored_label(RED, error);
                    }
                });
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Timers");
                ui.weak("Time to get to the right window before things start.");
                ui.add_space(4.0);
                let mut changed = false;
                egui::Grid::new("timers").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    ui.label("Before recording");
                    changed |= ui
                        .add(egui::DragValue::new(&mut self.config.timers.record_countdown_secs).range(0..=600).suffix(" s"))
                        .on_hover_text("Pressing the record hotkey again during the countdown starts straight away")
                        .changed();
                    ui.end_row();
                    ui.label("Before playing");
                    changed |= ui
                        .add(egui::DragValue::new(&mut self.config.timers.play_countdown_secs).range(0..=600).suffix(" s"))
                        .on_hover_text("For new presets. Each preset can then have its own, in its Playback tab.")
                        .changed();
                    if ui
                        .button("Apply to all presets")
                        .on_hover_text("Gives every existing preset this countdown")
                        .clicked()
                    {
                        self.apply_play_countdown();
                    }
                    ui.end_row();
                });
                if changed {
                    self.worker.send(Command::SetRecordCountdown(Duration::from_secs(
                        self.config.timers.record_countdown_secs,
                    )));
                    self.save_config();
                }
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Appearance");
                let before = (self.config.theme, self.config.overlay_opacity, self.config.pen_speed, self.config.show_arrows);
                ui.horizontal(|ui| {
                    ui.label("Theme");
                    ui.selectable_value(&mut self.config.theme, Theme::System, "System");
                    ui.selectable_value(&mut self.config.theme, Theme::Light, "Light");
                    ui.selectable_value(&mut self.config.theme, Theme::Dark, "Dark");
                });
                ui.horizontal(|ui| {
                    ui.label("Overlay opacity");
                    ui.add(egui::Slider::new(&mut self.config.overlay_opacity, 0.1..=1.0).show_value(false));
                });
                ui.horizontal(|ui| {
                    ui.label("Pen speed");
                    ui.add(egui::DragValue::new(&mut self.config.pen_speed).range(10.0..=100_000.0).speed(10.0).suffix(" px/s"))
                        .on_hover_text("How fast lines drawn in the editor play. Above about 600, Windows may accelerate them.");
                });
                ui.checkbox(&mut self.config.show_arrows, "Arrows on paths")
                    .on_hover_text("Shows which way the mouse moves, in the editor, overlay and previews");
                if before != (self.config.theme, self.config.overlay_opacity, self.config.pen_speed, self.config.show_arrows) {
                    theme::apply(ctx, self.config.theme);
                    if let Some(view) = &mut self.amend {
                        view.pen_speed = self.config.pen_speed;
                        view.show_arrows = self.config.show_arrows;
                    }
                    self.save_config();
                }
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Monitor");
                ui.weak("Drawn in the Editor and on the overlay, to show where a script fits.");
                if monitor::settings_ui(ui, &mut self.monitor_draft, &self.monitors)
                    && self.monitor_draft.validate().is_ok()
                {
                    self.view_settings.monitor = self.monitor_draft.clone();
                    self.save_view_settings();
                    let screens = self.screens();
                    if let Some(view) = &mut self.amend {
                        view.set_screens(screens);
                    }
                }
                ui.add_space(4.0);
                ui.separator();

                section(ui, "Schedules");
                if ui
                    .checkbox(&mut self.run_schedules, "Run presets' schedules while this window is open")
                    .on_hover_text("Don't also run `follow-me daemon`, or each would run them.")
                    .changed()
                {
                    self.worker.send(Command::SetSchedules(self.run_schedules));
                }
                for line in &shared.schedule_summary {
                    ui.weak(line);
                }
            });
        if !open {
            self.settings_open = false;
            if self.listening.take().is_some() {
                self.worker.send(Command::StopListening);
            }
        }
    }

    pub(super) fn apply_play_countdown(&mut self) {
        let secs = self.config.timers.play_countdown_secs;
        for name in self.preset_names() {
            let Ok(mut preset) = self.store.load(&name) else {
                continue;
            };
            preset.start_delay_secs = secs;
            if let Err(e) = self.store.save(&name, &preset) {
                self.settings_error = Some(format!("{name}: {e:#}"));
            }
        }
        let Some(e) = &mut self.editing else {
            return;
        };
        if let Ok(saved) = self.store.load(&e.name) {
            e.draft.start_delay_secs = saved.start_delay_secs;
            e.saved = saved;
        }
    }
}
