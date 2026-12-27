use super::*;

impl AmendView {
    pub(super) fn show_on_bar(&self) -> Show {
        Show {
            duration: self.recording.duration_us(),
            playhead: self.playhead,
            selected: self.selected_press(),
            kept: match &self.bar_drag {
                Some(BarDrag::Trim { kept, .. }) => Some(kept.clone()),
                _ => None,
            },
            can_trim: self.can_edit() && !self.recording.events.is_empty(),
            selection: self.shown_selection().ranges().to_vec(),
            splits: self.splits.clone(),
        }
    }

    pub(super) fn bar_ui(&mut self, ui: &mut egui::Ui, height: f32) {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let response = ui.interact(rect, egui::Id::new("editor-bar"), Sense::click_and_drag());
        let g = self.bar.geometry(rect);
        self.bar_area = Some(g);
        if self.paused {
            self.bar_drag = None;
        } else {
            self.bar_wheel(ui, &g, &response);
            self.bar_pointer(ui, &g, &response);
        }
        let colours = bar::Colours {
            press: colour32(MARKER),
            selected: colour32(SELECTED),
            playhead: colour32(PLAYHEAD),
        };
        self.bar
            .paint(ui, &g, &self.lanes, &self.show_on_bar(), colours);
        // The menu's for where it was opened, as on a video editor's timeline.
        if response.secondary_clicked() {
            if let Some(pos) = response
                .interact_pointer_pos()
                .filter(|p| p.x >= g.area.left())
            {
                let duration = self.recording.duration_us() as i64;
                self.playhead = self.bar.time_at(&g, pos.x).clamp(0, duration) as u64;
                self.playing = false;
            }
        }
        egui::Popup::context_menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| self.bar_menu(ui));
    }

    /// Right-click on the bar: what can be done at the playhead and with what's
    /// selected.
    fn bar_menu(&mut self, ui: &mut egui::Ui) {
        let at = seconds(self.playhead);
        if ui.button(format!("Split at {at:.2} s (S)")).clicked() {
            self.split_at_playhead();
            ui.close();
        }
        if !self.splits.is_empty() && ui.button("Remove splits").clicked() {
            self.splits.clear();
            ui.close();
        }
        ui.separator();
        let editing = self.can_edit();
        ui.horizontal(|ui| {
            ui.add_enabled(
                editing,
                egui::DragValue::new(&mut self.wait_secs)
                    .range(0.001..=3600.0)
                    .speed(0.05)
                    .suffix(" s"),
            );
            if ui
                .add_enabled(
                    editing,
                    egui::Button::new(format!("Insert a wait at {at:.2} s")),
                )
                .on_hover_text("What follows moves later by that much")
                .clicked()
            {
                self.insert_wait();
                ui.close();
            }
        });
        ui.separator();
        if ui.button("Select all (Ctrl+A)").clicked() {
            self.select_all();
            ui.close();
        }
        if self.has_selection() {
            if ui
                .add_enabled(editing, egui::Button::new("Cut what's selected (Del)"))
                .clicked()
            {
                self.erase_selection();
                ui.close();
            }
            if ui.button("Select nothing (Esc)").clicked() {
                self.selection = Selection::default();
                ui.close();
            }
        }
    }

    fn bar_wheel(&mut self, ui: &egui::Ui, g: &bar::Geometry, response: &egui::Response) {
        let (pointer, zoom, smooth, raw) = ui.input(|i| {
            (
                i.pointer.hover_pos(),
                f64::from(i.zoom_delta()),
                i.smooth_scroll_delta,
                i.raw_scroll_delta,
            )
        });
        let Some(pos) = pointer else { return };
        let duration = self.recording.duration_us();
        let on_bar = response.hovered();
        // Ctrl+scroll works from anywhere in the Editor.
        if zoom != 1.0 && ui.clip_rect().contains(pos) && ui.rect_contains_pointer(ui.clip_rect()) {
            let about = if on_bar {
                self.bar.time_at(g, pos.x)
            } else {
                self.playhead as i64
            };
            self.bar.zoom(g, zoom, about, duration);
        } else if on_bar && smooth.x != 0.0 {
            let by = -f64::from(smooth.x) * self.bar.us_per_px(g);
            self.bar.pan(by as i64, duration);
        } else if on_bar && g.on_ruler(pos) && smooth.y != 0.0 {
            let factor = f64::from(smooth.y * 0.004).exp();
            self.bar
                .zoom(g, factor, self.bar.time_at(g, pos.x), duration);
        } else if on_bar && g.on_rows(pos) && raw.y != 0.0 {
            let by = if raw.y > 0.0 { -1 } else { 1 };
            self.bar.scroll_rows(self.lanes.rows.len(), by);
        }
    }

    fn bar_pointer(&mut self, ui: &egui::Ui, g: &bar::Geometry, response: &egui::Response) {
        let left = egui::PointerButton::Primary;
        let (escape, origin, latest) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.pointer.press_origin(),
                i.pointer.latest_pos(),
            )
        });
        if response.drag_started() || response.clicked() {
            self.bar_keys = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
        }
        if response.drag_started_by(left) {
            if let Some(pos) = origin.or(response.interact_pointer_pos()) {
                self.playing = false;
                self.bar_drag = self.begin_bar_drag(g, pos);
            }
        }
        let Some(drag) = self.bar_drag.take() else {
            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    self.bar_click(g, pos);
                }
            } else if let Some(pos) = response.hover_pos() {
                let hit = self.bar.hit(g, &self.lanes, &self.show_on_bar(), pos);
                let stretch = g.on_strip(pos) && self.stretch_end_at(g, pos.x).is_some();
                if matches!(hit, Hit::Trim(_) | Hit::End { .. } if self.can_edit())
                    || stretch && self.can_edit()
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
            }
            return;
        };
        let harmless = matches!(
            drag,
            BarDrag::Scrub | BarDrag::Thumb | BarDrag::Range { .. }
        );
        if escape || !self.can_edit() && !harmless {
            if let (BarDrag::Retime { .. }, Some(base)) = (&drag, self.gesture.clone()) {
                self.recording = base;
                self.analyse();
                self.finish_gesture();
            }
            return;
        }
        let dragged = response.dragged_by(left);
        let stopped = response.drag_stopped();
        let mut drag = drag;
        // The pointer can move in the frame it lets go.
        let at = response.interact_pointer_pos().or(latest);
        if let (Some(pos), true) = (at, dragged || stopped) {
            self.continue_bar_drag(ui, g, &mut drag, pos.x);
        }
        if dragged && !stopped {
            self.bar_drag = Some(drag);
            return;
        }
        match drag {
            BarDrag::Retime { .. } => self.finish_gesture(),
            BarDrag::Trim { kept, .. } => self.trim_to(kept),
            BarDrag::Range { from, to, how } => self.combine(self.range_of(from, to), how),
            BarDrag::Stretch { end } => {
                if let Some(r) = self.selection.ranges().first().cloned() {
                    if end != r.end {
                        let factor = (r.end - r.start) as f64 / (end - r.start) as f64;
                        let speed = (self.current_speed() * factor).clamp(MIN_SPEED, MAX_SPEED);
                        self.set_speed(speed);
                    }
                }
            }
            BarDrag::Scrub | BarDrag::Thumb => {}
        }
    }

    fn begin_bar_drag(&mut self, g: &bar::Geometry, pos: Pos2) -> Option<BarDrag> {
        let editing = self.can_edit();
        let duration = self.recording.duration_us();
        let grab = |view: &Self, from: i64, except: Option<u64>| Grab {
            x: pos.x,
            off: view.bar.time_at(g, pos.x) - from,
            from,
            targets: view.lanes.targets(view.playhead, duration, except),
        };
        match self.bar.hit(g, &self.lanes, &self.show_on_bar(), pos) {
            Hit::Trim(side) if editing => {
                self.clear_status();
                let from = match side {
                    Side::Start => 0,
                    Side::End => duration as i64,
                };
                Some(BarDrag::Trim {
                    side,
                    grab: grab(self, from, None),
                    kept: 0..duration as i64,
                })
            }
            Hit::End { row, nth, down } if editing => {
                let end = self.press_end(row, nth, down)?;
                let from = self.recording.events.get(self.index_of(end)?)?.t;
                let grab = grab(self, from as i64, Some(from));
                let latest = self.bar.time_at(g, g.area.right()).max(duration as i64);
                self.begin_retime(end);
                Some(BarDrag::Retime { grab, latest })
            }
            Hit::Press { .. } => None,
            Hit::Thumb => Some(BarDrag::Thumb),
            Hit::Nothing => None,
            // The end of what's selected, in the strip, stretches it.
            Hit::Time if editing && g.on_strip(pos) && self.stretch_end_at(g, pos.x).is_some() => {
                let end = self.stretch_end_at(g, pos.x)?;
                Some(BarDrag::Stretch { end })
            }
            // Under the ruler, a drag chooses a stretch of time.
            Hit::Time if !g.on_ruler(pos) => {
                let t = self.bar.time_at(g, pos.x).clamp(0, duration as i64) as u64;
                let (shift, ctrl) = self.bar_keys;
                Some(BarDrag::Range {
                    from: t,
                    to: t,
                    how: Combine::from_keys(shift, ctrl),
                })
            }
            _ => Some(BarDrag::Scrub),
        }
    }

    fn continue_bar_drag(&mut self, ui: &egui::Ui, g: &bar::Geometry, drag: &mut BarDrag, x: f32) {
        let duration = self.recording.duration_us();
        match drag {
            BarDrag::Thumb => self.bar.thumb_to(g, x, duration),
            BarDrag::Range { to, .. } => {
                self.pan_at_edge(ui, g, x, duration);
                *to = self.bar.time_at(g, x).clamp(0, duration as i64) as u64;
            }
            BarDrag::Stretch { end } => {
                let Some(r) = self.selection.ranges().first().cloned() else {
                    return;
                };
                let old = (r.end - r.start) as f64;
                let (shortest, longest) = (old / MAX_SPEED, old / MIN_SPEED);
                self.pan_at_edge(ui, g, x, r.start + longest as u64);
                let t = self.bar.time_at(g, x).max(0) as f64 - r.start as f64;
                *end = r.start + t.clamp(shortest.max(1.0), longest) as u64;
            }
            BarDrag::Scrub => {
                self.pan_at_edge(ui, g, x, duration);
                self.playhead = self.bar.time_at(g, x).clamp(0, duration as i64) as u64;
            }
            BarDrag::Retime { grab, latest } => {
                self.pan_at_edge(ui, g, x, *latest as u64);
                let t = grab.time(&self.bar, g, x).clamp(0, *latest);
                self.retime_to(t as u64);
            }
            BarDrag::Trim { side, grab, kept } => {
                let series = self.series();
                let back_out = series.map_or(0, |s| -(s.kept.start as i64));
                let reach = match side {
                    Side::Start => duration,
                    // It can be dragged out, for a wait.
                    Side::End => duration.max(kept.end.max(0) as u64).saturating_mul(2),
                };
                self.pan_at_edge(ui, g, x, reach);
                let t = grab.time(&self.bar, g, x);
                match side {
                    Side::Start => kept.start = t.min(kept.end - SHORTEST_US).max(back_out),
                    Side::End => {
                        kept.end = t.max(kept.start + SHORTEST_US).min(LONGEST_US);
                    }
                }
            }
        }
    }

    /// Keeps panning while a drag is held past an edge, up to `reach`.
    fn pan_at_edge(&mut self, ui: &egui::Ui, g: &bar::Geometry, x: f32, reach: u64) {
        if self.bar.pan_at_edge(g, x, reach) {
            ui.ctx().request_repaint();
        }
    }

    fn bar_click(&mut self, g: &bar::Geometry, pos: Pos2) {
        let duration = self.recording.duration_us();
        let t = self.bar.time_at(g, pos.x).clamp(0, duration as i64) as u64;
        match self.bar.hit(g, &self.lanes, &self.show_on_bar(), pos) {
            Hit::End { row, nth, down } => self.selected = self.press_end(row, nth, down),
            Hit::Press { row, nth } => {
                let press = self.lanes.rows[row].presses[nth];
                let down = press.up.is_none() || t <= (press.down_t + press.up_t) / 2;
                self.selected = self.press_end(row, nth, down);
                self.playhead = t;
            }
            Hit::Time if g.on_strip(pos) && !self.splits.is_empty() => {
                let (shift, ctrl) = self.bar_keys;
                let clip = Selection::new(std::iter::once(self.clip_at(t)), duration);
                self.combine(clip, Combine::from_keys(shift, ctrl));
            }
            Hit::Time => {
                self.selected = None;
                self.playhead = t;
            }
            Hit::Thumb => self.bar.thumb_to(g, pos.x, duration),
            Hit::Trim(_) | Hit::Nothing => {}
        }
        self.playing = false;
    }

    pub(super) fn inspector(&mut self, ui: &mut egui::Ui) {
        if !self.can_edit() {
            return;
        }
        let Some((end, index)) = self
            .selected
            .and_then(|end| Some((end, self.index_of(end)?)))
        else {
            return;
        };
        let (Some(event), Some(press)) = (
            self.recording.events.get(index).copied(),
            self.presses
                .iter()
                .find(|p| p.down == index || p.up == Some(index))
                .copied(),
        ) else {
            return;
        };
        ui.label(RichText::new("Selected press:").strong());
        let mut input = press.input;
        egui::ComboBox::from_id_salt("selected-input")
            .selected_text(input.to_string())
            .height(300.0)
            .show_ui(ui, |ui| {
                for (option, label) in input_kinds() {
                    ui.selectable_value(&mut input, option, label);
                }
            });
        if input != press.input {
            match change_input(&self.recording, index, input) {
                Ok(next) => {
                    self.error = None;
                    self.apply(next);
                    self.selected = self.end_at(index);
                }
                Err(e) => self.error = Some(format!("{e:#}")),
            }
        }
        ui.label(if press.down == index {
            "goes down at"
        } else {
            "comes up at"
        });
        let mut ms = event.t as f64 / 1000.0;
        let response = ui.add(
            egui::DragValue::new(&mut ms)
                .speed(5.0)
                .range(0.0..=f64::MAX)
                .suffix(" ms")
                .max_decimals(1),
        );
        if response.drag_started() || response.gained_focus() {
            self.begin_retime(end);
        }
        if response.changed() {
            if self.retime.as_ref().is_none_or(|r| r.end != end) {
                self.begin_retime(end);
            }
            self.retime_to((ms * 1000.0).round() as u64);
        }
        let holding = response.dragged() || response.has_focus();
        if response.drag_stopped() || response.lost_focus() || (response.changed() && !holding) {
            self.finish_gesture();
        }
        if ui.button("Delete press").clicked() {
            let next = delete_event(&self.recording, index);
            self.selected = None;
            self.apply(next);
        }
    }
}
