use super::*;

impl AmendView {
    pub fn select_all(&mut self) {
        self.selection = Selection::all(self.recording.duration_us());
        self.selected = None;
    }

    pub fn has_selection(&self) -> bool {
        !self.selection.is_empty()
    }

    /// Erases what's selected, closing up the time. Unless **After it** is
    /// Follows, what follows travels across the gap.
    pub fn erase_selection(&mut self) {
        if !self.can_edit() || self.selection.is_empty() {
            return;
        }
        self.finish_gesture();
        self.clear_status();
        let join = if self.stays_put && !self.absolute {
            Join::Travel {
                counts_per_sec: follow_core::trace::SAFE_RELATIVE_SPEED / self.play_speed.max(0.01),
            }
        } else {
            Join::Meet
        };
        let gap = if self.ripple { Gap::Close } else { Gap::Leave };
        let edit = match timeops::cut_many(&self.recording, self.selection.ranges(), gap, join) {
            Ok(edit) => edit,
            Err(e) => {
                self.error = Some(format!("Not erased: {e:#}"));
                return;
            }
        };
        let added = edit.recording.duration_us() as i64 - self.recording.duration_us() as i64
            + self
                .selection
                .ranges()
                .iter()
                .map(|r| (r.end - r.start) as i64)
                .sum::<i64>();
        self.apply_edit(edit);
        self.selection = Selection::default();
        if added > 0 {
            self.note = Some(format!(
                "Moving back to where the rest starts adds {:.2} s.",
                added as f64 / 1e6
            ));
        }
    }

    /// Takes an edit that moved times, carrying the arrowheads, the drawn points,
    /// the playhead and the selection with it.
    pub(super) fn apply_edit(&mut self, edit: Edit) {
        if edit.recording == self.recording {
            self.finish_gesture();
            return;
        }
        let base = self.base_now();
        self.apply_edit_from(&base, edit);
    }

    pub(super) fn base_now(&self) -> EditBase {
        EditBase {
            recording: self.recording.clone(),
            points: self.points.clone(),
            place: self.place(Moved::default()),
            selected: self.selected.and_then(|end| self.index_of(end)),
            splits: self.splits.clone(),
        }
    }

    /// Puts back both surfaces' arrowheads as they were on the old drawn points,
    /// and moves them to where those points went.
    pub(super) fn carry_arrows(
        &mut self,
        anchors: &[Vec<f64>; 2],
        (old_points, old_sample): (&[PathPoint], &[usize]),
        (new_points, new_sample): (&[PathPoint], &[usize]),
        carried: &[Option<usize>],
    ) {
        let times = |points: &[PathPoint], sample: &[usize]| -> Vec<u64> {
            sample.iter().map(|&i| points[i].t).collect()
        };
        let (old_times, new_times) = (times(old_points, old_sample), times(new_points, new_sample));
        for (layout, anchors) in [&mut self.canvas_arrows, &mut self.overlay_arrows]
            .into_iter()
            .zip(anchors)
        {
            let layout = layout.get_mut();
            layout.restore(anchors.clone());
            layout.remap(&old_times, &new_times, carried);
        }
    }

    /// Takes an edit made to `base`, which may be further back than what's shown,
    /// as a speed typed again works from the script before the first.
    pub(super) fn apply_edit_from(&mut self, base: &EditBase, edit: Edit) {
        self.finish_gesture();
        let back = self.place(Moved::default());
        let points = path(&edit.recording, self.absolute);
        let (carried, sample) =
            carry_sample(&base.place.sample, &base.points, &points, 0, &edit.map);
        self.carry_arrows(
            &base.place.arrows,
            (&base.points, &base.place.sample),
            (&points, &sample),
            &carried,
        );
        let duration = edit.recording.duration_us();
        self.selection = base.place.selection.map(&edit.map, duration);
        let mut splits: Vec<u64> = base
            .splits
            .iter()
            .map(|&t| edit.map.map_start(t))
            .filter(|&t| 0 < t && t < duration)
            .collect();
        splits.dedup();
        self.splits = splits;
        let previous = std::mem::replace(&mut self.recording, edit.recording);
        self.remember(previous, Some(back));
        self.new_edit();
        self.analyse();
        self.sample = sample;
        self.playhead = edit.map.map_start(base.place.playhead).min(duration);
        self.selected = base
            .selected
            .and_then(|i| edit.map.event(i))
            .and_then(|i| self.end_at(i));
    }

    /// Screen positions can't be drawn where they can't be played.
    pub(super) fn refuse_unplayable_drawing(&mut self) -> bool {
        let refuse = self.absolute && self.points.is_empty() && !self.places_positions;
        if refuse {
            self.error = Some(
                "This system can't play screen positions. To draw, set Mouse to Relative in the Playback tab."
                    .into(),
            );
        }
        refuse
    }

    pub(super) fn add_stroke(&mut self, points: &[(f64, f64)]) {
        if self.refuse_unplayable_drawing() {
            return;
        }
        // On a blank page, the script starts where the first line does, rather
        // than travelling there from an arbitrary point. The editor's view and the
        // overlay both shift to match, so the line stays where it was drawn. A
        // homed script's positions are the screen's, so it isn't shifted.
        let shifted: Vec<(f64, f64)>;
        let mut points = points;
        if !self.is_fixed() && self.recording.events.is_empty() {
            if let Some(&(fx, fy)) = points.first() {
                shifted = points.iter().map(|p| (p.0 - fx, p.1 - fy)).collect();
                points = &shifted;
                if let Some((centre, _)) = &mut self.fit {
                    centre.0 -= fx;
                    centre.1 -= fy;
                }
                // Not while the screen is hidden: that would move it somewhere unseen.
                let monitor_shown = self.show_monitor && self.screens.is_some();
                if self.overlay_shown || monitor_shown {
                    self.start.0 += fx * f64::from(self.overlay_scale);
                    self.start.1 += fy * f64::from(self.overlay_scale);
                }
            }
        }
        let duration = self.recording.duration_us();
        if self.draw_at_playhead && self.playhead < duration && !self.points.is_empty() {
            match follow_core::transform::insert_stroke(
                &self.recording,
                self.absolute,
                self.playhead,
                points,
                self.pen_speed,
                self.pen_button,
                self.stays_put,
            ) {
                Ok(edit) => {
                    let at = self.playhead;
                    self.apply_edit(edit);
                    self.playhead = at;
                }
                Err(e) => self.error = Some(format!("Not drawn: {e:#}")),
            }
            return;
        }
        let next = append_stroke(
            &self.recording,
            self.absolute,
            points,
            self.pen_speed,
            self.pen_button,
        );
        let from = self.points.len().saturating_sub(1);
        let duration = self.recording.duration_us();
        let all_shown = self.bar.shows_all(duration);
        self.apply(next);
        // A new line at the end would otherwise be off the bar.
        if all_shown {
            self.bar.fit(self.recording.duration_us());
        }
        self.playhead = self.recording.duration_us();
        if points.len() >= 2 {
            let added: Vec<(f64, f64, u64)> = self.points[from..]
                .iter()
                .map(|p| (p.x, p.y, p.t))
                .collect();
            for layout in [&mut self.canvas_arrows, &mut self.overlay_arrows] {
                layout.get_mut().adopt(points, &added);
            }
        }
    }

    /// Rubs out whatever the brush passed over from one place to the next, and no
    /// more: a segment that's only partly under it is split at the brush's edge.
    pub(super) fn erase_along(&mut self, brush: Brush, view: &View) {
        let mut changed = false;
        let mut doomed = self.clicks_under(&brush, view);
        if !doomed.is_empty() {
            let duration = self.recording.duration_us();
            doomed.sort_unstable();
            let mut index = 0;
            self.recording.events.retain(|_| {
                index += 1;
                doomed.binary_search(&(index - 1)).is_err()
            });
            if self.recording.duration_us() < duration {
                self.recording.events.push(follow_core::event::TimedEvent {
                    t: duration,
                    event: InputEvent::END_MARKER,
                });
            }
            self.analyse();
            changed = true;
        }
        let brushed = self.brushed(&brush, view);
        if !brushed.is_empty() {
            let (mut splits, mut ranges) = (Vec::new(), Vec::new());
            let mut added = 0;
            for part in &brushed {
                let mut from = part.first + added;
                if let Some(f) = part.enters {
                    splits.push((part.first, f));
                    from += 1;
                    added += 1;
                }
                let to = part.last + 1 + added;
                if let Some(f) = part.leaves {
                    splits.push((part.last, f));
                    added += 1;
                }
                ranges.push((from, to));
            }
            if !splits.is_empty() {
                self.recording = split_segments(&self.recording, self.absolute, &splits);
            }
            self.recording = erase_ranges(&self.recording, self.absolute, &ranges);
            self.analyse();
            changed = true;
        }
        if changed {
            self.selected = None;
        }
    }

    /// The events of clicks and key presses under the brush, which go whole. A
    /// button held along a line doesn't, as that's the line: rubbing makes a new
    /// end to it each time, and touching that would take the rest.
    pub(super) fn clicks_under(&self, brush: &Brush, view: &View) -> Vec<usize> {
        let under = |before: usize| {
            let (x, y) = match self.points.get(before.saturating_sub(1)) {
                Some(q) => (q.x, q.y),
                None => self.unplaced(view),
            };
            brush.covers(view.to_screen(x, y))
        };
        let mut events = Vec::new();
        for p in &self.presses {
            let down = points_before(&self.points, p.down);
            let up =
                p.up.map_or(self.points.len(), |up| points_before(&self.points, up));
            let draws =
                matches!(p.input, Input::Button(_)) && moves_between(&self.points, down, up);
            if !draws && (under(down) || (p.up.is_some() && under(up))) {
                events.push(p.down);
                events.extend(p.up);
            }
        }
        events
    }

    /// The stretches of path under the brush.
    fn brushed(&self, brush: &Brush, view: &View) -> Vec<Brushed> {
        let mut parts = self.brushed_all(brush, view);
        let buttons: Vec<(usize, usize)> = self
            .presses
            .iter()
            .filter(|p| matches!(p.input, Input::Button(_)))
            .map(|p| (p.down, p.up.unwrap_or(usize::MAX)))
            .collect();
        parts.retain(|part| {
            let points = &self.points[part.first..=part.last + 1];
            let draws = points[1..]
                .iter()
                .filter_map(|q| q.event)
                .any(|at| buttons.iter().any(|(down, up)| *down < at && at < *up));
            // Straight travel with the button up is already what erasing leaves.
            draws || !is_straight_travel(points)
        });
        parts
    }

    pub(super) fn brushed_all(&self, brush: &Brush, view: &View) -> Vec<Brushed> {
        // The least that's worth a point of its own, in counts.
        const LEAST: f64 = 2.0;
        let mut parts: Vec<Brushed> = Vec::new();
        let mut open = false;
        for (i, w) in self.points.windows(2).enumerate() {
            let (a, b) = (
                view.to_screen(w[0].x, w[0].y),
                view.to_screen(w[1].x, w[1].y),
            );
            let Some((enter, leave)) = brush.along(a, b) else {
                open = false;
                continue;
            };
            let length = (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
            let whole = enter == 0.0 && leave == 1.0;
            let covered = (leave - enter) * length;
            // Only touching isn't brushing, or repeated frames would creep along.
            if !whole && (covered < LEAST || covered * view.scale < 1.0) {
                open = false;
                continue;
            }
            let enters = (enter * length > LEAST).then_some(enter);
            let leaves = ((1.0 - leave) * length > LEAST).then_some(leave);
            match parts.last_mut() {
                Some(part) if open && enter == 0.0 => {
                    part.last = i;
                    part.leaves = leaves;
                }
                _ => parts.push(Brushed {
                    first: i,
                    last: i,
                    enters,
                    leaves,
                }),
            }
            open = leave == 1.0;
        }
        parts
    }

    pub(super) fn click(&mut self, pos: Pos2, view: &View) {
        match self.tool {
            Tool::Pen if self.can_edit() => {
                // A dot: with a button chosen, that's a click at this spot.
                self.add_stroke(&[view.to_world(pos)]);
                return;
            }
            Tool::Line if self.can_edit() => return,
            Tool::Box if self.can_edit() => {
                let (shift, ctrl) = self.click_keys;
                self.select_stroke(pos, Combine::from_keys(shift, ctrl), view);
                return;
            }
            Tool::ErasePath | Tool::Eraser if self.erases_whole_strokes() => {
                if let Some(r) = self.whole_stroke_at(pos, view) {
                    let duration = self.recording.duration_us();
                    self.erase_completely(&Selection::new(std::iter::once(r), duration));
                }
                return;
            }
            Tool::Eraser if self.can_edit() => {
                self.begin_gesture();
                self.erase_along(Brush::new(pos, pos, self.eraser_size), view);
                self.finish_gesture();
                return;
            }
            _ => {}
        }
        let hit = self
            .path_hit(view, pos)
            .map(|(point, split)| self.time_at_hit(point, split));
        let marker = self.marker_at(view, pos, GRAB_PX);
        match (marker, hit) {
            (None, Some(t)) if self.tool == Tool::Press && self.can_edit() => self.add_press_at(t),
            (None, Some(t)) => {
                self.selected = None;
                self.playhead = t;
            }
            (marker, _) => self.selected = marker.and_then(|index| self.end_at(index)),
        }
        self.reveal_selected();
    }

    pub(super) fn begin_path_drag(
        &mut self,
        point: usize,
        split: Option<f64>,
        view: &View,
        pos: Pos2,
    ) -> Drag {
        self.begin_gesture();
        let (base, point) = match split {
            Some(f) => match split_segment(&self.recording, self.absolute, point, f) {
                Some((next, new_point)) => (next, new_point),
                None => (self.recording.clone(), point),
            },
            None => (self.recording.clone(), point),
        };
        let base_points = path(&base, self.absolute);
        Drag::Path {
            base,
            base_points,
            // A split added a point the shown path hasn't got.
            patched: split.is_none(),
            point,
            grab: view.to_world(pos),
        }
    }
}
