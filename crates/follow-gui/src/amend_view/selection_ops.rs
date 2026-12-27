use super::*;

/// Said when all of a relative script is moved, which only moves where it's shown.
pub(super) const PINNING_NOTE: &str = "It's shown here, but still plays from wherever the pointer is. Pin to screen makes it play here.";

impl AmendView {
    pub fn is_fixed(&self) -> bool {
        self.absolute || (self.recording.header.homed && self.mode == MouseMode::Absolute)
    }

    pub(super) fn selected_press(&self) -> Option<(Input, usize)> {
        let end = self.selected?;
        self.index_of(end).map(|_| (end.input, end.nth))
    }

    pub(super) fn press_end(&self, row: usize, nth: usize, down: bool) -> Option<PressEnd> {
        let row = self.lanes.rows.get(row)?;
        Some(PressEnd {
            input: row.input,
            nth,
            down,
            of: row.presses.len(),
        })
    }

    pub(super) fn reveal_selected(&mut self) {
        let Some(end) = self.selected else { return };
        if let Some(row) = self.lanes.rows.iter().position(|r| r.input == end.input) {
            self.bar.reveal_row(row);
        }
    }

    /// What's selected, including a range being dragged out on the bar.
    pub(super) fn shown_selection(&self) -> Cow<'_, Selection> {
        match &self.bar_drag {
            Some(BarDrag::Stretch { end }) => {
                let start = self.selection.ranges().first().map_or(0, |r| r.start);
                Cow::Owned(Selection::new(std::iter::once(start..*end), u64::MAX))
            }
            Some(BarDrag::Range { from, to, how }) => {
                Cow::Owned(self.combined(self.range_of(*from, *to), *how))
            }
            _ => Cow::Borrowed(&self.selection),
        }
    }

    pub(super) fn range_of(&self, from: u64, to: u64) -> Selection {
        let duration = self.recording.duration_us();
        Selection::new(std::iter::once(from.min(to)..from.max(to)), duration)
    }

    /// The end of a single selected stretch, if it's under `x`.
    pub(super) fn stretch_end_at(&self, g: &bar::Geometry, x: f32) -> Option<u64> {
        let [range] = self.selection.ranges() else {
            return None;
        };
        ((self.bar.x_at(g, range.end as i64) - x).abs() <= 6.0).then_some(range.end)
    }

    /// The clip between splits around `t`, or the whole script without any.
    pub(super) fn clip_at(&self, t: u64) -> Range<u64> {
        let duration = self.recording.duration_us();
        let after = self.splits.partition_point(|&s| s <= t);
        let from = after.checked_sub(1).map_or(0, |i| self.splits[i]);
        let to = self.splits.get(after).copied().unwrap_or(duration);
        from..to
    }

    pub(super) fn split_at_playhead(&mut self) {
        let t = self.playhead;
        if t == 0 || t >= self.recording.duration_us() {
            return;
        }
        if let Err(i) = self.splits.binary_search(&t) {
            self.splits.insert(i, t);
            self.note = Some("Split: click between splits on the bar to choose a clip.".into());
        }
    }

    /// Changes the speed of what's selected, as part of a [`SpeedSeries`].
    pub fn set_speed(&mut self, factor: f64) {
        if !self.can_edit() {
            return;
        }
        if !(MIN_SPEED..=MAX_SPEED).contains(&factor) || !factor.is_finite() {
            self.error = Some(format!("Speed must be from {MIN_SPEED}x to {MAX_SPEED}x."));
            return;
        }
        let series = match self.speeds.take().filter(|s| self.continues(s)) {
            Some(series) => series,
            None if self.selection.is_empty() => return,
            None => SpeedSeries {
                base: self.base_now(),
                factor: 1.0,
                revision: self.revision,
                left: self.selection.clone(),
            },
        };
        let base = &series.base;
        let ranges = base.place.selection.ranges().to_vec();
        let subdivide = if self.fill && factor < 1.0 {
            Subdivide::Fill
        } else {
            Subdivide::None
        };
        let done =
            speed_changes(&base.recording, &ranges, factor, self.ripple).and_then(|changes| {
                let edit = timeops::retime_many(&base.recording, &changes, subdivide)?;
                Ok((changes, edit))
            });
        let (changes, edit) = match done {
            Ok(done) => done,
            Err(e) => {
                self.error = Some(format!("Speed not changed: {e:#}"));
                self.speed_field = series.factor;
                self.speeds = Some(series);
                return;
            }
        };
        self.clear_status();
        if edit.recording != self.recording {
            self.apply_edit_from(&series.base, edit);
        }
        self.note = self.speed_warning(&series.base, &changes, factor);
        self.speed_field = factor;
        self.speeds = Some(SpeedSeries {
            factor,
            revision: self.revision,
            left: self.selection.clone(),
            ..series
        });
    }

    /// The selection's frame on screen, around its points.
    pub(super) fn selection_frame(&self, view: &View) -> Option<Rect> {
        let (lo, hi) = self.selection_bounds()?;
        let (a, b) = (view.to_screen(lo.0, lo.1), view.to_screen(hi.0, hi.1));
        Some(Rect::from_two_pos(a, b).expand(8.0))
    }

    pub(super) fn handles(frame: Rect) -> Vec<(Grip, Pos2)> {
        let mut out = Vec::new();
        for sx in [-1i8, 0, 1] {
            for sy in [-1i8, 0, 1] {
                if (sx, sy) == (0, 0) {
                    continue;
                }
                let x = match sx {
                    -1 => frame.left(),
                    0 => frame.center().x,
                    _ => frame.right(),
                };
                let y = match sy {
                    -1 => frame.top(),
                    0 => frame.center().y,
                    _ => frame.bottom(),
                };
                out.push((Grip::Handle(sx, sy), Pos2::new(x, y)));
            }
        }
        out.push((
            Grip::Turn,
            Pos2::new(frame.center().x, frame.top() - KNOB_PX),
        ));
        out
    }

    /// Which part of the selection's frame is under the pointer, if the tool
    /// can use it.
    pub(super) fn grip_at(&self, view: &View, pos: Pos2) -> Option<Grip> {
        if !matches!(self.tool, Tool::Select | Tool::Box) || !self.can_edit() {
            return None;
        }
        let frame = self.selection_frame(view)?;
        let near = Self::handles(frame)
            .into_iter()
            .filter(|(_, at)| (*at - pos).length() <= HANDLE_PX + 2.0)
            .min_by(|a, b| (a.1 - pos).length().total_cmp(&(b.1 - pos).length()));
        if let Some((grip, _)) = near {
            return Some(grip);
        }
        (self.tool == Tool::Box && frame.contains(pos)).then_some(Grip::Inside)
    }

    /// Whether a relative script's whole start is selected, which can't move.
    pub(super) fn holds_start(&self) -> bool {
        !self.absolute
            && self.points.first().is_some_and(|p| {
                p.event.is_none() && self.selection.contains(p.t, self.recording.duration_us())
            })
    }

    /// The map a drag on the frame makes, in path coordinates.
    pub(super) fn gesture(
        &self,
        view: &View,
        grip: Grip,
        grab: Pos2,
        frame: Rect,
        pos: Pos2,
        shift: bool,
    ) -> Affine {
        let world = |p: Pos2| view.to_world(p);
        let (gx, gy) = world(grab);
        let (px, py) = world(pos);
        let (lo, hi) = (world(frame.shrink(8.0).min), world(frame.shrink(8.0).max));
        let centre = ((lo.0 + hi.0) / 2.0, (lo.1 + hi.1) / 2.0);
        match grip {
            Grip::Inside => Affine::translate((px - gx).round(), (py - gy).round()),
            Grip::Turn => {
                let pivot = if self.holds_start() {
                    (0.0, 0.0)
                } else {
                    centre
                };
                let angle = |x: f64, y: f64| (y - pivot.1).atan2(x - pivot.0).to_degrees();
                let mut degrees = angle(px, py) - angle(gx, gy);
                if shift {
                    degrees = (degrees / 15.0).round() * 15.0;
                }
                Affine::rotate(degrees, (pivot.0.round(), pivot.1.round()))
            }
            Grip::Handle(sx, sy) => {
                // From the opposite side, or the start where it can't move.
                let far = |s: i8, lo: f64, hi: f64, mid: f64| match s {
                    -1 => hi,
                    1 => lo,
                    _ => mid,
                };
                let pivot = if self.holds_start() {
                    (0.0, 0.0)
                } else {
                    (far(sx, lo.0, hi.0, centre.0), far(sy, lo.1, hi.1, centre.1))
                };
                let factor = |s: i8, p: f64, g: f64, pivot: f64| {
                    if s == 0 || (g - pivot).abs() < 1e-9 {
                        1.0
                    } else {
                        ((p - pivot) / (g - pivot)).clamp(-20.0, 20.0)
                    }
                };
                let (mut fx, mut fy) = (factor(sx, px, gx, pivot.0), factor(sy, py, gy, pivot.1));
                // Corners keep proportions unless Shift frees them.
                if sx != 0 && sy != 0 && !shift {
                    let f = if (fx.abs() - 1.0).abs() > (fy.abs() - 1.0).abs() {
                        fx
                    } else {
                        fy
                    };
                    (fx, fy) = (f, f);
                }
                let limit = |f: f64| {
                    if f.abs() < 0.05 {
                        0.05f64.copysign(f)
                    } else {
                        f
                    }
                };
                Affine::scale(limit(fx), limit(fy), (pivot.0.round(), pivot.1.round()))
            }
        }
    }

    /// Applies `step` after the row of moves and resizes so far. `preview` skips
    /// slowing joins, which changes times, so a drag can show it as it goes.
    pub(super) fn shape(&mut self, step: &Affine, preview: bool) -> Result<Affine, String> {
        if !self.can_edit() || self.selection.is_empty() {
            return Err("select part of the script first".into());
        }
        let series = match self
            .shapes
            .take()
            .filter(|s| s.revision == self.revision && s.left == self.selection)
        {
            Some(series) => series,
            None => ShapeSeries {
                base: self.base_now(),
                total: Affine::IDENTITY,
                revision: self.revision,
                left: self.selection.clone(),
            },
        };
        let total = series.total.then(step);
        let done = transform::transform(
            &series.base.recording,
            self.absolute,
            &series.base.place.selection,
            &total,
            !self.stays_put,
            !preview,
            self.play_speed,
        );
        let done = match done {
            Ok(done) => done,
            Err(e) => {
                self.shapes = Some(series);
                return Err(format!("{e:#}"));
            }
        };
        let moved = moved_selection(&series.base, &done.edit);
        if preview {
            self.recording = done.edit.recording;
            self.selection = moved;
            self.analyse();
            self.shapes = Some(ShapeSeries {
                revision: self.revision,
                left: self.selection.clone(),
                ..series
            });
        } else {
            self.apply_edit_from(&series.base, done.edit);
            self.selection = moved;
            self.note = (done.slowed_us > 0).then(|| {
                format!(
                    "The moves to and from it were slowed so the pointer keeps up, which adds {:.2} s.",
                    seconds(done.slowed_us)
                )
            });
            self.shapes = Some(ShapeSeries {
                total,
                revision: self.revision,
                left: self.selection.clone(),
                ..series
            });
        }
        Ok(total)
    }

    /// A move, flip, turn or resize from the Shape menu or the arrow keys.
    pub fn shape_by(&mut self, step: Affine) {
        self.finish_gesture();
        if self.holds_start() && step.is_translation() {
            // A relative script has no position: what moves is where it's assumed to start.
            let scale = f64::from(self.overlay_scale);
            self.start.0 += step.tx * scale;
            self.start.1 += step.ty * scale;
            self.note = Some(if self.offers_pin() {
                PINNING_NOTE.into()
            } else {
                "A relative script plays from wherever the pointer is, so moving all of it moves where it's shown to start.".into()
            });
            return;
        }
        match self.shape(&step, false) {
            Ok(_) => self.error = None,
            Err(e) => self.error = Some(format!("Not changed: {e}")),
        }
    }

    /// Whether Pin to screen is worth offering: a relative script that could be.
    pub(super) fn offers_pin(&self) -> bool {
        self.editable && !self.is_fixed() && !self.recording.events.is_empty()
    }

    fn why_not_pin(&self) -> Option<&'static str> {
        if !self.editable {
            return Some(
                "math steps and chains play as they're written. Convert steps to a drawing first, or pin each part of a chain.",
            );
        }
        if self.locked || self.paused {
            return Some("editing is off just now.");
        }
        if self.is_fixed() {
            return Some("it already plays at screen positions.");
        }
        if self.recording.events.is_empty() {
            return Some("there's nothing to pin yet.");
        }
        if self.correction != MouseCorrection::None {
            return Some("Mouse correction would change its movement. Set it to None in the Playback tab first.");
        }
        if self.screens.is_none() {
            return Some("where the monitors are isn't known.");
        }
        None
    }

    /// Makes a relative script play where it's shown, rather than from wherever
    /// the pointer is: screen positions where they can be played, or a homed
    /// script that starts from the corner where they can't.
    pub fn pin_to_screen(&mut self) {
        self.finish_gesture();
        self.clear_status();
        if let Some(why) = self.why_not_pin() {
            self.error = Some(format!("Not pinned: {why}"));
            return;
        }
        let Some(screens) = &self.screens else { return };
        let at = screens.start_on_desktop(self.start);
        let desktop = screens.desktop;
        let on_screen = screens
            .areas
            .iter()
            .chain([&screens.real_monitor])
            .any(|a| {
                let inside = |v: f64, from: i32, size: i32| {
                    f64::from(from) <= v && v < f64::from(from) + f64::from(size)
                };
                inside(at.0, a.x, a.width) && inside(at.1, a.y, a.height)
            });
        if !on_screen {
            self.error =
                Some("Not pinned: it starts off the screen. Move it onto a monitor first.".into());
            return;
        }
        let how = if self.places_positions {
            timeops::Pin::Absolute
        } else {
            timeops::Pin::Homed {
                corner: (desktop.x, desktop.y),
                counts_per_sec: follow_core::trace::SAFE_RELATIVE_SPEED / self.play_speed.max(0.01),
            }
        };
        // Where the overlay draws each count, which assumes a count moves the
        // pointer one pixel.
        let scale = f64::from(self.overlay_scale);
        let edit = match timeops::pin(&self.recording, at, scale, how) {
            Ok(edit) => edit,
            Err(e) => {
                self.error = Some(format!("Not pinned: {e:#}"));
                return;
            }
        };
        let lead = edit.map.lead();
        let base = self.base_now();
        self.apply_edit_from(&base, edit);
        self.undo_mode(MouseMode::Absolute);
        self.analyse();
        self.note = Some(if lead > 0 {
            format!(
                "Pinned. Each time it plays, it starts at the screen's top-left corner and travels here first, which adds {:.2} s. Save to play it.",
                seconds(lead)
            )
        } else {
            "Pinned: it now plays at these screen positions. Save to play it.".into()
        });
    }

    /// The middle of the selection, in path coordinates, which flips and turns
    /// go about; a relative script's start where it's selected.
    pub(super) fn shape_pivot(&self) -> (f64, f64) {
        if self.holds_start() {
            return (0.0, 0.0);
        }
        self.selection_bounds().map_or((0.0, 0.0), |(lo, hi)| {
            (((lo.0 + hi.0) / 2.0).round(), ((lo.1 + hi.1) / 2.0).round())
        })
    }

    /// The stroke under the pointer, which the canvas brings forward, while
    /// nothing's being dragged and the tool works on lines.
    pub(super) fn focused_stroke(&self, view: &View) -> Option<Range<u64>> {
        if self.drag.is_some() || self.playing || view.on_overlay {
            return None;
        }
        let pos = self.hover?;
        let (point, split) = self.path_hit(view, pos)?;
        let t = self.time_at_hit(point, split);
        self.strokes()
            .iter()
            .find(|r| r.start <= t && t <= r.end)
            .cloned()
    }

    /// Whether a series of speeds is still on what's shown and selected.
    fn continues(&self, series: &SpeedSeries) -> bool {
        series.revision == self.revision && series.left == self.selection
    }

    /// The speed of what's selected against what it was before this series.
    pub(super) fn current_speed(&self) -> f64 {
        self.speeds
            .as_ref()
            .filter(|s| self.continues(s))
            .map_or(1.0, |s| s.factor)
    }

    /// Says if a change of speed made movement fast enough for the system to
    /// accelerate it, or a press too short for games to notice.
    fn speed_warning(
        &self,
        base: &EditBase,
        changes: &[(Range<u64>, u64)],
        factor: f64,
    ) -> Option<String> {
        let mut notes = Vec::new();
        if !self.absolute && factor > 1.0 {
            let limit = follow_core::trace::SAFE_RELATIVE_SPEED / self.play_speed.max(0.01);
            let mut at = 0i64;
            let mut safest = f64::INFINITY;
            for (range, len) in changes {
                let was = timeops::fastest_motion(&base.recording, range);
                let start = (range.start as i64 + at) as u64;
                let now = timeops::fastest_motion(&self.recording, &(start..start + len));
                if now > limit && was <= limit {
                    safest = safest.min(factor * limit / now);
                }
                at += *len as i64 - (range.end - range.start) as i64;
            }
            if safest.is_finite() {
                notes.push(format!(
                    "This moves the mouse faster than about {limit:.0} counts a second, which the system may speed up further. {safest:.2}x is the fastest that's safe."
                ));
            }
        }
        let selection = &self.selection;
        let duration = self.recording.duration_us();
        let short = self.presses.iter().any(|p| {
            p.up.is_some()
                && p.up_t - p.down_t < SHORTEST_PRESS_US
                && selection.contains(p.down_t, duration)
        });
        if short && factor > 1.0 {
            notes.push("A press is now under 16 ms, which some games miss.".into());
        }
        (!notes.is_empty()).then(|| notes.join(" "))
    }

    pub(super) fn insert_wait(&mut self) {
        if !self.can_edit() {
            return;
        }
        let len = (self.wait_secs * 1e6).round().max(1.0) as u64;
        match timeops::insert_time(&self.recording, timeops::At::Before(self.playhead), len) {
            Ok(edit) => {
                self.error = None;
                self.apply_edit(edit);
            }
            Err(e) => self.error = Some(format!("No wait added: {e:#}")),
        }
    }
}
