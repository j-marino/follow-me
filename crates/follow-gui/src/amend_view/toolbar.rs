use super::*;

impl AmendView {
    /// The tool rail, drawn down the left of the canvas or across the overlay's
    /// toolbar.
    pub(super) fn tool_buttons(&mut self, ui: &mut egui::Ui) {
        for (tool, icon, tip, _) in TOOLS {
            let selected = self.tool == tool;
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
            let visuals = ui.visuals();
            let (fill, colour) = if selected {
                (theme::ACCENT, Color32::WHITE)
            } else if response.hovered() {
                (visuals.widgets.hovered.bg_fill, visuals.text_color())
            } else {
                (Color32::TRANSPARENT, visuals.text_color())
            };
            let painter = ui.painter();
            painter.rect_filled(rect, 6.0, fill);
            paint_icon(painter, rect.shrink(9.0), icon, colour);
            if response.on_hover_text(tip).clicked() {
                self.choose_tool(tool);
            }
        }
    }

    /// Its options are shown in place of a selected press's, so that's deselected.
    fn choose_tool(&mut self, tool: Tool) {
        self.tool = tool;
        self.selected = None;
    }

    pub(super) fn tool_options(&mut self, ui: &mut egui::Ui) {
        match self.tool {
            Tool::Select => {
                ui.label("Bend width");
                ui.add(
                    egui::DragValue::new(&mut self.reach)
                        .range(1..=2000)
                        .suffix(" pts"),
                )
                .on_hover_text("How many points each side move along with the one you drag");
                ui.weak("Drag a line or a click to move it. Shift-drag a click to slide it along the line.");
            }
            Tool::Box => {
                ui.weak("Drag a box around part of the path, or click a stroke. Shift adds, Ctrl takes away, Ctrl+A takes everything.");
            }
            Tool::Pen | Tool::Line => {
                ui.label("While drawing, hold");
                egui::ComboBox::from_id_salt("pen-button")
                    .selected_text(match self.pen_button {
                        None => "nothing",
                        Some(MouseButton::Right) => "right button",
                        Some(_) => "left button",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.pen_button,
                            Some(MouseButton::Left),
                            "left button",
                        );
                        ui.selectable_value(
                            &mut self.pen_button,
                            Some(MouseButton::Right),
                            "right button",
                        );
                        ui.selectable_value(&mut self.pen_button, None, "nothing");
                    });
                ui.label("Speed");
                ui.add(
                    egui::DragValue::new(&mut self.pen_speed)
                        .range(10.0..=100_000.0)
                        .speed(10.0)
                        .suffix(" px/s"),
                );
                ui.label("New lines go");
                egui::ComboBox::from_id_salt("draw-where")
                    .selected_text(if self.draw_at_playhead { "at the playhead" } else { "on the end" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.draw_at_playhead, false, "on the end");
                        ui.selectable_value(&mut self.draw_at_playhead, true, "at the playhead")
                            .on_hover_text("What follows moves later. With After it on stays put, the pointer goes back to where it was");
                    });
            }
            Tool::Eraser | Tool::ErasePath => {
                ui.label("Size");
                ui.add(egui::Slider::new(&mut self.eraser_size, 6.0..=120.0).show_value(false));
                ui.weak(if self.tool == Tool::Eraser {
                    "The mouse still crosses an erased gap, in a straight line with its button up. Hold Alt to erase completely."
                } else {
                    "Click a stroke to take it away completely, with its clicks and time, or drag over what should go."
                });
            }
            Tool::Press => {
                ui.label("Press");
                self.input_combo(ui);
                if ui
                    .button("Add at playhead")
                    .on_hover_text("Adds this press at the current point in the timeline")
                    .clicked()
                {
                    self.add_press_at(self.playhead);
                }
                ui.weak("Click a point on a line to add it there.");
            }
        }
    }

    pub(super) fn selection_options(&mut self, ui: &mut egui::Ui) {
        let ranges = self.selection.ranges().to_vec();
        let long: u64 = ranges.iter().map(|r| r.end - r.start).sum();
        // The fields show the selection's own speed and length until changed.
        if self.fields_for != self.selection {
            self.speed_field = self.current_speed();
            self.length_field = seconds(long);
            self.fields_for = self.selection.clone();
        }
        let passes = match ranges.len() {
            1 => String::new(),
            n => format!(" in {n} passes"),
        };
        ui.label(format!("Selected {:.2} s{passes}", seconds(long)));
        if ui.button("Cut").on_hover_text("Removes it (Del)").clicked() {
            self.erase_selection();
        }
        ui.label("Speed");
        let speed = ui.add(
            egui::DragValue::new(&mut self.speed_field)
                .range(MIN_SPEED..=MAX_SPEED)
                .speed(0.01)
                .max_decimals(2)
                .suffix("x"),
        );
        // Taken once it's let go of: typing, Enter and dragging all end up here.
        let idle = |r: &egui::Response| !r.has_focus() && !r.dragged();
        if idle(&speed) && (self.speed_field - self.current_speed()).abs() > 1e-9 {
            self.set_speed(self.speed_field);
            self.fields_for = Selection::default();
        }
        sticky_menu(ui, "Shape", |ui| {
            ui.weak("Or drag the frame's handles. Arrow keys nudge it.");
            let pivot = self.shape_pivot();
            let mut step = None;
            if ui.button("Flip left to right").clicked() {
                step = Some(Affine::scale(-1.0, 1.0, pivot));
            }
            if ui.button("Flip top to bottom").clicked() {
                step = Some(Affine::scale(1.0, -1.0, pivot));
            }
            if ui.button("Turn 90° clockwise").clicked() {
                step = Some(Affine::rotate(90.0, pivot));
            }
            if ui.button("Turn 90° anticlockwise").clicked() {
                step = Some(Affine::rotate(-90.0, pivot));
            }
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut self.scale_field)
                        .range(5.0..=2000.0)
                        .suffix(" %"),
                );
                if ui.button("Resize").clicked() {
                    let f = self.scale_field / 100.0;
                    step = Some(Affine::scale(f, f, pivot));
                }
            });
            if let Some(step) = step {
                self.shape_by(step);
                ui.close();
            }
        });
        if self.holds_start() && self.offers_pin() {
            self.pin_button(ui);
        }
        sticky_menu(ui, "Options", |ui| {
            ui.set_min_width(240.0);
            ui.horizontal(|ui| {
                ui.label("Length");
                if ranges.len() != 1 {
                    ui.weak("(one stretch at a time)");
                } else {
                    let length = ui
                        .add(
                            egui::DragValue::new(&mut self.length_field)
                                .range(0.001..=86_400.0)
                                .speed(0.01)
                                .max_decimals(3)
                                .suffix(" s"),
                        )
                        .on_hover_text("How long it takes: changing it changes its speed");
                    let now = seconds(long);
                    if !length.has_focus()
                        && !length.dragged()
                        && self.length_field > 0.0
                        && (self.length_field - now).abs() > 5e-7
                    {
                        self.set_speed(self.current_speed() * now / self.length_field);
                        self.fields_for = Selection::default();
                    }
                }
            });
            ui.checkbox(&mut self.fill, "Fill in movement")
                .on_hover_text(
                    "When slowing down, adds points along lines that would otherwise jump",
                );
            ui.checkbox(&mut self.ripple, "Close up").on_hover_text(
                "On: what follows moves earlier into the gap. Off: the gap stays, as a wait",
            );
            ui.horizontal(|ui| {
            ui.label("After it");
            egui::ComboBox::from_id_salt("after-it")
                .selected_text(if self.stays_put { "stays put" } else { "follows" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.stays_put, true, "stays put")
                        .on_hover_text("What follows keeps its place on screen: the mouse moves back across the gap");
                    ui.selectable_value(&mut self.stays_put, false, "follows")
                        .on_hover_text("What follows carries on from where the erased part began, as suits camera turns");
                });
            });
        });
        if ui
            .button("Clear")
            .on_hover_text("Selects nothing (Esc)")
            .clicked()
        {
            self.selection = Selection::default();
        }
    }

    pub(super) fn pin_button(&mut self, ui: &mut egui::Ui) {
        if ui
            .button("Pin to screen")
            .on_hover_text(
                "Plays it where it's shown, rather than from wherever the pointer is. Sets Mouse to Absolute when saved. Undo takes it back.",
            )
            .clicked()
        {
            self.pin_to_screen();
        }
    }

    fn input_combo(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_id_salt("new-input")
            .selected_text(self.new_input.to_string())
            .height(300.0)
            .show_ui(ui, |ui| {
                for (input, label) in input_kinds() {
                    ui.selectable_value(&mut self.new_input, input, label);
                }
            });
    }

    pub(super) fn shortcuts(
        &mut self,
        ui: &egui::Ui,
        action: &mut Option<Action>,
        overlay_on: bool,
    ) {
        let ctx = ui.ctx();
        // A field that had the keys when this frame began, and let go of them
        // with Enter in it, was sent whatever else was typed with that Enter.
        let escape_only = self.was_typing;
        if self.paused || ctx.wants_keyboard_input() || self.keys_elsewhere {
            return;
        }
        if escape_only && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            return;
        }
        self.bar_shortcuts(ctx);
        if !self.can_edit() {
            return;
        }
        for (tool, _, _, key) in TOOLS {
            if ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none()) {
                self.choose_tool(tool);
            }
        }
        let (undo, redo, save, all) = ctx.input_mut(|i| {
            let mut pressed = |key| {
                i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key))
            };
            (
                pressed(egui::Key::Z),
                pressed(egui::Key::Y),
                pressed(egui::Key::S),
                pressed(egui::Key::A),
            )
        });
        if undo {
            self.undo();
        }
        if redo {
            self.redo();
        }
        if save && self.is_dirty() {
            *action = Some(Action::Save(self.recording.clone()));
        }
        if all {
            self.select_all();
        }
        let (delete, escape) = ctx.input(|i| {
            (
                i.modifiers.is_none() && i.key_pressed(egui::Key::Delete),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if delete && self.has_selection() {
            self.erase_selection();
        }
        if self.has_selection() {
            let nudge = ctx.input(|i| {
                let by = if i.modifiers.shift { 10.0 } else { 1.0 };
                let mut d = (0.0, 0.0);
                for (key, dx, dy) in [
                    (egui::Key::ArrowLeft, -by, 0.0),
                    (egui::Key::ArrowRight, by, 0.0),
                    (egui::Key::ArrowUp, 0.0, -by),
                    (egui::Key::ArrowDown, 0.0, by),
                ] {
                    if i.key_pressed(key) && !i.modifiers.command {
                        d = (d.0 + dx, d.1 + dy);
                    }
                }
                d
            });
            if nudge != (0.0, 0.0) {
                self.shape_by(Affine::translate(nudge.0, nudge.1));
            }
        }
        // On the overlay, Esc leaves it instead, and just after typing in a field
        // it only leaves the field.
        if escape
            && !overlay_on
            && !self.was_typing
            && self.drag.is_none()
            && self.bar_drag.is_none()
        {
            self.selection = Selection::default();
        }
        for (side, keys) in [
            (Side::Start, [egui::Key::I, egui::Key::OpenBracket]),
            (Side::End, [egui::Key::O, egui::Key::CloseBracket]),
        ] {
            let pressed =
                ctx.input(|i| i.modifiers.is_none() && keys.iter().any(|k| i.key_pressed(*k)));
            if pressed && self.bar_drag.is_none() {
                self.trim_at_playhead(side);
            }
        }
    }

    /// Those that change nothing, so work for steps and chains, and during a run.
    fn bar_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::Key as K;
        let pressed = |key: K| ctx.input(|i| i.key_pressed(key) && i.modifiers.is_none());
        if pressed(K::Space) {
            self.toggle_preview();
        }
        if pressed(K::S) {
            self.split_at_playhead();
        }
        if pressed(K::N) {
            self.bar.snap = !self.bar.snap;
            let state = if self.bar.snap { "on" } else { "off" };
            self.note = Some(format!("Snapping is {state}."));
        }
        let duration = self.recording.duration_us();
        let to = if pressed(K::Home) {
            Some(0)
        } else if pressed(K::End) {
            Some(duration)
        } else if pressed(K::Comma) {
            let before = self
                .recording
                .events
                .partition_point(|e| e.t < self.playhead);
            Some(
                before
                    .checked_sub(1)
                    .map_or(0, |i| self.recording.events[i].t),
            )
        } else if pressed(K::Period) {
            let after = self
                .recording
                .events
                .partition_point(|e| e.t <= self.playhead);
            Some(self.recording.events.get(after).map_or(duration, |e| e.t))
        } else {
            None
        };
        if let Some(t) = to {
            self.seek(t);
        }
        let zoom = if pressed(K::Equals) || pressed(K::Plus) {
            1.5
        } else if pressed(K::Minus) {
            1.0 / 1.5
        } else {
            return;
        };
        if let Some(g) = self.bar_area {
            self.bar.zoom(&g, zoom, self.playhead as i64, duration);
        }
    }

    /// Stops the preview at `t`, with the bar turned to it.
    fn seek(&mut self, t: u64) {
        self.playhead = t;
        self.playing = false;
        self.bar.follow(t);
    }

    pub(super) fn toggle_preview(&mut self) {
        if !self.playing && self.playhead >= self.recording.duration_us() {
            self.playhead = 0;
        }
        self.playing = !self.playing;
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        is_chain: bool,
        overlay: &mut OverlayMode,
    ) -> Option<Action> {
        self.advance_playback(ui.ctx());
        if *overlay == OverlayMode::Off {
            self.overlay_shown = false;
        }
        let mut action = None;
        self.shortcuts(ui, &mut action, *overlay != OverlayMode::Off);
        self.toolbar(ui, &mut action, is_chain, overlay);
        ui.add_space(2.0);
        ui.horizontal_top(|ui| {
            if self.can_edit() {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.set_width(36.0);
                    self.tool_buttons(ui);
                });
            }
            ui.vertical(|ui| {
                let row = ui.spacing().interact_size.y + 4.0;
                if self.can_edit() {
                    one_row(ui, "editor-options", row, |ui| {
                        if self.selected.is_some() {
                            self.inspector(ui);
                        } else if self.has_selection() {
                            self.selection_options(ui);
                        } else {
                            self.tool_options(ui);
                        }
                    });
                }
                let gap = ui.spacing().item_spacing.y;
                let room = ui.available_height() - row - gap * 3.0;
                let for_bar = (room - CANVAS_MIN).min(room * BAR_SHARE);
                let bar_height = self.bar.layout(self.lanes.rows.len(), for_bar);
                self.canvas(ui, (room - bar_height).max(CANVAS_LEAST));
                one_row(ui, "editor-transport", row, |ui| {
                    self.transport(ui, is_chain, &mut action);
                });
                self.bar_ui(ui, bar_height);
            });
        });
        self.was_typing = ui.ctx().wants_keyboard_input();
        // A gesture whose widget went away. Not one on the canvas or an overlay,
        // which ends with its own pointer.
        if self.gesture.is_some()
            && self.drag.is_none()
            && !ui.input(|i| i.pointer.any_down())
            && !ui.ctx().wants_keyboard_input()
        {
            self.finish_gesture();
        }
        action
    }

    fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        action: &mut Option<Action>,
        is_chain: bool,
        overlay: &mut OverlayMode,
    ) {
        let narrow = ui.available_width() < NARROW;
        let mut smooth = None;
        let mut on_screen = None;
        ui.horizontal_wrapped(|ui| {
            if self.can_edit() {
                let dirty = self.is_dirty();
                if ui
                    .add_enabled(dirty, save_button(dirty))
                    .on_hover_text("Ctrl+S. The previous version is kept as a backup.")
                    .clicked()
                {
                    *action = Some(Action::Save(self.recording.clone()));
                }
                if ui.add_enabled(self.can_undo(), egui::Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
                    self.undo();
                }
                if ui.add_enabled(!self.redo.is_empty(), egui::Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
                    self.redo();
                }
                if ui.add_enabled(dirty, egui::Button::new("Discard")).clicked() {
                    self.revert();
                }
                ui.separator();
                let mut editing = |ui: &mut egui::Ui, action: &mut Option<Action>| {
                ui.menu_button("Remove jitter", |ui| {
                    for (label, strength) in [
                        ("Light", Smoothing::Light),
                        ("Medium", Smoothing::Medium),
                        ("Strong", Smoothing::Strong),
                    ] {
                        if ui.button(label).clicked() {
                            smooth = Some(strength);
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Smooths hand shake. Clicks stay exactly where they are.");
                ui.menu_button("Convert to math", |ui| {
                    if ui
                        .button("Straight lines")
                        .on_hover_text("Joins each click and key press with a straight line")
                        .clicked()
                    {
                        *action = Some(Action::ConvertMath(Style::Lines));
                        ui.close();
                    }
                    if ui
                        .button("Curves")
                        .on_hover_text("Joins them with smooth curves that follow your movement")
                        .clicked()
                    {
                        *action = Some(Action::ConvertMath(Style::Curves));
                        ui.close();
                    }
                });
                };
                if narrow {
                    ui.menu_button("Edit", |ui| editing(ui, action));
                } else {
                    editing(ui, action);
                }
            } else if is_chain {
                ui.label("A chain can be previewed here. To change it, open one of its parts.");
            } else if self.locked {
                ui.label("Editing is off while a run or recording is active.");
            } else {
                ui.label("Math steps can be previewed here.");
                if ui
                    .button("Convert to a drawing")
                    .on_hover_text("Lets you draw on it and drag it. The steps are kept in preset.toml.bak.")
                    .clicked()
                {
                    *action = Some(Action::ConvertSteps);
                }
            }
            ui.separator();
            let can_edit = self.can_edit();
            let choices = |ui: &mut egui::Ui, overlay: &mut OverlayMode| {
                ui.selectable_value(overlay, OverlayMode::Off, "Off");
                ui.selectable_value(overlay, OverlayMode::View, "View").on_hover_text(
                    "Draws the script over your screen at true size. Clicks go through to whatever is underneath.",
                );
                if can_edit {
                    ui.selectable_value(overlay, OverlayMode::Edit, "Edit")
                        .on_hover_text("Edit the lines on your screen at true size");
                }
            };
            if narrow {
                let now = match *overlay {
                    OverlayMode::Off => "Screen: off",
                    OverlayMode::View => "Screen: view",
                    OverlayMode::Edit => "Screen: edit",
                };
                ui.menu_button(now, |ui| choices(ui, overlay));
            } else {
                ui.label("On screen:");
                let shown = ui.scope(|ui| choices(ui, overlay));
                on_screen = Some(shown.response.rect);
            }
        });
        self.on_screen_choice = on_screen;
        if let Some(strength) = smooth {
            self.remove_jitter(strength);
        }
    }

    pub fn chain_links(&mut self, ui: &mut egui::Ui, parts: &[String]) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Open a part:");
            for part in parts {
                if ui.button(part).clicked() {
                    action = Some(Action::OpenPreset(part.clone()));
                }
            }
        });
        action
    }

    fn transport(&mut self, ui: &mut egui::Ui, is_chain: bool, action: &mut Option<Action>) {
        let label = if self.playing { "Pause" } else { "Preview" };
        if ui
            .button(label)
            .on_hover_text("Space. Shows the script running. No input is sent.")
            .clicked()
        {
            self.toggle_preview();
        }
        if ui.button("Start").on_hover_text("Home").clicked() {
            self.seek(0);
        }
        ui.add(
            egui::DragValue::new(&mut self.speed)
                .speed(0.05)
                .range(0.1..=10.0)
                .suffix("x"),
        )
        .on_hover_text("How fast Preview goes");
        if ui
            .button("Fit")
            .on_hover_text("Shows all of the script, and the monitor if it's on. Scroll to zoom; drag empty space to pan")
            .clicked()
        {
            self.fit_view(FitTo::Everything);
            self.bar.fit(self.recording.duration_us());
        }
        self.view_menu(ui);
        ui.separator();
        let duration = self.recording.duration_us();
        if let Some(BarDrag::Trim { kept, side, .. }) = &self.bar_drag {
            let mut text = format!(
                "Keep {:.2} to {:.2} s",
                kept.start as f64 / 1e6,
                kept.end as f64 / 1e6
            );
            if let (Side::Start, Some((_, lead))) = (side, self.travel_for(kept)) {
                text += &format!(", plus {:.2} s travelling there", seconds(lead));
            }
            ui.label(RichText::new(text).color(bar::TRIM).strong());
            return;
        }
        ui.label(format!(
            "{:.2} / {:.2} s",
            seconds(self.playhead),
            seconds(duration)
        ))
        .on_hover_text("The playhead, and how long one loop is");
        if (self.play_speed - 1.0).abs() > 1e-9 && self.play_speed > 0.0 {
            ui.weak(format!(
                "plays in {:.2} s",
                seconds(duration) / self.play_speed
            ))
            .on_hover_text("At this preset's Speed, from Playback");
        }
        self.drift(ui, is_chain, action);
        let held = held_at(&self.presses, self.playhead);
        if !held.is_empty() {
            let names: Vec<String> = held.iter().map(|i| i.to_string()).collect();
            ui.label(
                RichText::new(format!("Held: {}", names.join(", ")))
                    .color(colour32(STROKE_HELD))
                    .strong(),
            );
        }
    }

    /// Where a loop leaves the pointer, from what's being edited. Screen
    /// positions and homed scripts can't drift.
    fn drift(&self, ui: &mut egui::Ui, is_chain: bool, action: &mut Option<Action>) {
        if self.is_fixed() || self.points.len() < 2 {
            return;
        }
        let end = self.points[self.points.len() - 1];
        let net = (end.x as i64, end.y as i64);
        let cancelled = self.correction == MouseCorrection::CloseLoop;
        let (text, colour) = match (self.correction, net) {
            (MouseCorrection::Remove, _) => ("Movement removed".to_string(), theme::GREEN),
            (_, (0, 0)) if !cancelled => ("No drift".to_string(), theme::GREEN),
            (_, (0, 0)) => ("Drift cancelled".to_string(), theme::GREEN),
            (_, net) if cancelled => (
                format!("Drift cancelled (was {})", describe_net(net)),
                theme::GREEN,
            ),
            (_, net) => (format!("Drift {}", describe_net(net)), theme::AMBER),
        };
        let changeable = (self.editable || is_chain)
            && self.can_change()
            && self.mode == MouseMode::Relative
            && self.correction != MouseCorrection::Remove
            && (cancelled || net != (0, 0));
        let tip = "How far each loop ends from where it began, which adds up when it repeats";
        if !changeable {
            ui.label(RichText::new(text).color(colour))
                .on_hover_text(tip);
            return;
        }
        ui.menu_button(RichText::new(text).color(colour), |ui| {
            let (label, to) = if cancelled {
                ("Stop cancelling the drift", MouseCorrection::None)
            } else {
                ("Cancel the drift", MouseCorrection::CloseLoop)
            };
            if ui
                .button(label)
                .on_hover_text("Sets Mouse correction. The recording itself isn't changed.")
                .clicked()
            {
                *action = Some(Action::Correct(to));
                ui.close();
            }
        })
        .response
        .on_hover_text(tip);
    }

    fn can_change(&self) -> bool {
        !self.locked && !self.paused
    }

    /// Where trimming to `kept` would first travel to, and for how long.
    pub(super) fn travel_for(&self, kept: &Range<i64>) -> Option<((f64, f64), u64)> {
        let join = self.trim_join(&self.recording);
        if join == Join::Meet || kept.start <= 0 {
            return None;
        }
        let before = self.points.partition_point(|p| p.t < kept.start as u64);
        let p = self.points.get(before.checked_sub(1)?)?;
        let lead = join.lead_to((p.x as i64, p.y as i64));
        (lead > 0).then_some(((p.x, p.y), lead))
    }

    fn view_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("View", |ui| {
            ui.set_min_width(250.0);
            ui.checkbox(&mut self.show_arrows, "Arrows")
                .on_hover_text("Shows which way the mouse moves along each line");
            ui.checkbox(&mut self.show_monitor, "Monitor")
                .on_hover_text("Its borders and centre. Its size is in Settings");
            let mut changed = false;
            if self.editable && self.correction != MouseCorrection::None {
                changed = ui
                    .checkbox(&mut self.show_as_played, "As played")
                    .on_hover_text("Faintly draws the path after Mouse correction, behind")
                    .changed();
            }
            ui.horizontal(|ui| {
                ui.label("Labels");
                for (mode, name, tip) in [
                    (Labels::All, "all", "Every press that fits without covering another"),
                    (Labels::NearPointer, "near the pointer", "Only presses near the pointer or being played"),
                    (Labels::None, "none", "Only the selected press"),
                ] {
                    ui.selectable_value(&mut self.labels, mode, name).on_hover_text(tip);
                }
            });
            ui.checkbox(&mut self.bar.snap, "Snapping")
                .on_hover_text("N. Handles and bars' ends snap to what's near them");
            if changed {
                self.work_out_as_played();
            }
            if ui.button("Fit just the script").clicked() {
                self.fit_view(FitTo::Script);
                ui.close();
            }
            if self.show_monitor && !self.is_fixed() {
                ui.separator();
                ui.weak("Starts this far from the monitor's centre:");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut self.start.0).prefix("x ").max_decimals(0));
                    ui.add(egui::DragValue::new(&mut self.start.1).prefix("y ").max_decimals(0));
                    if ui.button("Centre").clicked() {
                        self.start = (0.0, 0.0);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Scale");
                    ui.add(
                        egui::DragValue::new(&mut self.overlay_scale)
                            .speed(0.01)
                            .range(0.05..=20.0)
                            .suffix("x"),
                    );
                });
                ui.weak("Or drag the cross with Select. One count is one pixel only without pointer acceleration, and in games that capture the cursor this only gives a sense of size.");
            }
        });
    }
}
