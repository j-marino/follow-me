use super::*;

impl AmendView {
    pub(super) fn layout(&self, view: &View) -> &RefCell<Layout> {
        if view.on_overlay {
            &self.overlay_arrows
        } else {
            &self.canvas_arrows
        }
    }

    fn arrows(&self, view: &View, runs: &[Run]) -> Vec<Arrow> {
        let layout = self.layout(view);
        let frame = Frame {
            visible: view.visible,
            origin: view.to_screen(0.0, 0.0),
            scale: view.scale,
            revision: self.revision,
        };
        let editing = self.gesture.is_some();
        layout.borrow_mut().update(runs, frame, editing, || {
            let ends = [self.points[0], self.points[self.points.len() - 1]].map(|p| (p.x, p.y));
            Obstacles {
                marks: self
                    .presses
                    .iter()
                    .flat_map(|p| [Some(p.down_t), p.up.map(|_| p.up_t)])
                    .flatten()
                    .map(|t| self.marker_place(view, t))
                    .chain(ends)
                    .map(|(x, y)| view.to_screen(x, y))
                    .collect(),
                labels: self
                    .labels_placed(view, None)
                    .into_iter()
                    .map(|l| l.rect)
                    .collect(),
            }
        })
    }

    pub(super) fn placed_labels(&self, view: &View) -> Vec<PlacedLabel> {
        self.labels_placed(view, self.hover)
    }

    /// Each labelled press end, put where it covers no other label or marker:
    /// beside it if there's room, else above, below or to the left. What can't
    /// be placed isn't shown, unless it's selected, under the pointer or being
    /// played.
    fn labels_placed(&self, view: &View, hover: Option<Pos2>) -> Vec<PlacedLabel> {
        let selected = self.selected.and_then(|end| self.index_of(end));
        let mut ends = Vec::new();
        for p in &self.presses {
            ends.push((p.down, p.down_t, true, p.input));
            if let Some(up) = p.up {
                ends.push((up, p.up_t, false, p.input));
            }
        }
        let markers: Vec<Pos2> = ends
            .iter()
            .map(|&(_, t, _, _)| {
                let (x, y) = self.marker_place(view, t);
                view.to_screen(x, y)
            })
            .collect();
        let near = |at: Pos2| hover.is_some_and(|h| (h - at).length() < LABEL_HOVER_PX);
        let playing = |t: u64| t <= self.playhead && self.playhead < t + 150_000;
        // So the ones that must show get the best places.
        let mut order: Vec<usize> = (0..ends.len()).collect();
        order.sort_by_key(|&i| {
            let (index, t, _, _) = ends[i];
            !(selected == Some(index) || near(markers[i]) || playing(t))
        });
        let mut placed: Vec<PlacedLabel> = Vec::new();
        for i in order {
            let (index, t, down, input) = ends[i];
            let must = selected == Some(index) || near(markers[i]) && self.labels != Labels::None;
            let wanted = match self.labels {
                Labels::All => self.presses.len() <= MAX_LABELLED_PRESSES,
                Labels::NearPointer => near(markers[i]) || playing(t),
                Labels::None => false,
            };
            if !(must || wanted) {
                continue;
            }
            let name = input.to_string();
            let name = name.strip_prefix("Mouse ").unwrap_or(&name);
            let mut letters = name.chars();
            let name: String = letters
                .next()
                .map(|c| c.to_uppercase().chain(letters).collect())
                .unwrap_or_default();
            let text = format!("{name} {}", if down { "down" } else { "up" });
            let size = Vec2::new(
                text.chars().count() as f32 * LABEL_CHAR_WIDTH + 8.0,
                LABEL_HEIGHT,
            );
            let m = markers[i];
            let first = if down { DOWN_LABEL } else { UP_LABEL };
            let candidates = [
                Vec2::from(first),
                Vec2::from(if down { UP_LABEL } else { DOWN_LABEL }),
                Vec2::new(-size.x - 5.0, first[1]),
                Vec2::new(-size.x - 5.0, -first[1] - LABEL_HEIGHT),
                Vec2::new(-size.x / 2.0, -LABEL_HEIGHT - 12.0),
                Vec2::new(-size.x / 2.0, 10.0),
                Vec2::new(first[0] + 14.0, first[1] - 16.0),
                Vec2::new(first[0] + 14.0, first[1] + 16.0),
            ];
            let free = |rect: &Rect| {
                !placed.iter().any(|l| l.rect.intersects(*rect))
                    && !markers
                        .iter()
                        .any(|c| rect.expand(1.0).contains(*c) || rect.distance_to_pos(*c) < 5.0)
            };
            let spot = candidates.iter().find_map(|off| {
                let at = m + *off;
                let rect = Rect::from_min_size(at - Vec2::new(4.0, 1.0), size);
                free(&rect).then_some((at, rect))
            });
            let spot = spot.or_else(|| {
                must.then(|| {
                    let at = m + Vec2::from(first);
                    (at, Rect::from_min_size(at - Vec2::new(4.0, 1.0), size))
                })
            });
            if let Some((at, rect)) = spot {
                placed.push(PlacedLabel {
                    index,
                    at: [at.x, at.y],
                    text,
                    rect,
                });
            }
        }
        placed
    }

    /// Draws the script: thick and orange where a mouse button is held, as that's
    /// the part that draws or mines, and thin where the mouse only travels.
    /// Arrowheads along the lines show which way it moves.
    pub fn scene(&self, view: &View) -> Scene {
        let note = self.screens.as_ref().and_then(|s| s.note);
        let mut items = monitor::items(&self.borders(), note, view.visible, |x, y| {
            view.to_screen(x, y)
        });
        let mut shown: Vec<Arrow> = Vec::new();
        let at = |x: f64, y: f64| {
            let p = view.to_screen(x, y);
            [p.x, p.y]
        };
        if self.as_played.len() >= 2 {
            items.push(Item::Line {
                points: self.as_played.iter().map(|&(x, y)| at(x, y)).collect(),
                width: IDLE_WIDTH,
                colour: AS_PLAYED,
            });
        }
        let trimming = match &self.bar_drag {
            Some(BarDrag::Trim { kept, .. }) => Some(kept.clone()),
            _ => None,
        };
        let outside = |t: u64| {
            trimming
                .as_ref()
                .is_some_and(|kept| (t as i64) < kept.start || t as i64 > kept.end)
        };
        if self.points.len() >= 2 {
            let sample = match &trimming {
                Some(kept) => Cow::Owned(with_cuts(&self.sample, &self.points, kept)),
                None => Cow::Borrowed(&self.sample[..]),
            };
            let held = held_spans(&self.presses);
            let is_held = |t: u64| {
                let next = held.partition_point(|(_, up)| *up < t);
                held.get(next).is_some_and(|(down, _)| *down < t)
            };
            let last = self.points.len() - 1;
            let mut runs: Vec<Run> = Vec::new();
            let mut run: Vec<Waypoint> = Vec::new();
            let mut run_held = false;
            let mut flush = |run: &mut Vec<Waypoint>, held: bool| {
                if run.len() >= 2 {
                    runs.push(Run {
                        points: std::mem::take(run),
                        width: if held { HELD_WIDTH } else { IDLE_WIDTH },
                    });
                }
                run.clear();
            };
            for p in sample.iter().filter_map(|&i| self.points.get(i)) {
                let held = is_held(p.t);
                let here = Waypoint {
                    at: view.to_screen(p.x, p.y),
                    t: p.t,
                };
                if !run.is_empty() && held != run_held {
                    let end = *run.last().unwrap_or(&here);
                    flush(&mut run, run_held);
                    run.push(end);
                }
                run.push(here);
                run_held = held;
            }
            flush(&mut run, run_held);
            let colour_of = |run: &Run| {
                if run.width == HELD_WIDTH {
                    STROKE_HELD
                } else {
                    STROKE_IDLE
                }
            };
            let duration = self.recording.duration_us();
            let underline = |picked: &dyn Fn(PathPoint, PathPoint) -> bool, colour: Rgba| {
                bands(&self.points, &sample, picked, at)
                    .into_iter()
                    .map(move |points| Item::Line {
                        points,
                        width: HELD_WIDTH + 6.0,
                        colour,
                    })
            };
            // Under the lines, so they still show what they are.
            if !self.selection.is_empty() {
                // Each point owns the way to the next.
                items.extend(underline(
                    &|a, b| self.selection.contains(a.t, duration) && a.t < b.t.max(a.t + 1),
                    PICKED,
                ));
                if let Some(frame) = self.selection_frame(view) {
                    items.push(outline(frame, SELECTED));
                    if self.can_edit() && matches!(self.tool, Tool::Select | Tool::Box) {
                        let top = Pos2::new(frame.center().x, frame.top());
                        for (grip, at) in Self::handles(frame) {
                            if grip == Grip::Turn {
                                items.push(Item::Line {
                                    points: vec![[top.x, top.y], [at.x, at.y]],
                                    width: 1.0,
                                    colour: SELECTED,
                                });
                                items.push(Item::Disc {
                                    centre: [at.x, at.y],
                                    radius: 5.0,
                                    colour: SELECTED,
                                });
                            } else {
                                let r = Rect::from_center_size(at, Vec2::splat(HANDLE_PX));
                                items.push(Item::Polygon {
                                    points: corners(r).to_vec(),
                                    colour: SELECTED,
                                });
                            }
                        }
                    }
                }
            }
            // What an erase would take out completely.
            let doomed = match &self.drag {
                Some(Drag::EraseWhole { marked, .. }) => Some(marked.clone()),
                None if self.erases_whole_strokes() => self
                    .hover
                    .and_then(|h| self.whole_stroke_at(h, view))
                    .map(|r| Selection::new(std::iter::once(r), duration)),
                _ => None,
            };
            if let Some(doomed) = doomed {
                items.extend(underline(&|_, b| doomed.contains(b.t, duration), DOOMED));
            }
            // Under the pointer, the stroke it's over stands out and the rest
            // fades, so crossing lines can be told apart.
            let focus = self.focused_stroke(view);
            let faded = |c: Rgba| [c[0], c[1], c[2], 70];
            for run in &runs {
                let outside = focus.as_ref().is_some_and(|f| {
                    run.points
                        .iter()
                        .all(|w| !(f.start..f.end.max(f.start + 1)).contains(&w.t))
                });
                let colour = if outside {
                    faded(colour_of(run))
                } else {
                    colour_of(run)
                };
                items.push(Item::Line {
                    points: run.points.iter().map(|w| [w.at.x, w.at.y]).collect(),
                    width: run.width,
                    colour,
                });
            }
            if let Some(f) = &focus {
                // The focused stroke again, on top of whatever crosses it.
                let mut line: Vec<[f32; 2]> = Vec::new();
                let mut line_held = false;
                let mut flush = |line: &mut Vec<[f32; 2]>, held: bool| {
                    if line.len() >= 2 {
                        items.push(Item::Line {
                            points: std::mem::take(line),
                            width: if held { HELD_WIDTH } else { IDLE_WIDTH },
                            colour: if held { STROKE_HELD } else { STROKE_IDLE },
                        });
                    }
                    line.clear();
                };
                let from = self
                    .points
                    .partition_point(|p| p.t < f.start)
                    .saturating_sub(1);
                for p in self.points[from..].iter().take_while(|p| p.t <= f.end) {
                    let is_held = is_held(p.t);
                    if !line.is_empty() && is_held != line_held {
                        let last = *line.last().unwrap();
                        flush(&mut line, line_held);
                        line.push(last);
                    }
                    line.push(at(p.x, p.y));
                    line_held = is_held;
                }
                flush(&mut line, line_held);
            }

            if trimming.is_some() {
                // Over what would go. A line into what's kept stays, as it would.
                let going = bands(&self.points, &sample, &|_, b| outside(b.t), at);
                items.extend(going.into_iter().map(|points| Item::Line {
                    points,
                    width: HELD_WIDTH,
                    colour: DIMMED,
                }));
                if let Some(((x, y), _)) = trimming.as_ref().and_then(|k| self.travel_for(k)) {
                    items.push(Item::Line {
                        points: vec![at(0.0, 0.0), at(x, y)],
                        width: IDLE_WIDTH,
                        colour: DRAFT,
                    });
                }
            }

            // The part already played in the preview.
            let played: Vec<[f32; 2]> = sample
                .iter()
                .filter_map(|&i| self.points.get(i))
                .take_while(|p| p.t <= self.playhead)
                .map(|p| at(p.x, p.y))
                .collect();
            // Not at the very end, where it would cover the whole drawing.
            let previewing = self.playhead < self.recording.duration_us();
            if played.len() >= 2 && previewing {
                items.push(Item::Line {
                    points: played,
                    width: 1.5,
                    colour: PLAYHEAD,
                });
            }
            // Above every line, and below the marks and labels.
            if self.show_arrows {
                shown = self.arrows(view, &runs);
                items.extend(shown.iter().map(|arrow| {
                    let played = previewing && arrow.t <= self.playhead;
                    let away = focus
                        .as_ref()
                        .is_some_and(|f| !(f.start..f.end.max(f.start + 1)).contains(&arrow.t));
                    Item::Arrow {
                        points: arrow.triangle(),
                        colour: if outside(arrow.t) {
                            DIMMED
                        } else if played {
                            PLAYHEAD
                        } else if away {
                            faded(colour_of(&runs[arrow.run]))
                        } else {
                            colour_of(&runs[arrow.run])
                        },
                    }
                }));
            }
            let first = self.points[0];
            items.push(Item::Disc {
                centre: at(first.x, first.y),
                radius: 5.0,
                colour: PLAYHEAD,
            });
            let end = self.points[last];
            items.push(Item::Ring {
                centre: at(end.x, end.y),
                radius: 6.0,
                width: 1.5,
                colour: STROKE_HELD,
            });
        }

        let selected = self.selected.and_then(|end| self.index_of(end));
        let colour_at = |index: usize, t: u64| {
            if selected == Some(index) {
                SELECTED
            } else if t <= self.playhead && self.playhead < t + 150_000 {
                PLAYHEAD
            } else {
                MARKER
            }
        };
        for p in &self.presses {
            for (index, t, down) in [(Some(p.down), p.down_t, true), (p.up, p.up_t, false)] {
                let Some(index) = index else { continue };
                let (x, y) = self.marker_place(view, t);
                let here = at(x, y);
                let colour = colour_at(index, t);
                if down {
                    items.push(Item::Disc {
                        centre: here,
                        radius: 5.0,
                        colour,
                    });
                } else {
                    items.push(Item::Ring {
                        centre: here,
                        radius: 5.0,
                        width: 2.0,
                        colour,
                    });
                }
            }
        }
        // Labels last, so none is under a marker.
        for label in self.placed_labels(view) {
            let t = self.recording.events.get(label.index).map_or(0, |e| e.t);
            items.push(Item::Label {
                at: label.at,
                text: label.text,
                colour: colour_at(label.index, t),
            });
        }

        if let Some(Drag::Stroke { points, .. }) = &self.drag {
            let width = 3.0;
            let line: Vec<Pos2> = points.iter().map(|p| view.to_screen(p.0, p.1)).collect();
            items.push(Item::Line {
                points: line.iter().map(|p| [p.x, p.y]).collect(),
                width,
                colour: DRAFT,
            });
            if self.show_arrows {
                let heads = self
                    .layout(view)
                    .borrow_mut()
                    .drawing(&line, width, view.scale, &shown);
                items.extend(heads.iter().map(|arrow| Item::Arrow {
                    points: arrow.triangle(),
                    colour: DRAFT,
                }));
            }
        }

        if let Some(Drag::Box { from, to, .. }) = &self.drag {
            let r = Rect::from_two_pos(*from, *to);
            items.push(Item::Polygon {
                points: corners(r).to_vec(),
                colour: [PICKED[0], PICKED[1], PICKED[2], 40],
            });
            items.push(outline(r, SELECTED));
        }

        // The simulated cursor, on top of everything.
        let (x, y) = position_at(&self.points, self.playhead);
        let c = at(x, y);
        if held_at(&self.presses, self.playhead)
            .iter()
            .any(|i| matches!(i, Input::Button(_)))
        {
            items.push(Item::Ring {
                centre: c,
                radius: 13.0,
                width: 2.0,
                colour: STROKE_HELD,
            });
        }
        items.push(Item::Polygon {
            points: vec![
                c,
                [c[0], c[1] + 17.0],
                [c[0] + 4.5, c[1] + 13.0],
                [c[0] + 11.5, c[1] + 12.0],
            ],
            colour: PLAYHEAD,
        });

        if self.can_edit() {
            if let Some(pos) = self.hover {
                if matches!(self.tool, Tool::Eraser | Tool::ErasePath) {
                    items.push(Item::Ring {
                        centre: [pos.x, pos.y],
                        radius: self.eraser_size / 2.0,
                        width: 1.5,
                        colour: SELECTED,
                    });
                } else if self.drag.is_none()
                    && matches!(self.tool, Tool::Select | Tool::Press)
                    && (self.marker_at(view, pos, GRAB_PX).is_some()
                        || self.path_hit(view, pos).is_some())
                {
                    items.push(Item::Ring {
                        centre: [pos.x, pos.y],
                        radius: 6.0,
                        width: 1.5,
                        colour: SELECTED,
                    });
                }
            }
        }
        Scene { items }
    }

    /// The overlay toolbar's window, which can't be resized.
    pub const TOOLS_SIZE: [f32; 2] = [480.0, 210.0];

    pub fn overlay_tools(
        &mut self,
        ui: &mut egui::Ui,
        mode: &mut OverlayMode,
        opacity: &mut f32,
        fixed_note: &str,
    ) -> Option<Action> {
        let mut action = None;
        self.shortcuts(ui, &mut action, true);
        ui.horizontal_wrapped(|ui| {
            let dirty = self.is_dirty();
            if ui.add_enabled(dirty, save_button(dirty)).clicked() {
                action = Some(Action::Save(self.recording.clone()));
            }
            if ui
                .add_enabled(self.can_undo(), egui::Button::new("Undo"))
                .clicked()
            {
                self.undo();
            }
            if ui
                .add_enabled(!self.redo.is_empty(), egui::Button::new("Redo"))
                .clicked()
            {
                self.redo();
            }
            let label = if self.playing { "Pause" } else { "Preview" };
            if ui.button(label).clicked() {
                self.toggle_preview();
            }
            if ui
                .button("Done")
                .on_hover_text("Esc. Takes the drawing off the screen")
                .clicked()
            {
                *mode = OverlayMode::Off;
            }
        });
        ui.horizontal(|ui| self.tool_buttons(ui));
        ui.horizontal_wrapped(|ui| {
            // The overlay window passes on no keys but undo, so this has buttons.
            if self.has_selection() {
                self.selection_options(ui);
            } else {
                self.tool_options(ui);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Opacity");
            ui.add(egui::Slider::new(opacity, 0.1..=1.0).show_value(false));
            ui.checkbox(&mut self.show_arrows, "Arrows");
            ui.checkbox(&mut self.show_monitor, "Monitor");
            if !self.is_fixed() {
                ui.label("Scale");
                ui.add(
                    egui::DragValue::new(&mut self.overlay_scale)
                        .speed(0.01)
                        .range(0.05..=20.0)
                        .suffix("x"),
                )
                .on_hover_text(
                    "1x is one screen pixel per mouse count. This only changes how it's drawn.",
                );
            }
            let offered = self.has_selection() && self.holds_start();
            if self.offers_pin() && !offered {
                self.pin_button(ui);
            }
        });
        if !fixed_note.is_empty() {
            ui.weak(fixed_note);
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::RED, error);
        } else if let Some(note) = &self.note {
            ui.colored_label(theme::GREEN, note);
        }
        action
    }
}
