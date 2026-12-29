use super::*;

impl AmendView {
    fn compute_fit(&self, rect: Rect) -> ((f64, f64), f64) {
        let script = self.points.iter().map(|p| (p.x, p.y));
        let mut extent: Vec<(f64, f64)> = script.collect();
        let blank = extent.len() < 2;
        let with_monitor = match self.fit_to {
            FitTo::Opened => !blank,
            FitTo::Everything => true,
            FitTo::Script => false,
        };
        if with_monitor {
            for border in self.borders() {
                extent.extend([border.min, border.max]);
            }
        }
        if extent.len() < 2 {
            let start = extent.first().copied().unwrap_or((0.0, 0.0));
            return (start, 1.0);
        }
        let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for (x, y) in extent {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let scale = (f64::from(rect.width() - 80.0) / span_x)
            .min(f64::from(rect.height() - 80.0) / span_y)
            .clamp(0.01, 4.0);
        (((min_x + max_x) / 2.0, (min_y + max_y) / 2.0), scale)
    }

    pub fn make_view(&mut self, rect: Rect) -> View {
        let (centre, scale) = match self.fit {
            Some(fit) => fit,
            None => {
                let fit = self.compute_fit(rect);
                self.fit = Some(fit);
                fit
            }
        };
        View {
            anchor: rect.center() + self.pan,
            centre,
            scale: scale * f64::from(self.zoom),
            visible: rect,
            on_overlay: false,
        }
    }

    /// The view mapping path coordinates to the overlay, at true size. `window`
    /// is the overlay's top-left in screen pixels, `screen` the whole desktop, and
    /// `px_per_unit` the surface's pixels per unit: 1 on the native window, and the
    /// display scale under egui, which works in points.
    pub fn overlay_view(
        &mut self,
        window: (f64, f64),
        screen: (f64, f64, f64, f64),
        px_per_unit: f64,
    ) -> View {
        self.overlay_shown = true;
        let fixed = self.is_fixed();
        let (origin, scale) = if fixed {
            let origin = if self.absolute {
                (0.0, 0.0)
            } else {
                (screen.0, screen.1)
            };
            (origin, 1.0)
        } else {
            let origin = match &self.screens {
                Some(screens) => screens.start_on_desktop(self.start),
                None => (
                    screen.0 + screen.2 / 2.0 + self.start.0,
                    screen.1 + screen.3 / 2.0 + self.start.1,
                ),
            };
            (origin, f64::from(self.overlay_scale))
        };
        View {
            anchor: Pos2::new(
                ((origin.0 - window.0) / px_per_unit) as f32,
                ((origin.1 - window.1) / px_per_unit) as f32,
            ),
            centre: (0.0, 0.0),
            scale: scale / px_per_unit,
            visible: Rect::from_min_size(
                Pos2::new(
                    ((screen.0 - window.0) / px_per_unit) as f32,
                    ((screen.1 - window.1) / px_per_unit) as f32,
                ),
                Vec2::new(
                    (screen.2 / px_per_unit) as f32,
                    (screen.3 / px_per_unit) as f32,
                ),
            ),
            on_overlay: true,
        }
    }

    /// Where a press's marker goes. A script with no positions clicks wherever
    /// the pointer is, so on the overlay that's shown at the middle of the screen.
    pub(super) fn marker_place(&self, view: &View, t: u64) -> (f64, f64) {
        if self.absolute && self.points.is_empty() {
            return self.unplaced(view);
        }
        self.press_place(t)
    }

    /// The press marker at a screen position, if any: the event's index.
    pub(super) fn marker_at(&self, view: &View, pos: Pos2, radius: f32) -> Option<usize> {
        let mut best = None;
        let mut best_d = radius * radius;
        for p in &self.presses {
            for (index, t) in [(Some(p.down), p.down_t), (p.up, p.up_t)] {
                let Some(index) = index else { continue };
                let (x, y) = self.marker_place(view, t);
                let d = (view.to_screen(x, y) - pos).length_sq();
                if d <= best_d {
                    best_d = d;
                    best = Some(index);
                }
            }
        }
        best
    }

    pub(super) fn time_at_hit(&self, point: usize, split: Option<f64>) -> u64 {
        let p = self.points[point];
        match split {
            Some(f) => {
                let end = self.points.get(point + 1).map_or(p.t, |n| n.t);
                p.t + ((end - p.t) as f64 * f) as u64
            }
            None => p.t,
        }
    }

    pub(super) fn canvas(&mut self, ui: &mut egui::Ui, height: f32) {
        let size = Vec2::new(ui.available_width(), height);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        // A fixed id, or anything appearing above the canvas would end its drag:
        // a_drag_right_after_a_note_works.
        let response = ui.interact(
            rect,
            egui::Id::new("editor-canvas"),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6.0, ui.visuals().extreme_bg_color);
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.zoom = (self.zoom * (1.0 + scroll * 0.002)).clamp(0.1, 40.0);
            }
        }
        let panning = response.dragged_by(egui::PointerButton::Middle)
            || response.dragged_by(egui::PointerButton::Secondary);
        if panning && !ui.input(|i| i.pointer.primary_down()) {
            self.pan += response.drag_delta();
        }
        let view = self.make_view(rect);
        self.pointer_input(&Pointer::from_response(&response), &view, Surface::Canvas);
        let view = self.make_view(rect);
        self.paint_grid(&painter, rect, &view, ui.visuals().faint_bg_color);
        self.scene(&view).paint(&painter, 1.0);
        self.hover_cursor(ui);
        self.paint_status(&painter, rect, ui.visuals().extreme_bg_color);
        if self.points.len() < 2 && self.presses.is_empty() && self.drag.is_none() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                if self.can_edit() {
                    "Nothing here yet. Press Record, or draw with the pen."
                } else {
                    "No mouse movement"
                },
                FontId::proportional(15.0),
                ui.visuals().weak_text_color(),
            );
        }
    }

    /// The note or error, over the canvas so it doesn't move it.
    fn paint_status(&self, painter: &egui::Painter, canvas: Rect, back: Color32) {
        let error = self.error.as_ref().map(|e| (e, theme::RED));
        let note = self.note.as_ref().map(|n| (n, theme::GREEN));
        let Some((text, colour)) = error.or(note) else {
            return;
        };
        let width = canvas.width() - 24.0;
        let galley = painter.layout(text.clone(), FontId::proportional(13.0), colour, width);
        let at = canvas.min + Vec2::splat(10.0);
        let plate = Rect::from_min_size(at, galley.size()).expand2(Vec2::new(6.0, 3.0));
        painter.rect_filled(plate, 4.0, back.gamma_multiply(0.9));
        painter.galley(at, galley, colour);
    }

    /// Faint squares, like graph paper, every 100 mouse counts.
    fn paint_grid(&self, painter: &egui::Painter, rect: Rect, view: &View, colour: Color32) {
        let spacing = 100.0 * view.scale;
        if spacing < 12.0 {
            return;
        }
        let stroke = Stroke::new(1.0_f32, colour);
        let origin = view.to_screen(0.0, 0.0);
        let first_x = rect.left() + (origin.x - rect.left()).rem_euclid(spacing as f32);
        let first_y = rect.top() + (origin.y - rect.top()).rem_euclid(spacing as f32);
        let mut x = first_x;
        while x < rect.right() {
            painter.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                stroke,
            );
            x += spacing as f32;
        }
        let mut y = first_y;
        while y < rect.bottom() {
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                stroke,
            );
            y += spacing as f32;
        }
    }

    pub fn hover_cursor(&self, ui: &egui::Ui) {
        if !self.can_edit() || self.hover.is_none() {
            return;
        }
        let icon = match self.tool {
            Tool::Select => egui::CursorIcon::Default,
            Tool::Box => egui::CursorIcon::Cell,
            Tool::Pen | Tool::Line | Tool::Press | Tool::Eraser | Tool::ErasePath => {
                egui::CursorIcon::Crosshair
            }
        };
        ui.ctx().set_cursor_icon(icon);
    }

    pub fn pointer_input(&mut self, p: &Pointer, view: &View, surface: Surface) {
        if self.paused {
            self.hover = None;
            self.finish_drag();
            return;
        }
        self.hover = p.pos;
        self.alt = p.alt;
        if p.started {
            self.begin_drag(p, view);
            self.playing = false;
        }
        if p.dragging {
            self.drag_shift = p.shift;
            if let Some(pos) = p.pos {
                self.continue_drag(pos, p.delta, view, surface);
            }
        }
        if p.stopped {
            // The pointer can move in the frame it lets go.
            let editing = !matches!(self.drag, Some(Drag::Pan) | None);
            if let (Some(pos), true) = (p.pos, editing && !p.dragging) {
                self.continue_drag(pos, Vec2::ZERO, view, surface);
            }
            if let Some(Drag::Box { from, to, how }) = self.drag {
                self.drag = None;
                self.select_box(Rect::from_two_pos(from, to), how, view);
            }
            self.finish_drag();
        }
        if p.clicked {
            if let Some(pos) = p.pos {
                self.alt = p.alt;
                self.click_keys = (p.shift, p.ctrl);
                self.click(pos, view);
            }
        }
    }

    fn begin_drag(&mut self, p: &Pointer, view: &View) {
        // Where the press began: by the time a drag is recognised, the pointer may
        // already have left whatever it was grabbing.
        let Some(pos) = p.press_origin.or(p.pos) else {
            return;
        };
        let on_cross = self.cross_at(view, pos)
            && (!self.can_edit()
                || self.marker_at(view, pos, GRAB_PX).is_none()
                    && self.path_hit(view, pos).is_none());
        if on_cross {
            self.drag = Some(Drag::Start {
                base: self.start,
                grab: view.to_world(pos),
            });
            return;
        }
        if !self.can_edit() {
            self.drag = Some(Drag::Pan);
            return;
        }
        self.clear_status();
        if matches!(self.tool, Tool::Pen | Tool::Line) && self.refuse_unplayable_drawing() {
            return;
        }
        if let Some(grip) = self.grip_at(view, pos) {
            if let Some(frame) = self.selection_frame(view) {
                self.finish_gesture();
                if self.holds_start() && grip == Grip::Inside {
                    self.drag = Some(Drag::MoveAll {
                        base_start: self.start,
                        base_pan: self.pan,
                        grab: pos,
                    });
                    return;
                }
                self.drag = Some(Drag::Shape {
                    grip,
                    grab: pos,
                    frame,
                    before: self.recording.clone(),
                    picked: self.selection.clone(),
                    now: Affine::IDENTITY,
                });
                return;
            }
        }
        self.drag = Some(match self.tool {
            Tool::Select | Tool::Press => {
                if let Some(index) = self.marker_at(view, pos, GRAB_PX) {
                    self.selected = self.end_at(index);
                    self.begin_marker_drag(index, p.shift, view, pos)
                } else if let Some((point, split)) = self.path_hit(view, pos) {
                    self.begin_path_drag(point, split, view, pos)
                } else if p.shift && self.tool == Tool::Select {
                    Drag::Box {
                        from: pos,
                        to: pos,
                        how: Combine::Replace,
                    }
                } else {
                    Drag::Pan
                }
            }
            Tool::Box => Drag::Box {
                from: pos,
                to: pos,
                how: Combine::from_keys(p.shift, p.ctrl),
            },
            Tool::Pen => Drag::Stroke {
                points: vec![view.to_world(pos)],
                straight: false,
            },
            Tool::Line => Drag::Stroke {
                points: vec![view.to_world(pos)],
                straight: true,
            },
            Tool::Eraser if !p.alt => {
                self.begin_gesture();
                self.erase_along(Brush::new(pos, pos, self.eraser_size), view);
                Drag::Erase { last: pos }
            }
            Tool::Eraser | Tool::ErasePath => {
                let mut marked = Selection::default();
                self.mark_brushed(&mut marked, Brush::new(pos, pos, self.eraser_size), view);
                Drag::EraseWhole { last: pos, marked }
            }
        });
    }

    /// Adds what a brush passed over to what's to be erased completely: the time
    /// each brushed segment's end owns, and any click under it.
    fn mark_brushed(&self, marked: &mut Selection, brush: Brush, view: &View) {
        let duration = self.recording.duration_us();
        let owned = |point: usize| -> Option<Range<u64>> {
            let from = self.points.get(point)?.t;
            let to = self.points.get(point + 1).map_or(duration, |p| p.t);
            Some(from..to.max(from + 1))
        };
        let mut ranges: Vec<Range<u64>> = self
            .brushed_all(&brush, view)
            .iter()
            .filter_map(|part| {
                let from = owned(part.first + 1)?.start;
                let to = owned(part.last + 1).map_or(duration, |r| r.end);
                Some(from..to)
            })
            .collect();
        for i in self.clicks_under(&brush, view) {
            let t = self.recording.events[i].t;
            let next = self.points.partition_point(|p| p.t <= t);
            let to = self.points.get(next).map_or(duration, |p| p.t);
            ranges.push(t..to.max(t + 1));
        }
        *marked = marked.union(&Selection::new(ranges, duration), duration);
    }

    /// Whether a stroke has any of `near`, segments in order.
    fn stroke_near(&self, r: &Range<u64>, near: &[usize]) -> bool {
        let from = self
            .points
            .partition_point(|p| p.t < r.start)
            .saturating_sub(1);
        let to = self
            .points
            .partition_point(|p| p.t < r.end.max(r.start + 1))
            .min(self.points.len());
        // The segments between its points: from `from` up to the one ending at `to - 1`.
        let first = near.partition_point(|&i| i < from);
        near.get(first).is_some_and(|&i| i + 1 < to)
    }

    /// The whole stroke under a point, with the press or release that starts
    /// it, to be erased completely.
    pub(super) fn whole_stroke_at(&self, pos: Pos2, view: &View) -> Option<Range<u64>> {
        let near = self.segments_near(view, pos, STROKE_GRAB_PX);
        if near.is_empty() {
            return None;
        }
        let strokes = self.strokes();
        let r = strokes.iter().find(|r| self.stroke_near(r, &near))?;
        // Back to a press or release just before its first move, which goes too.
        let first = self.points.partition_point(|p| p.t < r.start);
        let before = first.checked_sub(1).map_or(0, |i| self.points[i].t);
        let start = self
            .recording
            .events
            .iter()
            .filter(|e| {
                matches!(e.event, InputEvent::Key { .. } | InputEvent::Button { .. })
                    && before < e.t
                    && e.t <= r.start
            })
            .map(|e| e.t)
            .min()
            .unwrap_or(r.start);
        Some(start..r.end)
    }

    pub(super) fn erases_whole_strokes(&self) -> bool {
        self.can_edit() && (self.tool == Tool::ErasePath || self.tool == Tool::Eraser && self.alt)
    }

    /// Takes stretches out completely, with their time: what follows moves back
    /// across the gap when After it is stays put, or carries on from it.
    pub(super) fn erase_completely(&mut self, marked: &Selection) {
        if marked.is_empty() || !self.can_edit() {
            return;
        }
        let keep = std::mem::replace(&mut self.selection, marked.clone());
        let ripple = std::mem::replace(&mut self.ripple, true);
        self.erase_selection();
        self.ripple = ripple;
        if self.error.is_some() {
            self.selection = keep;
        }
    }

    fn begin_marker_drag(&mut self, index: usize, shift: bool, view: &View, pos: Pos2) -> Drag {
        let t = self.recording.events[index].t;
        let after = self.points.partition_point(|q| q.t <= t);
        let point = after.saturating_sub(1);
        let movable = self.points.get(point).is_some_and(|q| q.event.is_some());
        if shift || !movable {
            if let Some(end) = self.selected {
                self.begin_retime(end);
            }
            return Drag::Event;
        }
        self.begin_gesture();
        Drag::Path {
            base: self.recording.clone(),
            base_points: self.points.clone(),
            patched: true,
            point,
            grab: view.to_world(pos),
        }
    }

    fn continue_drag(&mut self, pos: Pos2, delta: Vec2, view: &View, surface: Surface) {
        match self.drag.take() {
            Some(Drag::Path {
                base,
                base_points,
                mut patched,
                point,
                grab,
            }) => {
                let (wx, wy) = view.to_world(pos);
                let (dx, dy) = (wx - grab.0, wy - grab.1);
                match &self.gesture {
                    // Back where it began, with no point added to grab it by.
                    Some(began) if dx == 0.0 && dy == 0.0 => {
                        self.recording = began.clone();
                        self.analyse();
                        patched = false;
                    }
                    _ => {
                        let bent = drag_path_on(
                            &base,
                            self.absolute,
                            &base_points,
                            point,
                            dx,
                            dy,
                            self.reach,
                        );
                        self.recording = bent.recording;
                        match bent.moved {
                            // Only the bent points change, so only they're redone,
                            // and the rest waits for the release.
                            Some(m) if patched => {
                                for (i, (x, y)) in m.window.zip(m.to) {
                                    (self.points[i].x, self.points[i].y) = (x, y);
                                }
                                self.revision += 1;
                            }
                            Some(_) => {
                                self.analyse();
                                patched = true;
                            }
                            None => {
                                self.analyse();
                                patched = false;
                            }
                        }
                    }
                }
                self.playhead = self.points.get(point).map_or(self.playhead, |p| p.t);
                self.drag = Some(Drag::Path {
                    base,
                    base_points,
                    patched,
                    point,
                    grab,
                });
            }
            Some(Drag::Event) => {
                let (wx, wy) = view.to_world(pos);
                let t = self
                    .points
                    .iter()
                    .min_by(|a, b| {
                        let da = (a.x - wx).powi(2) + (a.y - wy).powi(2);
                        let db = (b.x - wx).powi(2) + (b.y - wy).powi(2);
                        da.total_cmp(&db)
                    })
                    .map_or(0, |p| p.t);
                self.retime_to(t);
                self.drag = Some(Drag::Event);
            }
            Some(Drag::Stroke {
                mut points,
                straight,
            }) => {
                let at = view.to_world(pos);
                if straight {
                    points.truncate(1);
                    points.push(at);
                } else if points
                    .last()
                    .is_none_or(|l| (l.0 - at.0).hypot(l.1 - at.1) * view.scale >= 1.5)
                {
                    points.push(at);
                }
                self.drag = Some(Drag::Stroke { points, straight });
            }
            Some(Drag::EraseWhole { last, mut marked }) => {
                if pos != last {
                    self.mark_brushed(&mut marked, Brush::new(last, pos, self.eraser_size), view);
                }
                self.drag = Some(Drag::EraseWhole { last: pos, marked });
            }
            Some(Drag::Erase { last }) => {
                // All along the way, as the pointer skips and would leave bits between.
                if pos != last {
                    self.erase_along(Brush::new(last, pos, self.eraser_size), view);
                }
                self.drag = Some(Drag::Erase { last: pos });
            }
            Some(Drag::Box { from, how, .. }) => {
                self.drag = Some(Drag::Box { from, to: pos, how });
            }
            Some(Drag::Shape {
                grip,
                grab,
                frame,
                before,
                picked,
                ..
            }) => {
                let shift = self.click_keys.0 || self.drag_shift;
                let step = self.gesture(view, grip, grab, frame, pos, shift);
                if let Err(e) = self.shape(&step, true) {
                    self.error = Some(format!("Not changed: {e}"));
                }
                self.drag = Some(Drag::Shape {
                    grip,
                    grab,
                    frame,
                    before,
                    picked,
                    now: step,
                });
            }
            Some(Drag::MoveAll {
                base_start,
                base_pan,
                grab,
            }) => {
                // From screen positions, as the overlay's view moves with the
                // start it's placed by, and the world under the pointer with it.
                let d = pos - grab;
                let per_px = f64::from(self.overlay_scale) / view.scale;
                self.start = (
                    base_start.0 + f64::from(d.x) * per_px,
                    base_start.1 + f64::from(d.y) * per_px,
                );
                // The canvas draws the script fixed and the monitor at its
                // start, so panning with it keeps the monitor still.
                if matches!(surface, Surface::Canvas) {
                    self.pan = base_pan + d;
                }
                self.drag = Some(Drag::MoveAll {
                    base_start,
                    base_pan,
                    grab,
                });
            }
            Some(Drag::Start { base, grab }) => {
                let (x, y) = view.to_world(pos);
                let scale = f64::from(self.overlay_scale);
                self.start = (base.0 - (x - grab.0) * scale, base.1 - (y - grab.1) * scale);
                self.drag = Some(Drag::Start { base, grab });
            }
            Some(Drag::Pan) => {
                match surface {
                    Surface::Canvas => self.pan += delta,
                    // On screen, this slides the drawing to where the script
                    // will start. Screen positions are fixed.
                    Surface::Overlay { px_per_unit } => {
                        if !self.is_fixed() {
                            self.start.0 += f64::from(delta.x * px_per_unit);
                            self.start.1 += f64::from(delta.y * px_per_unit);
                        }
                    }
                }
                self.drag = Some(Drag::Pan);
            }
            None => {}
        }
    }

    fn finish_drag(&mut self) {
        match self.drag.take() {
            Some(Drag::Stroke { points, .. }) => self.add_stroke(&points),
            Some(Drag::Path { .. }) => {
                // What waited for the release: all that follows from the path.
                self.analyse();
                self.finish_gesture();
            }
            Some(Drag::Event | Drag::Erase { .. }) => self.finish_gesture(),
            Some(Drag::EraseWhole { marked, .. }) => self.erase_completely(&marked),
            Some(Drag::Shape {
                before,
                picked,
                now,
                ..
            }) => {
                // Back to where it began, then the real thing.
                self.recording = before;
                self.selection = picked.clone();
                self.analyse();
                if let Some(series) = &mut self.shapes {
                    series.revision = self.revision;
                    series.left = picked;
                }
                if now != Affine::IDENTITY {
                    if let Err(e) = self.shape(&now, false) {
                        self.error = Some(format!("Not changed: {e}"));
                    }
                }
            }
            Some(Drag::MoveAll { base_start, .. }) => {
                if self.start != base_start && self.offers_pin() {
                    self.note = Some(selection_ops::PINNING_NOTE.into());
                }
            }
            Some(Drag::Pan | Drag::Start { .. } | Drag::Box { .. }) | None => {}
        }
    }

    fn select_box(&mut self, rect: Rect, how: Combine, view: &View) {
        let duration = self.recording.duration_us();
        let near = rect.expand(BOX_SLACK_PX);
        let screen = |p: &PathPoint| view.to_screen(p.x, p.y);
        let boxed = selection::boxed(
            &self.points,
            |p| rect.contains(screen(p)),
            |p| near.contains(screen(p)),
            duration,
        );
        self.combine(boxed, how);
    }

    pub(super) fn combine(&mut self, picked: Selection, how: Combine) {
        self.selection = self.combined(picked, how);
        self.selected = None;
    }

    pub(super) fn combined(&self, picked: Selection, how: Combine) -> Selection {
        let duration = self.recording.duration_us();
        match how {
            Combine::Replace => picked,
            Combine::Add => self.selection.union(&picked, duration),
            Combine::Remove => self.selection.minus(&picked, duration),
        }
    }

    /// Takes the stroke under the pointer. Clicking again takes the next one
    /// lying there, so strokes on top of each other can each be had.
    pub(super) fn select_stroke(&mut self, pos: Pos2, how: Combine, view: &View) {
        let duration = self.recording.duration_us();
        let near = self.segments_near(view, pos, STROKE_GRAB_PX);
        let under: Vec<Range<u64>> = if near.is_empty() {
            Vec::new()
        } else {
            let strokes = self.strokes();
            strokes
                .iter()
                .filter(|r| self.stroke_near(r, &near))
                .cloned()
                .collect()
        };
        if under.is_empty() {
            if how == Combine::Replace {
                self.selection = Selection::default();
            }
            return;
        }
        let now = self.selection.ranges();
        let next = match under.iter().position(|r| now == std::slice::from_ref(r)) {
            Some(i) if how == Combine::Replace => under[(i + 1) % under.len()].clone(),
            _ => under[0].clone(),
        };
        self.combine(Selection::new([next], duration), how);
    }
}
