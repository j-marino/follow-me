use super::*;

impl AmendView {
    /// `editable` is false for steps and chains, which are edited elsewhere.
    pub fn new(preset: String, recording: Recording, mode: MouseMode, editable: bool) -> Self {
        let blank = recording.events.is_empty();
        let absolute = plays_absolute(&recording, mode);
        let mut view = AmendView {
            preset,
            saved: recording.clone(),
            recording,
            editable,
            absolute,
            mode,
            saved_mode: mode,
            places_positions: follow_backend::supports_absolute(),
            undo: Vec::new(),
            replaced_at: None,
            redo: Vec::new(),
            points: Vec::new(),
            presses: Vec::new(),
            selected: None,
            selection: Selection::default(),
            stays_put: true,
            click_keys: (false, false),
            bar_keys: (false, false),
            drag_shift: false,
            ripple: true,
            splits: Vec::new(),
            wait_secs: 0.5,
            speeds: None,
            speed_field: 1.0,
            length_field: 0.0,
            fields_for: Selection::default(),
            fill: true,
            shapes: None,
            scale_field: 100.0,
            draw_at_playhead: false,
            keys_elsewhere: false,
            labels: Labels::All,
            was_typing: false,
            alt: false,
            gesture: None,
            retime: None,
            bar: Bar::new(),
            bar_drag: None,
            bar_area: None,
            lanes: Lanes::default(),
            trims: None,
            sample: Vec::new(),
            play_speed: 1.0,
            correction: MouseCorrection::None,
            show_as_played: false,
            as_played: Vec::new(),
            playhead: 0,
            playing: false,
            speed: 1.0,
            last_frame: None,
            reach: 25,
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit: None,
            drag: None,
            tool: if blank { Tool::Pen } else { Tool::Select },
            pen_button: Some(MouseButton::Left),
            pen_speed: 500.0,
            show_arrows: true,
            canvas_arrows: RefCell::default(),
            overlay_arrows: RefCell::default(),
            revision: 0,
            caches: cache::Caches::default(),
            overlay_shown: false,
            paused: false,
            eraser_size: 24.0,
            hover: None,
            locked: false,
            start: (0.0, 0.0),
            screens: None,
            show_monitor: true,
            on_screen_choice: None,
            fit_to: FitTo::Opened,
            overlay_scale: 1.0,
            new_input: Input::Key(Key::from_name("KeyE").expect("KeyE is in the key table")),
            error: None,
            note: None,
        };
        view.analyse();
        view
    }

    pub fn is_dirty(&self) -> bool {
        !self.same_as_saved() || self.mode != self.saved_mode
    }

    /// After the changes were written to disk, with [`Self::mode`].
    pub fn mark_saved(&mut self) {
        self.saved = self.recording.clone();
        self.caches.saved_changed();
        self.saved_mode = self.mode;
    }

    /// The mouse mode to save with the recording.
    pub fn mode(&self) -> MouseMode {
        self.mode
    }

    pub fn renamed(&mut self, name: &str) {
        self.preset = name.to_string();
    }

    /// Shows a recording made while there were unsaved edits, which Undo brings
    /// back. Without this, the next Save would write them over it.
    pub fn take_new_recording(&mut self, recording: Recording, mode: MouseMode) {
        self.drag = None;
        self.selected = None;
        self.saved = recording.clone();
        self.caches.saved_changed();
        self.saved_mode = mode;
        self.apply_with_mode(recording, mode);
        self.replaced_at = Some(self.undo.len());
        self.show_afresh();
        self.canvas_arrows = RefCell::default();
        self.overlay_arrows = RefCell::default();
    }

    pub fn revert(&mut self) {
        self.apply_with_mode(self.saved.clone(), self.saved_mode);
    }

    /// Follows a change of Mouse mode in the Playback tab.
    pub fn set_mode(&mut self, mode: MouseMode) {
        if mode == self.saved_mode {
            return;
        }
        self.saved_mode = mode;
        if mode == self.mode {
            return;
        }
        self.finish_gesture();
        self.drag = None;
        self.mode = mode;
        self.analyse();
    }

    pub(super) fn analyse(&mut self) {
        // Undo can bring back, or take away, the positions that would play.
        let absolute = plays_absolute(&self.recording, self.mode);
        if absolute != self.absolute {
            self.absolute = absolute;
            self.fit = None;
            self.canvas_arrows = RefCell::default();
            self.overlay_arrows = RefCell::default();
        }
        self.revision += 1;
        self.points = path(&self.recording, self.absolute);
        self.sample = sampled(self.points.len());
        self.presses = presses(&self.recording);
        let end = self.points.last().map(|p| p.t);
        for layout in [&mut self.canvas_arrows, &mut self.overlay_arrows] {
            layout.get_mut().forget_beyond(end, self.points.len());
        }
        self.lanes = Lanes::new(&self.recording, &self.points, &self.presses);
        self.bar.begin(self.recording.duration_us());
        self.work_out_as_played();
        if self
            .selected
            .is_some_and(|end| self.index_of(end).is_none())
        {
            self.selected = None;
        }
        self.playhead = self.playhead.min(self.recording.duration_us());
        self.selection = self.selection.within(self.recording.duration_us());
        let duration = self.recording.duration_us();
        self.splits.retain(|&t| t < duration);
    }

    fn apply_with_mode(&mut self, next: Recording, mode: MouseMode) {
        if mode == self.mode {
            self.apply(next);
            return;
        }
        self.finish_gesture();
        let old = std::mem::replace(&mut self.recording, next);
        self.remember(old, None);
        self.undo_mode(mode);
        self.new_edit();
        self.analyse();
    }

    /// Changes the mode, with the way back in the undo just remembered.
    pub(super) fn undo_mode(&mut self, mode: MouseMode) {
        let old = std::mem::replace(&mut self.mode, mode);
        if let Some(past) = self.undo.last_mut() {
            past.mode = Some(old);
        }
        // Its coordinates change between the path's own and the screen's.
        self.fit_view(self.fit_to);
    }

    pub(super) fn apply(&mut self, next: Recording) {
        self.finish_gesture();
        if next == self.recording {
            return;
        }
        let old = std::mem::replace(&mut self.recording, next);
        self.remember(old, None);
        self.new_edit();
        self.analyse();
    }

    pub(super) fn begin_gesture(&mut self) {
        self.finish_gesture();
        self.gesture = Some(self.recording.clone());
    }

    pub(super) fn finish_gesture(&mut self) {
        self.retime = None;
        let Some(base) = self.gesture.take() else {
            return;
        };
        if base != self.recording {
            self.remember(base, None);
            self.new_edit();
        }
    }

    pub(super) fn end_at(&self, index: usize) -> Option<PressEnd> {
        let p = self
            .presses
            .iter()
            .find(|p| p.down == index || p.up == Some(index))?;
        let same = || self.presses.iter().filter(|q| q.input == p.input);
        Some(PressEnd {
            input: p.input,
            nth: same().take_while(|q| q.down < p.down).count(),
            down: p.down == index,
            of: same().count(),
        })
    }

    pub(super) fn index_of(&self, end: PressEnd) -> Option<usize> {
        let same = || self.presses.iter().filter(|q| q.input == end.input);
        if same().count() != end.of {
            return None;
        }
        let press = same().nth(end.nth)?;
        if end.down {
            Some(press.down)
        } else {
            press.up
        }
    }

    pub(super) fn begin_retime(&mut self, end: PressEnd) {
        self.begin_gesture();
        if let Some(index) = self.index_of(end) {
            self.selected = Some(end);
            self.retime = Some(Retime { end, index });
        }
    }

    pub(super) fn retime_to(&mut self, t: u64) {
        let (Some(retime), Some(base)) = (&self.retime, &self.gesture) else {
            return;
        };
        let (next, at) = move_event(base, retime.index, t);
        self.playhead = next.events[at].t;
        self.selected = Some(retime.end);
        if next != self.recording {
            self.recording = next;
            self.analyse();
        }
    }

    /// Puts `old` in Undo, as the way back from what's shown now.
    pub(super) fn remember(&mut self, old: Recording, place: Option<Place>) {
        self.undo.push(Past {
            slice: Slice::back_to(&old, &self.recording),
            place,
            mode: None,
        });
    }

    /// Tidies the history after something was added to it.
    pub(super) fn new_edit(&mut self) {
        self.replaced_at = self.replaced_at.filter(|at| *at < self.undo.len());
        self.redo.clear();
        let mut bytes: usize = self.undo.iter().map(Past::bytes).sum();
        while self.undo.len() > 1 && (self.undo.len() > MAX_UNDO || bytes > MAX_UNDO_BYTES) {
            bytes -= self.undo.remove(0).bytes();
            self.replaced_at = self.replaced_at.and_then(|at| at.checked_sub(1));
        }
    }

    /// Ends a drag that's changing the script, as Undo or Redo mid-drag does.
    fn end_editing_drag(&mut self) {
        match self.drag {
            Some(Drag::Path { .. }) => {
                self.drag = None;
                self.analyse();
            }
            Some(Drag::Event | Drag::Erase { .. }) => self.drag = None,
            _ => {}
        }
        self.finish_gesture();
    }

    fn show_afresh(&mut self) {
        self.fit_view(FitTo::Opened);
        self.bar.fit(self.recording.duration_us());
        self.playhead = 0;
        self.playing = false;
    }

    pub(super) fn clear_status(&mut self) {
        self.error = None;
        self.note = None;
    }

    /// A change still under way, such as a time being typed, can be undone too.
    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.gesture.as_ref().is_some_and(|g| *g != self.recording)
    }

    pub fn undo(&mut self) {
        self.end_editing_drag();
        // What they said was about the change being undone.
        self.clear_status();
        if let Some(previous) = self.undo.pop() {
            let now = self.go_to(previous);
            self.redo.push(now);
            if self.replaced_at == Some(self.undo.len() + 1) {
                self.show_afresh();
            }
        }
    }

    pub fn redo(&mut self) {
        self.end_editing_drag();
        self.clear_status();
        if let Some(next) = self.redo.pop() {
            let now = self.go_to(next);
            self.undo.push(now);
            if self.replaced_at == Some(self.undo.len()) {
                self.show_afresh();
            }
        }
    }

    /// Goes to a script in the history, returning the way back.
    fn go_to(&mut self, past: Past) -> Past {
        let back = past
            .place
            .as_ref()
            .map(|place| self.place(place.moved.back()));
        let restored = past.slice.restore(&self.recording);
        let recording = std::mem::replace(&mut self.recording, restored);
        let mode = past
            .mode
            .map(|mode| std::mem::replace(&mut self.mode, mode));
        if mode.is_some() {
            self.fit_view(self.fit_to);
        }
        if let Some(place) = past.place {
            let [canvas, overlay] = place.arrows;
            self.canvas_arrows.get_mut().restore(canvas);
            self.overlay_arrows.get_mut().restore(overlay);
            self.analyse();
            self.sample = place.sample;
            self.selected = place.selected;
            self.selection = place.selection;
            self.playhead = place.playhead.min(self.recording.duration_us());
            self.splits = place.splits;
            self.move_with(place.moved);
        } else {
            self.analyse();
        }
        Past {
            slice: Slice::back_to(&recording, &self.recording),
            place: back,
            mode,
        }
    }

    /// What putting this moment back needs.
    pub(super) fn place(&self, moved: Moved) -> Place {
        Place {
            arrows: [
                self.canvas_arrows.borrow().anchors(),
                self.overlay_arrows.borrow().anchors(),
            ],
            sample: self.sample.clone(),
            selected: self.selected,
            selection: self.selection.clone(),
            playhead: self.playhead,
            moved,
            splits: self.splits.clone(),
        }
    }

    /// Keeps what's shown still when the script's start moves under it.
    fn move_with(&mut self, moved: Moved) {
        self.bar.shift(moved.t);
        if let Some((centre, _)) = &mut self.fit {
            centre.0 += moved.x;
            centre.1 += moved.y;
        }
        let scale = f64::from(self.overlay_scale);
        self.start.0 -= moved.x * scale;
        self.start.1 -= moved.y * scale;
    }

    pub(super) fn series(&self) -> Option<&TrimSeries> {
        self.trims
            .as_ref()
            .filter(|series| series.revision == self.revision)
    }

    pub(super) fn trim_join(&self, recording: &Recording) -> Join {
        Join::for_trim(recording, self.mode, self.play_speed)
    }

    /// Keeps `kept` of what's shown, which can reach back out into what the
    /// trims before took away.
    pub(super) fn trim_to(&mut self, kept: Range<i64>) {
        let duration = self.recording.duration_us();
        if !self.can_edit() || kept == (0..duration as i64) {
            return;
        }
        self.finish_gesture();
        self.clear_status();
        let series = match self.trims.take().filter(|s| s.revision == self.revision) {
            Some(series) => series,
            None => {
                let now = self.place(Moved::default());
                TrimSeries {
                    base: self.recording.clone(),
                    kept: 0..duration,
                    lead: 0,
                    arrows: now.arrows,
                    sample: now.sample,
                    selected: self.selected.and_then(|end| self.index_of(end)),
                    revision: self.revision,
                }
            }
        };
        let base_duration = series.base.duration_us();
        let whole = series.kept == (0..base_duration);
        let from = if kept.start == 0 {
            series.kept.start
        } else {
            series.base_time(kept.start)
        };
        let until = if kept.end == duration as i64 {
            series.kept.end
        } else if whole {
            kept.end.max(0) as u64
        } else {
            series.base_time(kept.end)
        };
        let edit = match timeops::trim(&series.base, &(from..until), self.trim_join(&series.base)) {
            Ok(edit) => edit,
            Err(e) => {
                self.error = Some(format!("Not trimmed: {e:#}"));
                self.trims = Some(series);
                return;
            }
        };
        if edit.recording == self.recording {
            self.trims = Some(series);
            return;
        }

        let lead = edit.map.lead();
        let base_points = path(&series.base, self.absolute);
        let starts_at = |start: u64| -> (f64, f64) {
            if self.is_fixed() {
                return (0.0, 0.0);
            }
            let before = base_points.partition_point(|p| p.event.is_none() || p.t < start);
            base_points
                .get(before.saturating_sub(1))
                .map_or((0.0, 0.0), |p| (p.x, p.y))
        };
        let (was, now) = (starts_at(series.kept.start), starts_at(from));
        let moved = Moved {
            t: (series.kept.start as i64 - series.lead as i64) - (from as i64 - lead as i64),
            x: was.0 - now.0,
            y: was.1 - now.1,
        };
        let back = self.place(moved.back());
        let playhead = series.base_time(self.playhead as i64);

        let points = path(&edit.recording, self.absolute);
        let drawn = with_cuts(&series.sample, &base_points, &(from as i64..until as i64));
        let (carried, sample) = carry_sample(&drawn, &base_points, &points, from, &edit.map);
        self.carry_arrows(
            &series.arrows,
            (&base_points, &drawn),
            (&points, &sample),
            &carried,
        );

        let previous = std::mem::replace(&mut self.recording, edit.recording);
        self.remember(previous, Some(back));
        self.new_edit();
        self.analyse();
        self.sample = sample;
        self.move_with(moved);
        self.playhead = edit
            .map
            .map_start(playhead)
            .min(self.recording.duration_us());
        self.selected = series
            .selected
            .and_then(|base| edit.map.event(base))
            .and_then(|index| self.end_at(index));
        if lead > series.lead {
            self.note = Some(format!(
                "It first travels from the corner to where it starts, which adds {:.2} s.",
                seconds(lead)
            ));
        }
        self.trims = Some(TrimSeries {
            kept: from..until,
            lead,
            revision: self.revision,
            ..series
        });
    }

    /// The start or end of the trim at the playhead.
    pub(super) fn trim_at_playhead(&mut self, side: Side) {
        let (t, end) = (self.playhead as i64, self.recording.duration_us() as i64);
        let kept = match side {
            Side::Start => t..end,
            Side::End => 0..t,
        };
        if kept.end - kept.start < SHORTEST_US {
            self.error = Some("That would leave nothing, so it wasn't trimmed.".into());
        } else {
            self.trim_to(kept);
        }
    }

    pub fn set_playback(&mut self, speed: f64, correction: MouseCorrection) {
        self.play_speed = speed;
        if correction != self.correction {
            self.correction = correction;
            self.work_out_as_played();
        }
    }

    pub(super) fn work_out_as_played(&mut self) {
        self.as_played.clear();
        // Steps and chains are shown as they play already.
        if !self.show_as_played || !self.editable || self.correction == MouseCorrection::None {
            return;
        }
        let played = path(&correct(&self.recording, self.correction), self.absolute);
        let kept = sampled(played.len());
        self.as_played = kept
            .into_iter()
            .map(|i| (played[i].x, played[i].y))
            .collect();
    }

    pub fn advance_playback(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.playing {
            if let Some(last) = self.last_frame {
                let step = now.duration_since(last).as_secs_f64() * f64::from(self.speed);
                self.playhead += (step * 1e6) as u64;
            }
            let end = self.recording.duration_us();
            if self.playhead >= end {
                self.playhead = end;
                self.playing = false;
            }
            self.bar.follow(self.playhead);
            ctx.request_repaint();
        }
        self.last_frame = Some(now);
    }

    /// Whether this is showing exactly `recording`, with no edits.
    pub fn matches(&self, recording: &Recording) -> bool {
        self.saved == *recording
    }

    pub fn current(&self) -> &Recording {
        &self.recording
    }

    pub fn set_screens(&mut self, screens: Screens) {
        self.screens = Some(screens);
    }

    pub fn start(&self) -> (f64, f64) {
        self.start
    }

    pub fn set_start(&mut self, start: (f64, f64)) {
        self.start = start;
    }

    pub(super) fn borders(&self) -> Vec<Border> {
        let Some(screens) = self.screens.as_ref().filter(|_| self.show_monitor) else {
            return Vec::new();
        };
        screens.borders(if self.absolute {
            Placed::Absolute
        } else if self.is_fixed() {
            Placed::Homed
        } else {
            Placed::Relative {
                start: self.start,
                scale: f64::from(self.overlay_scale),
            }
        })
    }

    /// The cross, where it can be dragged to say where the script starts.
    pub(super) fn cross_at(&self, view: &View, pos: Pos2) -> bool {
        if view.on_overlay || self.is_fixed() || self.tool != Tool::Select {
            return false;
        }
        self.borders().first().is_some_and(|border| {
            let (x, y) = border.centre();
            (view.to_screen(x, y) - pos).length() <= monitor::CROSS_PX
        })
    }

    /// Where a click is shown in a script with no positions, which clicks
    /// wherever the pointer is.
    pub(super) fn unplaced(&self, view: &View) -> (f64, f64) {
        if view.on_overlay {
            return view.to_world(view.visible.center());
        }
        self.borders()
            .first()
            .map_or((0.0, 0.0), |border| border.centre())
    }

    pub(super) fn fit_view(&mut self, to: FitTo) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
        self.fit = None;
        self.fit_to = to;
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
    }

    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
    }

    /// Where the On screen choice was last drawn, if it was.
    pub fn take_on_screen_choice(&mut self) -> Option<Rect> {
        self.on_screen_choice.take()
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn can_edit(&self) -> bool {
        self.editable && !self.locked
    }

    pub fn has_motion(&self) -> bool {
        self.points.len() >= 2
    }

    pub(super) fn add_press_at(&mut self, t: u64) {
        match add_press(&self.recording, self.new_input, t, DEFAULT_HOLD_US) {
            Ok(next) => {
                self.error = None;
                self.apply(next);
                self.playhead = t;
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    pub fn remove_jitter(&mut self, strength: Smoothing) {
        if !self.has_motion() {
            self.note = Some("This script has no mouse movement to smooth.".into());
            return;
        }
        let next = remove_jitter(&self.recording, self.absolute, strength);
        self.note = Some(if next == self.recording {
            "There was no jitter to remove.".into()
        } else {
            "Jitter removed. Save to keep it, or Undo.".into()
        });
        self.apply(next);
    }
}
