use super::*;

#[test]
fn a_bar_end_follows_the_pointer_past_motion_and_other_presses() {
    for moving in [false, true] {
        for others in [0, 1, 9] {
            for steps in [2, 7, 30, 200] {
                for (end, to) in [
                    (true, 900_000u64),
                    (true, 400_000),
                    (false, 100_000),
                    (false, 500_000),
                ] {
                    let mut d = Driven::new(timed_press(moving, others));
                    let (bars, zero, width) = d.strip();
                    let x = if end { bars[0].right() } else { bars[0].left() };
                    let from = Pos2::new(x, zero.y);
                    let by = Pos2::new(zero.x + width * to as f32 / 1_200_000.0, zero.y);
                    d.drag(from, by, steps);
                    let press = left_press(&d.v);
                    let landed = if end { press.up_t } else { press.down_t };
                    let pixel = (1_200_000.0 / width) as u64;
                    assert!(
                        landed.abs_diff(to) <= pixel * 2,
                        "moving {moving}, {others} others, {steps} steps, to {to}: {landed}"
                    );
                }
            }
        }
    }
}

#[test]
fn dragging_the_last_event_doesnt_run_away() {
    let key = Input::Key(Key::from_name("KeyW").unwrap());
    let mut r = compile(
        &[Step::Wait {
            duration: "1ms".into(),
        }],
        None,
    )
    .unwrap();
    r = add_press(&r, key, 10_000, 20_000).unwrap();
    r = add_press(&r, left(), 50_000, 1_150_000).unwrap();
    let mut d = Driven::new(AmendView::new("p".into(), r, MouseMode::Relative, true));
    let (bars, zero, width) = d.strip();
    let y = bars[0].center().y;
    let end = zero.x + width - 1.0;
    d.move_to(Pos2::new(end, y));
    d.button(egui::PointerButton::Primary, true);
    let target = Pos2::new(zero.x + width * (800.0 / 1200.0), y);
    for _ in 0..20 {
        d.move_to(target);
    }
    d.button(egui::PointerButton::Primary, false);
    let up = left_press(&d.v).up_t;
    assert!(up.abs_diff(800_000) < 12_000, "{up}");
}

#[test]
fn a_short_bars_start_can_be_grabbed() {
    let r = compile(
        &[Step::Wait {
            duration: "1200ms".into(),
        }],
        None,
    )
    .unwrap();
    let r = add_press(&r, left(), 500_000, 10_000).unwrap();
    let mut d = Driven::new(AmendView::new("p".into(), r, MouseMode::Relative, true));
    let (bars, zero, _) = d.strip();
    let from = Pos2::new(bars[0].left() + 0.5, zero.y);
    d.drag(from, from - Vec2::new(80.0, 0.0), 8);
    let press = left_press(&d.v);
    assert!(press.down_t < 450_000 && press.up_t == 510_000, "{press:?}");
}

#[test]
fn a_bar_drag_is_one_undo_and_none_if_it_ends_where_it_began() {
    let mut d = Driven::new(timed_press(true, 0));
    let (bars, zero, _) = d.strip();
    let from = Pos2::new(bars[0].right(), zero.y);
    d.drag(from, from + Vec2::new(90.0, 0.0), 25);
    assert_eq!(d.v.undo.len(), 1);
    d.v.undo();
    d.frame(vec![]);
    assert!(!d.v.is_dirty());

    let mut d = Driven::new(timed_press(true, 0));
    d.move_to(from);
    d.button(egui::PointerButton::Primary, true);
    for x in [20.0, 50.0, 20.0, 0.0] {
        d.move_to(from + Vec2::new(x, 0.0));
    }
    d.button(egui::PointerButton::Primary, false);
    d.frame(vec![]);
    assert!(d.v.undo.is_empty() && !d.v.is_dirty());
}

#[test]
fn an_inspector_drag_is_one_undo() {
    let mut d = Driven::new(timed_press(true, 0));
    let (bars, zero, _) = d.strip();
    d.click(Pos2::new(bars[0].right() - 1.0, zero.y));
    let field = d.text(" ms").expect("the time field").center();
    d.drag(field, field + Vec2::new(40.0, 0.0), 10);
    assert_ne!(left_press(&d.v).up_t, 600_000, "it moved");
    assert_eq!(d.v.undo.len(), 1);
}

#[test]
fn undo_keeps_the_same_press_selected() {
    let mut d = Driven::new(timed_press(true, 0));
    let (bars, zero, _) = d.strip();
    let from = Pos2::new(bars[0].right() - 1.0, zero.y);
    d.drag(from, from + Vec2::new(120.0, 0.0), 12);
    d.v.undo();
    assert_eq!(selected_index(&d.v), left_press(&d.v).up);
}

#[test]
fn a_drag_right_after_a_note_works() {
    for note in [false, true] {
        let mut v = view();
        v.tool = Tool::Pen;
        let before = v.points.len();
        let mut d = Driven::new(v);
        if note {
            d.v.note = Some("Jitter removed".into());
            d.frame(vec![]);
            d.frame(vec![]);
        }
        let from = d.canvas().center();
        d.drag(from, from + Vec2::new(150.0, 0.0), 15);
        assert!(d.v.points.len() > before, "note {note}");
    }
}

#[test]
fn selecting_doesnt_move_the_canvas() {
    let mut d = Driven::new(timed_press(true, 0));
    let before = d.canvas();
    let (bars, zero, _) = d.strip();
    d.click(Pos2::new(bars[0].right() - 1.0, zero.y));
    assert_eq!(d.canvas(), before);
}

#[test]
fn only_the_left_button_edits() {
    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        let mut v = view();
        v.tool = Tool::Pen;
        let before = v.recording.clone();
        let mut d = Driven::new(v);
        let from = d.canvas().center();
        d.drag_with(button, from, from + Vec2::new(150.0, 0.0), 10);
        assert_eq!(d.v.recording, before, "{button:?}");
    }
}

fn long_segment() -> AmendView {
    let moved = |t, dx| follow_core::event::TimedEvent {
        t,
        event: follow_core::event::InputEvent::MoveRel { dx, dy: 0 },
    };
    let r = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![moved(100_000, 600), moved(200_000, 20)],
    };
    let r = add_press(&r, left(), 1_000, 198_000).unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.tool = Tool::Eraser;
    v.eraser_size = 40.0;
    v
}

#[test]
fn the_eraser_rubs_out_the_middle_of_a_long_segment() {
    let mut v = long_segment();
    click_on(&mut v, (300.0, 0.0));
    assert_eq!(v.presses.len(), 2, "one stroke became two");
    let up = exact_position_at(&v.points, v.presses[0].up_t).0;
    let down = exact_position_at(&v.points, v.presses[1].down_t).0;
    assert!(
        (250.0..300.0).contains(&up),
        "only what was brushed: up at {up}"
    );
    assert!(
        (300.0..350.0).contains(&down),
        "only what was brushed: down at {down}"
    );
    assert_eq!(v.points.last().unwrap().x, 620.0);
}

#[test]
fn an_eraser_that_changes_nothing_keeps_redo() {
    let mut v = long_segment();
    v.apply(remove_jitter_or_move(&v.recording));
    v.undo();
    assert_eq!(v.redo.len(), 1);
    click_on(&mut v, (300.0, 200.0));
    drag_on(&mut v, (100.0, 180.0), (400.0, 180.0), false);
    assert_eq!((v.redo.len(), v.undo.len()), (1, 0));
}

fn remove_jitter_or_move(r: &Recording) -> Recording {
    drag_path(r, false, 1, 5.0, 5.0, 2)
}

#[test]
fn a_drag_that_ends_where_it_began_adds_no_undo() {
    let mut v = view();
    let surface = v.make_view(canvas_rect());
    let p = v.points[40];
    let at = surface.to_screen(p.x, p.y);
    let mut t = PointerTracker::default();
    for pointer in [
        t.press(at),
        t.moved(at + Vec2::new(30.0, 30.0), false),
        t.moved(at, false),
        t.release(at),
    ] {
        v.pointer_input(&pointer, &surface, Surface::Canvas);
    }
    assert!(v.undo.is_empty());
}

#[test]
fn homed_only_means_fixed_in_absolute_mode() {
    let r = Recording {
        header: follow_core::recording::Header::new(true),
        events: circle().events,
    };
    for (mode, fixed) in [(MouseMode::Relative, false), (MouseMode::Absolute, true)] {
        let v = AmendView::new("p".into(), r.clone(), mode, true);
        assert_eq!(v.is_fixed(), fixed, "{mode:?}");
    }
}

#[test]
fn an_absolute_page_isnt_drawn_where_it_couldnt_play() {
    if follow_backend::supports_absolute() {
        return;
    }
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    let mut v = AmendView::new("p".into(), blank, MouseMode::Absolute, true);
    v.tool = Tool::Pen;
    let surface = v.make_view(canvas_rect());
    let mut t = PointerTracker::default();
    let from = Pos2::new(100.0, 100.0);
    v.pointer_input(&t.press(from), &surface, Surface::Canvas);
    v.pointer_input(
        &t.moved(Pos2::new(300.0, 100.0), false),
        &surface,
        Surface::Canvas,
    );
    assert!(v.error.is_some() && v.drag.is_none(), "refused on press");
    v.pointer_input(
        &t.release(Pos2::new(300.0, 100.0)),
        &surface,
        Surface::Canvas,
    );
    assert!(v.recording.events.is_empty());
}

fn selected_index(v: &AmendView) -> Option<usize> {
    v.selected.and_then(|end| v.index_of(end))
}

#[test]
fn an_interrupted_drag_keeps_what_was_drawn_and_can_be_undone() {
    for tool in [Tool::Pen, Tool::Line, Tool::Select] {
        for escape in [true, false] {
            let mut v = view();
            v.tool = tool;
            let original = v.recording.clone();
            let mut d = Driven::new(v);
            let canvas = d.canvas();
            let from = if tool == Tool::Select {
                let surface = d.v.make_view(canvas);
                let p = d.v.points[40];
                surface.to_screen(p.x, p.y)
            } else {
                canvas.center()
            };
            d.move_to(from);
            d.button(egui::PointerButton::Primary, true);
            for i in 1..=8 {
                d.move_to(from + Vec2::new(i as f32 * 10.0, i as f32 * 4.0));
            }
            if escape {
                d.frame(vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]);
            } else {
                d.button(egui::PointerButton::Secondary, true);
                d.button(egui::PointerButton::Secondary, false);
            }
            d.frame(vec![]);
            d.button(egui::PointerButton::Primary, false);
            d.frame(vec![]);
            assert!(d.v.drag.is_none(), "{tool:?}, escape {escape}");
            assert_ne!(d.v.recording, original, "{tool:?}, escape {escape}");
            assert!(!d.v.undo.is_empty(), "{tool:?}, escape {escape}");
        }
    }
}

/// What's drawn that isn't dimmed: each line's points, and each arrowhead.
fn shown_parts(scene: &Scene) -> (Vec<Pos2>, Vec<Pos2>) {
    let (mut lines, mut heads) = (Vec::new(), Vec::new());
    for item in &scene.items {
        match item {
            Item::Line { points, colour, .. }
                if *colour == STROKE_HELD || *colour == STROKE_IDLE =>
            {
                lines.extend(points.iter().map(|p| Pos2::new(p[0], p[1])));
            }
            Item::Arrow { points, colour } if *colour != DIMMED => {
                heads.push(Pos2::new(points[0][0], points[0][1]));
            }
            _ => {}
        }
    }
    (lines, heads)
}

#[test]
fn trimming_is_one_undo_and_waits_for_save() {
    let mut d = Driven::new(wandering(false, false));
    let original = d.v.recording.clone();
    let duration = original.duration_us() as i64;
    d.trim(Side::End, duration / 2);
    assert!(d.v.recording.duration_us().abs_diff(duration as u64 / 2) < 10_000);
    assert!(d.v.is_dirty());
    assert_eq!(d.v.saved, original, "only Save writes");
    assert_eq!(d.v.undo.len(), 1);
    d.v.undo();
    assert_eq!(d.v.recording, original);
    assert!(!d.v.is_dirty());
}

#[test]
fn dragging_a_trim_back_out_restores_exactly() {
    for side in [Side::Start, Side::End] {
        let mut d = Driven::new(wandering(false, false));
        let original = d.v.recording.clone();
        let duration = original.duration_us() as i64;
        let to = duration / 4;
        d.trim(
            side,
            if side == Side::Start {
                to
            } else {
                duration - to
            },
        );
        let cut = d.v.recording.duration_us() as i64;
        assert!(cut < duration, "{side:?}");
        d.trim(
            side,
            if side == Side::Start {
                cut - duration
            } else {
                duration
            },
        );
        assert_eq!(d.v.recording, original, "{side:?}");
        assert!(!d.v.is_dirty(), "{side:?}");
    }
}

#[test]
fn letting_go_of_a_trim_moves_nothing_thats_kept() {
    // The last is long enough to be drawn sampled.
    for (len, absolute, homed) in [
        (300, false, false),
        (300, true, false),
        (300, false, true),
        (25_000, false, false),
    ] {
        for side in [Side::Start, Side::End] {
            let mut d = Driven::new(wandering_for(len, absolute, homed));
            if len > 300 {
                // Where a fresh sampling would show.
                d.v.zoom = 40.0;
            }
            d.frame(vec![]);
            d.frame(vec![]);
            let g = d.bar();
            let duration = d.v.recording.duration_us() as i64;
            let (from, to) = match side {
                Side::Start => (0, duration * 3 / 10),
                Side::End => (duration, duration * 7 / 10),
            };
            let (from, to) = (d.on_range(&g, from), d.on_range(&g, to));
            d.move_to(from);
            d.button(egui::PointerButton::Primary, true);
            for i in 1..=8 {
                d.move_to(from + (to - from) * (i as f32 / 8.0));
            }
            let canvas = d.canvas();
            let view = d.v.make_view(canvas);
            let (_, heads_before) = shown_parts(&d.v.scene(&view));
            let (lines_before, _) = shown_parts(&d.v.scene(&view));
            let mid = d.v.recording.duration_us() / 2;
            let pressed_at = |v: &AmendView, t: u64| {
                let g = v.bar_area.unwrap();
                v.bar.x_at(&g, t as i64)
            };
            let bar_before = pressed_at(&d.v, mid);
            let kept_from = match &d.v.bar_drag {
                Some(BarDrag::Trim { kept, .. }) => kept.start,
                _ => panic!("not trimming"),
            };
            d.button(egui::PointerButton::Primary, false);
            d.frame(vec![]);
            assert_eq!(d.v.undo.len(), 1);
            let view = d.v.make_view(canvas);
            let (lines, heads) = shown_parts(&d.v.scene(&view));
            let case = format!("absolute {absolute}, homed {homed}, {side:?}");
            assert!(
                len > 300 || !heads_before.is_empty(),
                "{case}: nothing to compare"
            );
            assert!(!lines.is_empty(), "{case}: no line to compare");
            for head in &heads_before {
                let off = heads
                    .iter()
                    .map(|h| (*h - *head).length())
                    .fold(f32::MAX, f32::min);
                assert!(off < 0.5, "{case}: an arrowhead moved {off} px");
            }
            // Travel is new, and everything else was there before.
            let travels = homed && side == Side::Start;
            for p in lines.iter().filter(|_| !travels) {
                let off = lines_before
                    .iter()
                    .map(|q| (*q - *p).length())
                    .fold(f32::MAX, f32::min);
                assert!(off < 0.5, "{case}: the line moved {off} px");
            }
            let lead = d.v.trims.as_ref().unwrap().lead;
            let now = lead + mid - kept_from as u64;
            assert!(
                (pressed_at(&d.v, now) - bar_before).abs() < 0.5,
                "{case}: the bar moved"
            );
        }
    }
}

#[test]
fn undoing_a_trim_puts_the_arrowheads_back() {
    let mut d = Driven::new(wandering(false, false));
    d.frame(vec![]);
    let before = d.v.canvas_arrows.borrow().anchors();
    let duration = d.v.recording.duration_us() as i64;
    d.trim(Side::Start, duration / 3);
    d.v.undo();
    assert_eq!(d.v.canvas_arrows.borrow().anchors(), before);
}

#[test]
fn i_and_o_trim_to_the_playhead() {
    for (key, expected) in [(egui::Key::I, 700_000u64), (egui::Key::O, 500_000)] {
        let mut d = Driven::new(timed_press(true, 0));
        d.v.playhead = 500_000;
        d.frame(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(d.v.recording.duration_us(), expected, "{key:?}");
        assert_eq!(d.v.undo.len(), 1);
    }
}

#[test]
fn steps_and_chains_have_a_bar_that_doesnt_edit() {
    let mut v = AmendView::new(
        "p".into(),
        wander(100, false, false),
        MouseMode::Relative,
        false,
    );
    v.bar.snap = false;
    let before = v.recording.clone();
    let mut d = Driven::new(v);
    d.trim(Side::End, 200_000);
    assert_eq!(d.v.recording, before);
    d.frame(vec![egui::Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert!(d.v.playing, "Space previews them");
}

#[test]
fn esc_puts_a_bar_drag_back() {
    let mut d = Driven::new(wandering(false, false));
    let original = d.v.recording.clone();
    let g = d.bar();
    let from = d.on_range(&g, 0);
    d.move_to(from);
    d.button(egui::PointerButton::Primary, true);
    d.move_to(from + Vec2::new(120.0, 0.0));
    d.frame(vec![egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    d.button(egui::PointerButton::Primary, false);
    assert_eq!(d.v.recording, original);
    assert!(d.v.undo.is_empty());
}

#[test]
fn a_small_window_keeps_the_bar_and_two_rows_inside() {
    let mut r = wander(100, false, false);
    for key in KEYS.iter().take(14) {
        r = add_press(&r, Input::Key(Key(key.hid)), 100_000, 50_000).unwrap();
    }
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.selected = v.end_at(v.presses[0].down);
    let ctx = egui::Context::default();
    // What's left for the Editor at 760 by 480.
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(524.0, 372.0));
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                v.ui(ui, false, &mut OverlayMode::Off);
            });
        });
    }
    let g = v.bar_area.unwrap();
    assert!(
        g.rect.bottom() <= screen.bottom() && g.rect.right() <= screen.right(),
        "{g:?}"
    );
    assert!(
        g.rect.height() >= 2.0 * ROW_HEIGHT + 40.0,
        "two rows: {g:?}"
    );
}

#[test]
fn the_bar_is_one_widget_however_many_presses() {
    let widgets = |presses: u64| {
        let events = (0..presses)
            .flat_map(|i| {
                [(i * 2000, true), (i * 2000 + 1000, false)].map(|(t, down)| {
                    follow_core::event::TimedEvent {
                        t,
                        event: InputEvent::Button {
                            button: MouseButton::Left,
                            down,
                        },
                    }
                })
            })
            .collect();
        let r = Recording {
            header: follow_core::recording::Header::new(false),
            events,
        };
        let mut d = Driven::new(AmendView::new("p".into(), r, MouseMode::Relative, true));
        d.frame(vec![]);
        d.ctx.viewport(|v| {
            v.prev_pass
                .widgets
                .layers()
                .map(|(_, list)| list.len())
                .sum::<usize>()
        })
    };
    assert_eq!(widgets(10), widgets(5000));
}

#[test]
fn held_spans_join_overlapping_buttons() {
    let press = |down_t, up_t| Press {
        input: left(),
        down: 0,
        up: None,
        down_t,
        up_t,
    };
    let spans = held_spans(&[press(0, 5), press(2, 9), press(9, 12), press(20, 30)]);
    assert_eq!(spans, [(0, 12), (20, 30)]);
}

#[test]
fn done_takes_the_overlay_away() {
    let mut v = view();
    let ctx = egui::Context::default();
    let mut mode = OverlayMode::Edit;
    let mut opacity = 0.5;
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(canvas_rect()),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                v.overlay_tools(ui, &mut mode, &mut opacity, "");
            });
        })
    };
    let done = frame(vec![])
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == "Done" => {
                Some(t.pos + t.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("Done");
    let button = |pressed| egui::Event::PointerButton {
        pos: done,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![egui::Event::PointerMoved(done)]);
    frame(vec![button(true)]);
    frame(vec![button(false)]);
    assert_eq!(mode, OverlayMode::Off);
}

#[test]
fn panning_waits_while_the_left_button_edits() {
    let mut v = view();
    v.tool = Tool::Pen;
    let mut d = Driven::new(v);
    let from = d.canvas().center();
    d.move_to(from);
    d.button(egui::PointerButton::Primary, true);
    d.move_to(from + Vec2::new(30.0, 0.0));
    d.button(egui::PointerButton::Secondary, true);
    for i in 4..15 {
        d.move_to(from + Vec2::new(10.0 * i as f32, 0.0));
    }
    assert_eq!(d.v.pan, Vec2::ZERO);
}

#[test]
fn a_click_with_no_position_shows_at_the_centre_of_the_screen() {
    let click = |down| follow_core::event::TimedEvent {
        t: if down { 1000 } else { 50_000 },
        event: InputEvent::Button {
            button: MouseButton::Left,
            down,
        },
    };
    let r = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![click(true), click(false)],
    };
    let mut v = AmendView::new("p".into(), r, MouseMode::Absolute, true);
    let view = v.overlay_view((0.0, 0.0), (0.0, 0.0, 1920.0, 1080.0), 1.0);
    let centre = Pos2::new(960.0, 540.0);
    assert!(v.marker_at(&view, centre, 4.0).is_some());
}

#[test]
fn erasing_a_click_at_the_end_keeps_the_length() {
    let at = |t, event| follow_core::event::TimedEvent { t, event };
    let click = |down| InputEvent::Button {
        button: MouseButton::Left,
        down,
    };
    let r = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![
            at(10_000, InputEvent::MoveRel { dx: 100, dy: 0 }),
            at(20_000, click(true)),
            at(90_000, click(false)),
        ],
    };
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.tool = Tool::Eraser;
    click_on(&mut v, (100.0, 0.0));
    assert!(v.presses.is_empty());
    assert_eq!(v.recording.duration_us(), 90_000);
}

fn full_hd() -> follow_core::screens::Area {
    follow_core::screens::Area::new(0, 0, 1920, 1080)
}

#[test]
fn monitor_borders_agree_on_the_canvas_and_overlay() {
    let secondary = follow_core::screens::Area::new(-1920, 0, 1920, 1080);
    let desktop = (-1920.0, 0.0, 3840.0, 1080.0);
    for px_per_unit in [1.0, 1.5, 2.0] {
        for scale in [1.0f32, 2.0] {
            let mut v = view();
            v.set_screens(screens(&[full_hd(), secondary]));
            v.overlay_scale = scale;
            v.set_start((120.0, -40.0));
            let border = v.borders()[0];
            let canvas = v.make_view(canvas_rect());
            let overlay = v.overlay_view((-1919.0, 1.0), desktop, px_per_unit);
            let pixel = |x: f64, y: f64| {
                let p = overlay.to_screen(x, y);
                (
                    f64::from(p.x) * px_per_unit - 1919.0,
                    f64::from(p.y) * px_per_unit + 1.0,
                )
            };
            let corner = pixel(border.min.0, border.min.1);
            assert!(corner.0.abs() < 0.5 && corner.1.abs() < 0.5, "{corner:?}");
            let centre = border.centre();
            let shown = pixel(centre.0, centre.1);
            assert!((shown.0 - 960.0).abs() < 0.5, "not the seam: {shown:?}");
            let apart = canvas.to_screen(centre.0, 0.0).x - canvas.to_screen(0.0, 0.0).x;
            let expected = -120.0 / f64::from(scale) * canvas.scale;
            assert!((f64::from(apart) - expected).abs() < 0.5);
        }
    }
}

#[test]
fn dragging_the_cross_changes_the_start_and_nothing_else() {
    let mut v = view();
    v.set_screens(screens(&[full_hd()]));
    v.set_start((-300.0, 0.0));
    let surface = v.make_view(canvas_rect());
    let (x, y) = v.borders()[0].centre();
    let from = surface.to_screen(x, y);
    let before = v.recording.clone();
    drag(&mut v, &surface, from, from + Vec2::new(40.0, 0.0));
    let moved = 40.0 / surface.scale;
    assert!((v.start.0 - (-300.0 - moved)).abs() < 1.0, "{:?}", v.start);
    assert!(v.recording == before && v.undo.is_empty());
}

#[test]
fn only_fit_moves_the_view_for_the_monitor() {
    let mut v = view();
    v.set_screens(screens(&[full_hd()]));
    let opened = v.make_view(canvas_rect());
    let all = v.borders()[0];
    for (x, y) in [all.min, all.max] {
        assert!(
            canvas_rect().contains(opened.to_screen(x, y)),
            "fit takes it in"
        );
    }
    v.show_monitor = false;
    assert_eq!(
        v.make_view(canvas_rect()).scale,
        opened.scale,
        "toggling doesn't"
    );
    v.set_screens(screens(&[follow_core::screens::Area::new(0, 0, 800, 600)]));
    assert_eq!(
        v.make_view(canvas_rect()).scale,
        opened.scale,
        "changing it doesn't"
    );
    v.fit_view(FitTo::Everything);
    assert!(v.make_view(canvas_rect()).scale > opened.scale, "Fit does");
}

#[test]
fn a_blank_page_still_opens_at_true_size() {
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
    v.set_screens(screens(&[full_hd()]));
    assert_eq!(v.make_view(canvas_rect()).scale, 1.0);
}

#[test]
fn a_first_line_stays_where_it_was_on_the_monitor() {
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
    v.set_screens(screens(&[full_hd()]));
    v.tool = Tool::Pen;
    let surface = v.make_view(canvas_rect());
    let from = canvas_rect().center() + Vec2::new(150.0, 20.0);
    drag(&mut v, &surface, from, from + Vec2::new(90.0, 0.0));
    assert_eq!(v.start, (150.0, 20.0));
}

#[test]
fn right_and_middle_drags_pan() {
    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        let mut d = Driven::new(view());
        let from = d.canvas().center();
        d.drag_with(button, from, from + Vec2::new(65.0, 45.0), 10);
        assert!(
            (d.v.pan - Vec2::new(65.0, 45.0)).length() < 8.0,
            "{:?}",
            d.v.pan
        );
    }
}

/// The field on the same line as `label`, to its right or left.
fn field_beside(d: &mut Driven, label: &str, right: bool) -> Rect {
    let label = d.text(label).expect("the label");
    d.texts()
        .into_iter()
        .filter(|(text, r)| {
            text.ends_with(" s")
                && *r != label
                && (r.center().y - label.center().y).abs() < 5.0
                && (r.left() > label.right()) == right
        })
        .map(|(_, r)| r)
        .min_by(|a, b| {
            let off = |r: &Rect| (r.center().x - label.center().x).abs();
            off(a).total_cmp(&off(b))
        })
        .expect("the field")
}

#[test]
fn clicking_a_field_in_the_bar_menu_keeps_it_open() {
    let mut d = Driven::new(timed_press(false, 0));
    let g = d.bar();
    d.move_to(d.on_range(&g, 600_000));
    d.button(egui::PointerButton::Secondary, true);
    d.button(egui::PointerButton::Secondary, false);
    assert!(d.text("Insert a wait").is_some(), "the menu opens");
    let field = field_beside(&mut d, "Insert a wait", false);
    d.click(field.center());
    assert!(d.text("Insert a wait").is_some());
    let outside = d.canvas().center();
    d.click(outside);
    assert!(
        d.text("Insert a wait").is_none(),
        "a click outside closes it"
    );
}

#[test]
fn clicking_a_field_in_the_options_menu_keeps_it_open() {
    let mut v = timed_press(false, 0);
    v.select_all();
    let mut d = Driven::new(v);
    let options = d.text("Options").expect("the Options menu");
    d.click(options.center());
    let field = field_beside(&mut d, "Length", true);
    d.click(field.center());
    assert!(d.text("Length").is_some());
}

#[test]
fn a_note_doesnt_move_the_canvas() {
    let mut d = Driven::new(timed_press(true, 0));
    let before = d.canvas();
    d.v.note = Some("Something to say".into());
    assert_eq!(d.canvas(), before);
    d.v.error = Some("Something went wrong".into());
    assert_eq!(d.canvas(), before);
}
