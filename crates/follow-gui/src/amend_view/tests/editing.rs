use super::*;

#[test]
fn undo_works_on_a_time_just_typed() {
    let mut d = Driven::new(timed_press(true, 0));
    let (bars, zero, _) = d.strip();
    d.click(Pos2::new(bars[0].right() - 1.0, zero.y));
    let field = d.text(" ms").expect("the time field");
    d.click(field.center());
    d.frame(vec![]);
    d.frame(vec![egui::Event::Text("450".into())]);
    d.frame(vec![]);
    assert_eq!(left_press(&d.v).up_t, 450_000, "it's typed");
    let undo = d.text("Undo").expect("Undo");
    d.click(undo.center());
    d.frame(vec![]);
    assert_eq!(left_press(&d.v).up_t, 600_000);
}

#[test]
fn the_eraser_leaves_no_click_where_a_whole_line_was() {
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
    v.tool = Tool::Pen;
    drag_on(&mut v, (0.0, 0.0), (100.0, 0.0), false);
    assert_eq!(v.presses.len(), 1);
    v.tool = Tool::Eraser;
    v.eraser_size = 120.0;
    let middle = v.points[v.points.len() / 2];
    click_on(&mut v, (middle.x, middle.y));
    assert!(v.presses.is_empty(), "{:?}", v.presses);
}

#[test]
fn rubbing_plain_travel_changes_nothing() {
    let r = compile(
        &[
            Step::Tap {
                keys: vec![],
                buttons: vec![MouseButton::Left],
                hold: "10ms".into(),
            },
            Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "1600ms".into(),
            },
        ],
        None,
    )
    .unwrap();
    for x in [20.0, 40.0, 400.0] {
        let mut v = AmendView::new("p".into(), r.clone(), MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        v.eraser_size = 24.0;
        click_on(&mut v, (x, 0.0));
        assert!(!v.is_dirty() && v.undo.is_empty(), "at {x}");
    }
}

#[test]
fn rubbing_travel_that_follows_a_click_changes_nothing() {
    use follow_core::event::InputEvent as Ev;
    let event = |t, event| follow_core::event::TimedEvent { t, event };
    let button = |down| Ev::Button {
        button: MouseButton::Left,
        down,
    };
    let r = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![
            event(50_000, Ev::MoveRel { dx: 300, dy: 0 }),
            event(200_000, button(true)),
            event(300_000, button(false)),
            event(900_000, Ev::MoveRel { dx: 400, dy: 0 }),
        ],
    };
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.tool = Tool::Eraser;
    v.eraser_size = 30.0;
    click_on(&mut v, (500.0, 0.0));
    assert!(!v.is_dirty() && v.undo.is_empty());
}

#[test]
fn a_slide_keeps_a_move_made_in_the_release_frame() {
    let mut r = compile(
        &[Step::Line {
            dx: 800.0,
            dy: 0.0,
            duration: "1600ms".into(),
        }],
        None,
    )
    .unwrap();
    r = add_press(&r, left(), 200_000, 1_300_000).unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    let surface = v.make_view(canvas_rect());
    let at = |x: f64| surface.to_screen(x, 0.0);
    let from = exact_position_at(&v.points, left_press(&v).down_t).0;
    let mut t = PointerTracker::default();
    v.pointer_input(&t.press(at(from)), &surface, Surface::Canvas);
    v.pointer_input(&t.moved(at(296.0), true), &surface, Surface::Canvas);
    v.pointer_input(&t.release(at(700.0)), &surface, Surface::Canvas);
    let landed = exact_position_at(&v.points, left_press(&v).down_t).0;
    assert!((landed - 700.0).abs() <= 4.0, "{landed}");
}

#[test]
fn the_editor_follows_what_will_play_through_undo() {
    let event = |t, event| follow_core::event::TimedEvent { t, event };
    use follow_core::event::InputEvent as Ev;
    let both = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![
            event(0, Ev::MoveAbs { x: 900, y: 500 }),
            event(8000, Ev::MoveRel { dx: 5, dy: 5 }),
            event(16000, Ev::MoveRel { dx: 5, dy: 5 }),
        ],
    };
    let mut v = AmendView::new("p".into(), both.clone(), MouseMode::Relative, true);
    v.apply(drag_path(&both, false, 1, 9.0, 9.0, 1));
    v.set_mode(MouseMode::Absolute);
    v.undo();
    assert!(v.is_fixed(), "absolute positions will play");
}

#[test]
fn a_key_only_absolute_script_draws_positions() {
    let r = add_press(
        &Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        },
        Input::Key(Key::from_name("KeyW").unwrap()),
        1_000,
        50_000,
    )
    .unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Absolute, true);
    v.places_positions = true;
    v.tool = Tool::Pen;
    drag_on(&mut v, (100.0, 100.0), (300.0, 100.0), false);
    let played = follow_core::player::resolve_mouse(&v.recording, MouseMode::Absolute, true);
    assert!(played.is_ok(), "it can't play what was drawn");
}

fn press_keys(v: &mut AmendView, keys: &[(egui::Key, egui::Modifiers)], overlay_on: bool) {
    let events = keys
        .iter()
        .map(|&(key, modifiers)| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        })
        .collect();
    let input = egui::RawInput {
        events,
        // As held while the keys went down.
        modifiers: keys.first().map_or(egui::Modifiers::NONE, |k| k.1),
        ..Default::default()
    };
    let _ = egui::Context::default().run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut action = None;
            v.shortcuts(ui, &mut action, overlay_on);
        });
    });
}

#[test]
fn a_box_takes_both_ends_of_a_circle_and_erasing_it_is_one_undo() {
    let mut v = view();
    v.tool = Tool::Box;
    let original = v.recording.clone();
    // The circle starts and ends on its right-hand side, at the origin.
    drag_on(&mut v, (-60.0, -120.0), (20.0, 120.0), false);
    assert_eq!(v.recording, original, "a box changes nothing");
    assert_eq!(v.selection.passes(), 2);
    let d = original.duration_us();
    assert!(v.selection.contains(0, d) && v.selection.contains(d, d));
    assert!(!v.selection.contains(d / 2, d));

    press_keys(&mut v, &[(egui::Key::Delete, egui::Modifiers::NONE)], false);
    assert!(v.recording.duration_us() < d, "erased");
    assert!(v.selection.is_empty());
    v.undo();
    assert_eq!(v.recording, original);
    assert_eq!(v.selection.passes(), 2, "undo brings the selection back");
}

#[test]
fn a_box_can_start_on_a_line() {
    let mut v = view();
    v.tool = Tool::Box;
    let original = v.recording.clone();
    drag_on(&mut v, (0.0, 0.0), (-80.0, 80.0), false);
    assert_eq!(v.recording, original, "nothing bent");
    assert!(!v.selection.is_empty());
}

#[test]
fn shift_dragging_empty_space_with_select_boxes_instead_of_panning() {
    let mut v = view();
    let original = v.recording.clone();
    let pan = v.pan;
    drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), true);
    assert_eq!(v.recording, original);
    assert_eq!(v.pan, pan);
    let d = original.duration_us();
    assert!(v.selection.contains(d / 2, d), "the far side of the circle");
    // Without Shift it still pans.
    v.selection = Selection::default();
    drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), false);
    assert!(v.selection.is_empty());
    assert_ne!(v.pan, pan);
}

#[test]
fn shift_adds_ctrl_takes_away_and_esc_clears() {
    let mut v = view();
    v.tool = Tool::Box;
    let d = v.recording.duration_us();
    drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), false);
    let left = v.selection.clone();
    // Shift: add the right-hand side.
    let surface = v.make_view(canvas_rect());
    let (a, b) = (
        surface.to_screen(-60.0, -120.0),
        surface.to_screen(20.0, 120.0),
    );
    let feed = |v: &mut AmendView, p: Pointer| v.pointer_input(&p, &surface, Surface::Canvas);
    let mut t = PointerTracker::default();
    feed(&mut v, t.press(a));
    let mut p = t.moved(b, true);
    p.shift = true;
    feed(&mut v, p);
    feed(&mut v, t.release(b));
    assert_eq!(v.selection.passes(), 3);
    // Ctrl: take the right-hand side away again.
    let mut t = PointerTracker::default();
    feed(&mut v, t.press(a));
    let mut p = t.moved(b, false);
    p.ctrl = true;
    feed(&mut v, p);
    feed(&mut v, t.release(b));
    assert_eq!(v.selection, left);
    assert!(!v.selection.contains(0, d));

    press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], true);
    assert!(
        !v.selection.is_empty(),
        "on the overlay, Esc leaves that instead"
    );
    press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], false);
    assert!(v.selection.is_empty());
    press_keys(&mut v, &[(egui::Key::A, egui::Modifiers::COMMAND)], false);
    assert_eq!(v.selection.ranges(), &[0..d]);
}

#[test]
fn clicking_a_stroke_takes_it_and_clicking_nothing_clears() {
    let mut v = wandering(false, false);
    v.tool = Tool::Box;
    let first = v.points[30];
    click_on(&mut v, (first.x, first.y));
    let picked = v.selection.clone();
    assert_eq!(picked.passes(), 1);
    let d = v.recording.duration_us();
    assert!(picked.contains(first.t, d));
    assert!(picked.ranges()[0] != (0..d), "only up to the press");
    click_on(&mut v, (-5000.0, -5000.0));
    assert!(v.selection.is_empty());
}

#[test]
fn erasing_with_stays_put_keeps_the_rest_where_it_was() {
    for stays_put in [true, false] {
        let mut v = wandering(false, false);
        v.stays_put = stays_put;
        let end = *v.points.last().unwrap();
        let d = v.recording.duration_us();
        v.selection = Selection::new([d / 4..d / 3], d);
        v.erase_selection();
        assert!(v.error.is_none(), "{:?}", v.error);
        let now = *v.points.last().unwrap();
        if stays_put {
            assert_eq!((now.x, now.y), (end.x, end.y));
        } else {
            assert_ne!((now.x, now.y), (end.x, end.y));
        }
    }
}

#[test]
fn undo_keeps_only_what_each_edit_changed() {
    let mut v = wandering_for(20_000, false, false);
    let original = v.recording.clone();
    for k in 0..100 {
        let mut next = v.recording.clone();
        let i = 10 + k * 150;
        if let InputEvent::MoveRel { dx, .. } = &mut next.events[i].event {
            *dx += 1;
        }
        v.apply(next);
    }
    let bytes: usize = v.undo.iter().map(Past::bytes).sum();
    assert!(bytes < 100 * 4096, "{bytes}");
    for _ in 0..100 {
        v.undo();
    }
    assert_eq!(v.recording, original);
}

#[test]
fn a_bend_shown_mid_drag_is_exactly_what_it_makes() {
    for absolute in [false, true] {
        let mut v = wandering_for(3_000, absolute, false);
        let surface = v.make_view(canvas_rect());
        let p = v.points[1_500];
        let a = surface.to_screen(p.x, p.y);
        let mut t = PointerTracker::default();
        v.pointer_input(&t.press(a), &surface, Surface::Canvas);
        for i in 1..=12 {
            let step = t.moved(a + Vec2::new(i as f32 * 4.0, -(i as f32) * 3.0), false);
            v.pointer_input(&step, &surface, Surface::Canvas);
            assert_eq!(v.points, path(&v.recording, v.absolute), "step {i}");
        }
        v.pointer_input(
            &t.release(a + Vec2::new(48.0, -36.0)),
            &surface,
            Surface::Canvas,
        );
        assert_eq!(v.points, path(&v.recording, v.absolute));
        assert_eq!(v.undo.len(), 1);
    }
}

/// A height in the bar's motion lane: under the strip, above the rows.
fn motion_lane_y(g: &bar::Geometry) -> f32 {
    let x = g.area.center().x;
    (g.rect.top() as i32..g.rect.bottom() as i32)
        .map(|y| y as f32 + 0.5)
        .find(|&y| {
            let p = Pos2::new(x, y);
            !g.on_ruler(p) && !g.on_strip(p) && !g.on_rows(p)
        })
        .unwrap()
}

#[test]
fn dragging_under_the_ruler_chooses_time_and_the_ruler_still_scrubs() {
    let mut d = Driven::new(wandering(false, false));
    let g = d.v.bar_area.unwrap();
    let duration = d.v.recording.duration_us();
    let y = motion_lane_y(&g);
    let (a, b) = (
        d.v.bar.x_at(&g, (duration / 4) as i64),
        d.v.bar.x_at(&g, (duration / 2) as i64),
    );
    let before = d.v.recording.clone();
    d.drag(Pos2::new(a, y), Pos2::new(b, y), 5);
    let r = d.v.selection.ranges();
    assert_eq!(r.len(), 1);
    let slack = d.v.bar.us_per_px(&g) as u64 * 2;
    assert!(r[0].start.abs_diff(duration / 4) <= slack, "{r:?}");
    assert!(r[0].end.abs_diff(duration / 2) <= slack, "{r:?}");
    assert_eq!(d.v.recording, before);
    // The canvas shows it too.
    let view = d.v.make_view(canvas_rect());
    let picked =
        d.v.scene(&view)
            .items
            .iter()
            .any(|i| matches!(i, Item::Line { colour, .. } if *colour == PICKED));
    assert!(picked);

    let chosen = d.v.selection.clone();
    let ruler_y = g.rect.top() + 2.0;
    d.drag(Pos2::new(a, ruler_y), Pos2::new(b, ruler_y), 5);
    assert_eq!(d.v.selection, chosen, "the ruler scrubs");
    assert!(d.v.playhead.abs_diff(duration / 2) <= slack);
}

#[test]
fn cutting_three_ranges_is_one_undo_and_the_playhead_goes_with_it() {
    let mut v = wandering(false, false);
    v.stays_put = false;
    let d = v.recording.duration_us();
    let before = v.recording.clone();
    let ranges = [d / 10..d / 5, d * 2 / 5..d / 2, d * 7 / 10..d * 4 / 5];
    v.selection = Selection::new(ranges.clone(), d);
    v.playhead = d * 9 / 20;
    let undos = v.undo.len();
    v.erase_selection();
    assert!(v.error.is_none(), "{:?}", v.error);
    assert_eq!(v.undo.len(), undos + 1);
    let removed_before = ranges[0].end - ranges[0].start;
    assert_eq!(v.playhead, ranges[1].start - removed_before, "to the join");
    assert!(v.recording.duration_us() < d);
    v.undo();
    assert_eq!(v.recording, before);
    assert_eq!(v.selection.passes(), 3);
}

#[test]
fn without_close_up_a_cut_leaves_a_wait() {
    let mut v = wandering(false, false);
    v.stays_put = false;
    v.ripple = false;
    let d = v.recording.duration_us();
    v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
    v.erase_selection();
    assert!(v.error.is_none(), "{:?}", v.error);
    assert_eq!(v.recording.duration_us(), d);
    assert!(!v
        .recording
        .events
        .iter()
        .any(|e| (d / 4 + 1..d / 2).contains(&e.t)));
}

#[test]
fn splits_change_nothing_and_a_click_between_them_takes_the_clip() {
    let mut d = Driven::new(wandering(false, false));
    let before = d.v.recording.clone();
    let duration = before.duration_us();
    for t in [duration / 3, duration * 2 / 3] {
        d.v.playhead = t;
        d.v.split_at_playhead();
    }
    assert_eq!(d.v.recording, before);
    assert!(!d.v.is_dirty());
    let g = d.v.bar_area.unwrap();
    let x = d.v.bar.x_at(&g, (duration / 2) as i64);
    let y = (g.rect.top() as i32..g.rect.bottom() as i32)
        .map(|y| y as f32 + 0.5)
        .find(|&y| g.on_strip(Pos2::new(x, y)))
        .unwrap();
    d.move_to(Pos2::new(x, y));
    d.button(egui::PointerButton::Primary, true);
    d.button(egui::PointerButton::Primary, false);
    d.frame(vec![]);
    assert_eq!(d.v.selection.ranges(), &[duration / 3..duration * 2 / 3]);
}

#[test]
fn a_wait_goes_in_at_the_playhead_as_one_undo() {
    let mut v = wandering(false, false);
    let d = v.recording.duration_us();
    v.playhead = d / 2;
    v.wait_secs = 1.5;
    v.insert_wait();
    assert_eq!(v.recording.duration_us(), d + 1_500_000);
    assert_eq!(v.undo.len(), 1);
    assert!(!v
        .recording
        .events
        .iter()
        .any(|e| (d / 2..d / 2 + 1_500_000).contains(&e.t)));
}

/// Counts and clicks, as where each press happens and the net movement.
fn clicks_and_net(v: &AmendView) -> (Vec<(f64, f64)>, (f64, f64)) {
    let clicks = v
        .presses
        .iter()
        .map(|p| position_at(&v.points, p.down_t))
        .collect();
    let last = v.points.last().map_or((0.0, 0.0), |p| (p.x, p.y));
    (clicks, last)
}

#[test]
fn two_x_then_one_x_is_exactly_where_it_began() {
    let mut v = wandering(false, false);
    let original = v.recording.clone();
    let d = original.duration_us();
    v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
    v.set_speed(2.0);
    assert!(v.error.is_none(), "{:?}", v.error);
    assert_eq!(v.recording.duration_us(), d - (d / 2 - d / 4) / 2);
    assert_eq!(
        v.selection.ranges()[0].end - v.selection.ranges()[0].start,
        (d / 2 - d / 4) / 2
    );
    v.set_speed(1.0);
    assert_eq!(v.recording, original);
    assert!(!v.is_dirty(), "so Save stays off");
    assert_eq!(v.undo.len(), 2, "each is an undo");
    v.undo();
    v.undo();
    assert_eq!(v.recording, original);
}

#[test]
fn slowing_with_fill_keeps_every_click_and_where_it_ends() {
    let mut v = wandering(false, false);
    let before = clicks_and_net(&v);
    let d = v.recording.duration_us();
    v.selection = Selection::all(d);
    v.set_speed(0.5);
    assert!(v.error.is_none(), "{:?}", v.error);
    assert_eq!(v.recording.duration_us(), d * 2);
    assert_eq!(clicks_and_net(&v), before);
}

#[test]
fn without_close_up_what_follows_keeps_its_time() {
    let mut v = wandering(false, false);
    v.ripple = false;
    let d = v.recording.duration_us();
    let later: Vec<_> = v
        .recording
        .events
        .iter()
        .filter(|e| e.t >= d * 3 / 4)
        .copied()
        .collect();
    v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
    v.set_speed(2.0);
    assert!(v.error.is_none(), "{:?}", v.error);
    assert_eq!(v.recording.duration_us(), d);
    let now: Vec<_> = v
        .recording
        .events
        .iter()
        .filter(|e| e.t >= d * 3 / 4 && !e.event.is_end_marker())
        .copied()
        .collect();
    assert_eq!(now, later);
    // Slowing needs free time after it, and the wandering script has none.
    v.set_speed(0.5);
    assert!(
        v.error
            .as_deref()
            .is_some_and(|e| e.contains("free after it") || e.contains("nowhere")),
        "{:?}",
        v.error
    );
}

#[test]
fn a_new_selection_starts_a_new_series() {
    let mut v = wandering(false, false);
    let d = v.recording.duration_us();
    v.selection = Selection::new(std::iter::once(0..d / 4), d);
    v.set_speed(2.0);
    let after_first = v.recording.clone();
    let d2 = v.recording.duration_us();
    v.selection = Selection::new(std::iter::once(d2 / 2..d2 * 3 / 4), d2);
    assert_eq!(v.current_speed(), 1.0);
    v.set_speed(2.0);
    assert_ne!(v.recording, after_first);
    assert!(
        v.recording.duration_us() < d2,
        "the second stretch sped up too"
    );
}

#[test]
fn dragging_the_end_of_a_selection_changes_its_speed() {
    let mut d = Driven::new(wandering(false, false));
    let duration = d.v.recording.duration_us();
    d.v.selection = Selection::new(std::iter::once(duration / 4..duration / 2), duration);
    d.frame(vec![]);
    let g = d.v.bar_area.unwrap();
    let x = d.v.bar.x_at(&g, (duration / 2) as i64);
    let y = (g.rect.top() as i32..g.rect.bottom() as i32)
        .map(|y| y as f32 + 0.5)
        .find(|&y| g.on_strip(Pos2::new(x, y)))
        .unwrap();
    let half = d.v.bar.x_at(&g, (duration * 3 / 8) as i64);
    d.drag(Pos2::new(x, y), Pos2::new(half, y), 6);
    assert!(d.v.error.is_none(), "{:?}", d.v.error);
    let speed = d.v.current_speed();
    assert!((speed - 2.0).abs() < 0.05, "{speed}");
}

/// The part of the circle around the far left, selected with a box.
fn with_left_side_selected() -> AmendView {
    let mut v = view();
    v.tool = Tool::Box;
    drag_on(&mut v, (-250.0, -60.0), (-160.0, 60.0), false);
    assert!(v.has_selection());
    v
}

fn drag_screen(v: &mut AmendView, from: Pos2, to: Pos2, shift: bool) {
    let surface = v.make_view(canvas_rect());
    let mut t = PointerTracker::default();
    v.pointer_input(&t.press(from), &surface, Surface::Canvas);
    for i in 1..=6 {
        let pos = from + (to - from) * (i as f32 / 6.0);
        v.pointer_input(&t.moved(pos, shift), &surface, Surface::Canvas);
    }
    v.pointer_input(&t.release(to), &surface, Surface::Canvas);
}

#[test]
fn dragging_inside_the_frame_moves_the_selection_as_one_undo() {
    let mut v = with_left_side_selected();
    let original = v.recording.clone();
    let surface = v.make_view(canvas_rect());
    let frame = v.selection_frame(&surface).unwrap();
    let d = v.recording.duration_us();
    let picked = |v: &AmendView| -> Vec<(f64, f64)> {
        v.points
            .iter()
            .filter(|p| p.event.is_some() && v.selection.contains(p.t, d))
            .map(|p| (p.x, p.y))
            .collect()
    };
    let before = picked(&v);
    let by = Vec2::new(40.0, 0.0);
    drag_screen(&mut v, frame.center(), frame.center() + by, false);
    assert_eq!(v.undo.len(), 1);
    let dx = f64::from(by.x) / surface.scale;
    let after = picked(&v);
    assert_eq!(after.len(), before.len());
    let moved = after[0].0 - before[0].0;
    assert!((moved - dx).abs() <= 2.0, "{moved} {dx}");
    for (a, b) in before.iter().zip(&after) {
        assert_eq!((b.0 - a.0, b.1), (moved, a.1), "all of it, the same");
    }
    // The rest stays: the circle still ends where it began.
    let last = v.points.last().unwrap();
    assert_eq!((last.x, last.y), (0.0, 0.0));
    v.undo();
    assert_eq!(v.recording, original);
}

#[test]
fn a_corner_keeps_proportions_and_a_side_stretches_one_way() {
    let mut v = with_left_side_selected();
    let surface = v.make_view(canvas_rect());
    let frame = v.selection_frame(&surface).unwrap();
    let d = v.recording.duration_us();
    let size = |v: &AmendView| {
        let (lo, hi) = transform::bounds(&v.points, &v.selection, d).unwrap();
        (hi.0 - lo.0, hi.1 - lo.1)
    };
    let (w, h) = size(&v);
    // The right-hand side, out by half as much again.
    let side = Pos2::new(frame.right(), frame.center().y);
    let grow = Vec2::new((frame.width() - 16.0) * 0.5, 0.0);
    drag_screen(&mut v, side, side + grow, false);
    let (w2, h2) = size(&v);
    assert!((w2 / w - 1.5).abs() < 0.1, "{w} {w2}");
    assert!((h2 - h).abs() <= 1.0);
    v.undo();
    let surface = v.make_view(canvas_rect());
    let frame = v.selection_frame(&surface).unwrap();
    let corner = frame.right_bottom();
    drag_screen(
        &mut v,
        corner,
        corner + Vec2::new(frame.width() - 16.0, 0.0),
        false,
    );
    let (w3, h3) = size(&v);
    // Both ways alike, and nearly twice: the grab is on the frame, outside the points.
    assert!((w3 / w - h3 / h).abs() < 0.1, "{w3} {h3}");
    assert!(w3 / w > 1.7, "{w3}");
}

#[test]
fn flips_and_eighths_of_a_turn_come_back_exactly() {
    let mut v = with_left_side_selected();
    let original = v.recording.clone();
    let pivot = v.shape_pivot();
    v.shape_by(Affine::scale(-1.0, 1.0, pivot));
    assert_ne!(v.recording, original);
    v.shape_by(Affine::scale(-1.0, 1.0, pivot));
    assert_eq!(v.recording, original);
    for _ in 0..8 {
        v.shape_by(Affine::rotate(45.0, pivot));
    }
    assert_eq!(v.recording, original);
    assert_eq!(v.undo.len(), 10, "each is an undo");
}

#[test]
fn arrows_nudge_and_a_whole_relative_script_only_moves_its_start() {
    let mut v = with_left_side_selected();
    let d = v.recording.duration_us();
    let first = |v: &AmendView| {
        v.points
            .iter()
            .find(|p| p.event.is_some() && v.selection.contains(p.t, d))
            .map(|p| (p.x, p.y))
            .unwrap()
    };
    let at = first(&v);
    press_keys(
        &mut v,
        &[(egui::Key::ArrowRight, egui::Modifiers::SHIFT)],
        false,
    );
    assert_eq!(first(&v), (at.0 + 10.0, at.1));
    press_keys(
        &mut v,
        &[(egui::Key::ArrowUp, egui::Modifiers::NONE)],
        false,
    );
    assert_eq!(first(&v), (at.0 + 10.0, at.1 - 1.0));

    let mut w = view();
    w.select_all();
    let (before, start) = (w.recording.clone(), w.start);
    press_keys(
        &mut w,
        &[(egui::Key::ArrowRight, egui::Modifiers::SHIFT)],
        false,
    );
    assert_eq!(w.recording, before);
    assert_eq!(w.start, (start.0 + 10.0, start.1));
}

/// Drags on the overlay, whose view is made again for every event, as the app
/// does, since it's placed by the start that the drag may move.
fn overlay_drag(v: &mut AmendView, from: Pos2, to: Pos2, ppp: f32) {
    let screen = (0.0, 0.0, 1920.0, 1080.0);
    let kind = Surface::Overlay { px_per_unit: ppp };
    let mut t = PointerTracker::default();
    let s = v.overlay_view((1.0, 1.0), screen, f64::from(ppp));
    v.pointer_input(&t.press(from), &s, kind);
    for i in 1..=10 {
        let pos = from + (to - from) * (i as f32 / 10.0);
        let s = v.overlay_view((1.0, 1.0), screen, f64::from(ppp));
        v.pointer_input(&t.moved(pos, false), &s, kind);
    }
    let s = v.overlay_view((1.0, 1.0), screen, f64::from(ppp));
    v.pointer_input(&t.release(to), &s, kind);
}

#[test]
fn moving_all_of_a_script_on_the_overlay_follows_the_pointer() {
    for ppp in [1.0, 1.25, 2.0] {
        let mut v = view();
        v.tool = Tool::Box;
        v.select_all();
        assert!(v.holds_start());
        let screen = (0.0, 0.0, 1920.0, 1080.0);
        let s = v.overlay_view((1.0, 1.0), screen, f64::from(ppp));
        let before = s.to_screen(0.0, 0.0);
        let grab = v.selection_frame(&s).unwrap().center();
        overlay_drag(&mut v, grab, grab + Vec2::new(200.0, -100.0), ppp);
        let after = v
            .overlay_view((1.0, 1.0), screen, f64::from(ppp))
            .to_screen(0.0, 0.0);
        assert!(
            ((after - before) - Vec2::new(200.0, -100.0)).length() < 1.0,
            "at {ppp}: moved by {:?}",
            after - before
        );
    }
}

#[test]
fn moving_all_of_a_script_on_the_canvas_moves_it_not_the_monitor() {
    let mut v = view();
    v.set_screens(screens(&[follow_core::screens::Area::new(
        0, 0, 1920, 1080,
    )]));
    v.tool = Tool::Box;
    v.select_all();
    let s = v.make_view(canvas_rect());
    let on_screen = |v: &AmendView, s: &View| {
        let c = v.borders()[0].centre();
        s.to_screen(c.0, c.1)
    };
    let monitor = on_screen(&v, &s);
    let script = s.to_screen(0.0, 0.0);
    let grab = v.selection_frame(&s).unwrap().center();
    let mut t = PointerTracker::default();
    v.pointer_input(&t.press(grab), &s, Surface::Canvas);
    for i in 1..=5 {
        let s = v.make_view(canvas_rect());
        let p = t.moved(grab + Vec2::new(20.0 * i as f32, 0.0), false);
        v.pointer_input(&p, &s, Surface::Canvas);
    }
    let s = v.make_view(canvas_rect());
    v.pointer_input(
        &t.release(grab + Vec2::new(100.0, 0.0)),
        &s,
        Surface::Canvas,
    );
    let s = v.make_view(canvas_rect());
    let per_px = 1.0 / s.scale;
    assert!(
        (v.start.0 - 100.0 * per_px).abs() < 1e-6 && v.start.1 == 0.0,
        "{:?}",
        v.start
    );
    assert!(
        (on_screen(&v, &s) - monitor).length() < 0.5,
        "the monitor stays"
    );
    assert!(
        ((s.to_screen(0.0, 0.0) - script) - Vec2::new(100.0, 0.0)).length() < 0.5,
        "the script moves"
    );
}

#[test]
fn turning_all_of_a_script_that_starts_with_a_press_adds_no_join() {
    let mut r = circle();
    for e in &mut r.events {
        e.t += 8000;
    }
    let left = |down| InputEvent::Button {
        button: follow_core::event::MouseButton::Left,
        down,
    };
    r.events.insert(
        0,
        follow_core::event::TimedEvent {
            t: 8000,
            event: left(true),
        },
    );
    let end = r.duration_us();
    r.events.push(follow_core::event::TimedEvent {
        t: end,
        event: left(false),
    });
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.select_all();
    assert!(v.holds_start());
    let before = v.recording.events.len();
    for step in [
        Affine::rotate(20.0, v.shape_pivot()),
        Affine::scale(1.3, 1.3, v.shape_pivot()),
    ] {
        v.shape_by(step);
        assert!(v.error.is_none(), "{:?}", v.error);
        let times: Vec<u64> = v.recording.events.iter().map(|e| e.t).collect();
        assert!(times.windows(2).all(|w| w[0] <= w[1]), "out of order");
        assert_eq!(v.recording.events.len(), before, "a join was added");
    }
}

fn buttons_in(r: &Recording) -> usize {
    r.events
        .iter()
        .filter(|e| matches!(e.event, InputEvent::Button { .. }))
        .count()
}

#[test]
fn erase_path_takes_a_whole_stroke_with_its_clicks_and_time() {
    for alt in [false, true] {
        let mut v = wandering(false, false);
        // Without the travel back that stays put adds.
        v.stays_put = false;
        let original = v.recording.clone();
        let d = original.duration_us();
        let held = v
            .presses
            .iter()
            .find(|p| matches!(p.input, Input::Button(_)))
            .copied()
            .unwrap();
        // A point half way through the press, on the stroke drawn with it.
        let mid = v.points[v
            .points
            .partition_point(|p| p.t < (held.down_t + held.up_t) / 2)];
        if alt {
            v.tool = Tool::Eraser;
            let surface = v.make_view(canvas_rect());
            let at = surface.to_screen(mid.x, mid.y);
            let mut t = PointerTracker::default();
            let mut press = t.press(at);
            press.alt = true;
            v.pointer_input(&press, &surface, Surface::Canvas);
            let mut up = t.release(at);
            up.alt = true;
            v.pointer_input(&up, &surface, Surface::Canvas);
        } else {
            v.tool = Tool::ErasePath;
            click_on(&mut v, (mid.x, mid.y));
        }
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(
            buttons_in(&v.recording),
            0,
            "its press and release went too"
        );
        assert!(
            v.recording.duration_us() <= d - (held.up_t - held.down_t),
            "and its time"
        );
        assert_eq!(v.undo.len(), 1);
        v.undo();
        assert_eq!(v.recording, original);
    }
}

#[test]
fn dragging_erase_path_takes_only_whats_brushed() {
    for stays_put in [true, false] {
        let mut v = view();
        v.tool = Tool::ErasePath;
        v.stays_put = stays_put;
        let (d, n) = (v.recording.duration_us(), v.points.len());
        // Across the far left of the circle.
        drag_on(&mut v, (-200.0, -40.0), (-200.0, 40.0), false);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.undo.len(), 1);
        let last = *v.points.last().unwrap();
        if stays_put {
            assert_eq!((last.x, last.y), (0.0, 0.0), "it still ends where it began");
        } else {
            let now = v.recording.duration_us();
            assert!(now < d && now > d / 2, "{now} of {d}");
            assert!(v.points.len() < n);
            assert_ne!(
                (last.x, last.y),
                (0.0, 0.0),
                "what followed moved up to the gap"
            );
        }
    }
}

#[test]
fn a_line_at_the_playhead_leaves_what_follows_in_place() {
    let mut v = view();
    let d = v.recording.duration_us();
    let end = *v.points.last().unwrap();
    v.tool = Tool::Pen;
    v.draw_at_playhead = true;
    v.playhead = d / 2;
    v.add_stroke(&[(300.0, 300.0), (340.0, 300.0)]);
    assert!(v.error.is_none(), "{:?}", v.error);
    assert!(v.recording.duration_us() > d);
    let last = v.points.last().unwrap();
    assert_eq!((last.x, last.y), (end.x, end.y));
    assert!(v.points.iter().any(|p| (p.x, p.y) == (340.0, 300.0)));
    assert_eq!(v.undo.len(), 1);
}

#[test]
fn typing_a_speed_and_pressing_enter_changes_it() {
    let mut v = wandering(false, false);
    let d = v.recording.duration_us();
    v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
    let mut d2 = Driven::new(v);
    let at = d2.text("1.00x").expect("the speed field");
    d2.move_to(at.center());
    d2.button(egui::PointerButton::Primary, true);
    d2.button(egui::PointerButton::Primary, false);
    let key = |key| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    d2.frame(vec![egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }]);
    d2.frame(vec![egui::Event::Text("2".into())]);
    d2.frame(vec![key(egui::Key::Enter)]);
    for _ in 0..3 {
        d2.frame(vec![]);
    }
    assert!(
        (d2.v.current_speed() - 2.0).abs() < 1e-9,
        "{}",
        d2.v.current_speed()
    );
    assert!(d2.v.recording.duration_us() < d);
}

#[test]
fn undo_takes_away_the_note_about_what_it_undid() {
    let mut v = view();
    let d = v.recording.duration_us();
    v.selection = Selection::new(std::iter::once(d / 4..d / 2), d);
    v.erase_selection();
    assert!(v.note.is_some());
    v.undo();
    assert!(v.note.is_none());
}

#[test]
fn esc_just_after_typing_only_leaves_the_field() {
    let mut v = view();
    v.select_all();
    v.was_typing = true;
    press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], false);
    assert!(v.has_selection());
    v.was_typing = false;
    press_keys(&mut v, &[(egui::Key::Escape, egui::Modifiers::NONE)], false);
    assert!(!v.has_selection());
}

#[test]
fn keys_typed_with_the_enter_that_leaves_a_field_arent_shortcuts() {
    let mut v = view();
    v.set_tool(Tool::Line);
    v.was_typing = true;
    press_keys(&mut v, &[(egui::Key::B, egui::Modifiers::NONE)], false);
    assert_eq!(v.tool, Tool::Line);
    // The next frame begins with nothing typed in.
    v.was_typing = false;
    press_keys(&mut v, &[(egui::Key::B, egui::Modifiers::NONE)], false);
    assert_eq!(v.tool, Tool::Box);
}

#[test]
fn undoing_an_edit_takes_away_splits_made_after_it() {
    let mut v = view();
    v.playhead = v.recording.duration_us() / 2;
    v.insert_wait();
    // At the wait's end, where inserting it left the playhead.
    v.split_at_playhead();
    assert_eq!(v.splits.len(), 1);
    v.undo();
    assert!(v.splits.is_empty(), "{:?}", v.splits);
    // Redo goes back to how it was, split and all.
    v.redo();
    assert_eq!(v.splits.len(), 1);
}

#[test]
fn labels_never_cover_each_other() {
    let mut r = circle();
    // Presses close together, whose labels would pile up where they were put.
    for i in 0..5 {
        r = add_press(&r, left(), 100_000 + i * 30_000, 10_000).unwrap();
    }
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    let surface = v.make_view(canvas_rect());
    let placed = v.placed_labels(&surface);
    assert!(!placed.is_empty());
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            assert!(!a.rect.intersects(b.rect), "{} over {}", a.text, b.text);
        }
        assert!(!a.text.starts_with("Mouse"), "short names: {}", a.text);
    }
}

#[test]
fn hovering_a_stroke_fades_the_rest() {
    let mut v = wandering(false, false);
    let surface = v.make_view(canvas_rect());
    let faded = |v: &AmendView| {
        v.scene(&surface)
            .items
            .iter()
            .filter(|i| matches!(i, Item::Line { colour, .. } if colour[3] == 70))
            .count()
    };
    assert_eq!(faded(&v), 0);
    let p = v.points[v.points.len() - 20];
    v.hover = Some(surface.to_screen(p.x, p.y));
    assert!(faded(&v) > 0);
    v.labels = Labels::None;
    let labels = v
        .scene(&surface)
        .items
        .iter()
        .filter(|i| matches!(i, Item::Label { .. }))
        .count();
    assert_eq!(labels, 0, "None shows only what's selected");
}

#[test]
fn bands_join_picked_segments_and_break_between() {
    let points: Vec<PathPoint> = (0..6)
        .map(|t| PathPoint {
            t,
            x: t as f64 * 10.0,
            y: 0.0,
            event: Some(t as usize),
        })
        .collect();
    let at = |x: f64, y: f64| [x as f32, y as f32];
    let ends_in = |ts: &'static [u64]| move |_: PathPoint, b: PathPoint| ts.contains(&b.t);
    let all: Vec<usize> = (0..6).collect();
    assert_eq!(
        bands(&points, &all, &ends_in(&[1, 2, 4]), at),
        vec![
            vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]],
            vec![[30.0, 0.0], [40.0, 0.0]]
        ]
    );
    // Only drawn points count, so a skipped one doesn't break a band.
    assert_eq!(
        bands(&points, &[0, 2, 4, 5], &ends_in(&[2, 4]), at),
        vec![vec![[0.0, 0.0], [20.0, 0.0], [40.0, 0.0]]]
    );
    assert!(bands(&points, &all, &ends_in(&[]), at).is_empty());
}

/// Right, down, left, down, right: three rows a box in the middle crosses.
fn zigzag() -> Recording {
    use follow_core::event::TimedEvent;
    let legs = [(10, 0), (0, 10), (-10, 0), (0, 10), (10, 0)];
    let mut events = Vec::new();
    let mut t = 0;
    for (dx, dy) in legs {
        let steps = if dx == 0 { 6 } else { 30 };
        for _ in 0..steps {
            t += 8000;
            events.push(TimedEvent {
                t,
                event: InputEvent::MoveRel { dx, dy },
            });
        }
    }
    Recording {
        header: follow_core::recording::Header::new(false),
        events,
    }
}

/// DEVELOPMENT.md's box select test: a box over a drawing that crosses it
/// three times shows three stretches on the bar, and Del takes them all.
#[test]
fn a_box_over_three_passes_shows_three_stretches_on_the_bar() {
    for stays_put in [true, false] {
        let mut v = AmendView::new("p".into(), zigzag(), MouseMode::Relative, true);
        v.tool = Tool::Box;
        v.stays_put = stays_put;
        drag_on(&mut v, (100.0, -20.0), (200.0, 140.0), false);
        assert_eq!(v.selection.passes(), 3);
        assert_eq!(v.show_on_bar().selection.len(), 3);
        let undos = v.undo.len();
        press_keys(&mut v, &[(egui::Key::Delete, egui::Modifiers::NONE)], false);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.undo.len(), undos + 1, "one undo");
        assert!(!v.has_selection());
    }
}

#[test]
fn selecting_everything_and_deleting_it_leaves_an_empty_script() {
    for (ripple, stays_put) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut v = AmendView::new("p".into(), zigzag(), MouseMode::Relative, true);
        v.ripple = ripple;
        v.stays_put = stays_put;
        let before = v.recording.clone();
        v.tool = Tool::Box;
        press_keys(&mut v, &[(egui::Key::A, egui::Modifiers::COMMAND)], false);
        assert!(v.has_selection());
        press_keys(&mut v, &[(egui::Key::Delete, egui::Modifiers::NONE)], false);
        assert!(v.error.is_none(), "{ripple} {stays_put}: {:?}", v.error);
        assert!(
            v.recording.events.iter().all(|e| e.event.is_end_marker()),
            "{ripple} {stays_put}: {:?}",
            v.recording.events
        );
        assert!(v.is_dirty());
        let saved = v.recording.to_jsonl().unwrap();
        assert_eq!(Recording::parse(&saved).unwrap(), v.recording, "it saves");
        v.undo();
        assert_eq!(v.recording, before, "one undo puts it all back");
    }
}

fn nothing_held(r: &Recording) -> bool {
    presses(r).iter().all(|p| p.up.is_some())
}

/// DEVELOPMENT.md's bar test: cuts across a press's ends, with Close up on
/// and off, and a wait inserted mid-press, leave nothing held.
#[test]
fn cuts_and_waits_across_a_press_leave_nothing_held() {
    for (ripple, stays_put) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut v = wandering(false, false);
        v.ripple = ripple;
        v.stays_put = stays_put;
        let d = v.recording.duration_us();
        let press = left_press(&v);
        let ranges = [
            press.down_t - d / 20..press.down_t + d / 20,
            d / 3..d * 2 / 5,
            press.up_t - d / 20..press.up_t + d / 20,
        ];
        v.selection = Selection::new(ranges, d);
        let before = v.recording.clone();
        v.erase_selection();
        // Travelling back can need more room than a gap that's left, which
        // is refused and changes nothing.
        if v.error.is_some() {
            assert!(!ripple && stays_put, "{:?}", v.error);
            assert_eq!(v.recording, before);
        }
        assert!(nothing_held(&v.recording), "{ripple} {stays_put}");
    }
    let mut v = wandering(false, false);
    let press = left_press(&v);
    v.playhead = (press.down_t + press.up_t) / 2;
    v.wait_secs = 2.0;
    v.insert_wait();
    assert!(v.error.is_none(), "{:?}", v.error);
    assert!(nothing_held(&v.recording));
    assert_eq!(
        left_press(&v).up_t - left_press(&v).down_t,
        press.up_t - press.down_t + 2_000_000
    );
}

/// Where the overlay shows each point, in desktop pixels.
fn shown_on_desktop(v: &mut AmendView, desktop: (f64, f64, f64, f64), ppp: f64) -> Vec<(f64, f64)> {
    let window = (desktop.0 + 1.0, desktop.1 + 1.0);
    let s = v.overlay_view(window, desktop, ppp);
    v.points
        .iter()
        .map(|p| {
            let at = s.to_screen(p.x, p.y);
            (
                window.0 + f64::from(at.x) * ppp,
                window.1 + f64::from(at.y) * ppp,
            )
        })
        .collect()
}

/// A monitor left of the main one, with the start moved off centre.
pub(super) fn placed_for_pinning() -> (AmendView, (f64, f64, f64, f64)) {
    use follow_core::screens::Area;
    let mut v = view();
    let screens = screens(&[
        Area::new(0, 0, 1920, 1080),
        Area::new(-1920, -200, 1920, 1080),
    ]);
    let d = screens.desktop;
    v.set_screens(screens);
    v.start = (-300.5, 120.25);
    v.overlay_scale = 1.25;
    v.tool = Tool::Box;
    v.select_all();
    let desktop = (
        f64::from(d.x),
        f64::from(d.y),
        f64::from(d.width),
        f64::from(d.height),
    );
    (v, desktop)
}

#[test]
fn pinning_plays_a_relative_script_where_the_overlay_shows_it() {
    for places_positions in [true, false] {
        let (mut v, desktop) = placed_for_pinning();
        v.places_positions = places_positions;
        let before = v.recording.clone();
        let shown = shown_on_desktop(&mut v, desktop, 1.25);
        v.pin_to_screen();
        assert!(v.error.is_none(), "{:?}", v.error);
        assert_eq!(v.mode, MouseMode::Absolute);
        assert!(v.is_fixed() && v.is_dirty());
        assert_eq!(v.recording.header.homed, !places_positions);
        assert!(v.note.as_deref().is_some_and(|n| n.starts_with("Pinned")));
        let now = shown_on_desktop(&mut v, desktop, 1.25);
        // A homed script first travels from the corner, then follows the same points.
        let now = &now[now.len() - shown.len()..];
        assert!(!places_positions || now.len() == shown.len());
        for (a, b) in shown.iter().zip(now) {
            assert!(
                (a.0 - b.0).abs() <= 0.5 && (a.1 - b.1).abs() <= 0.5,
                "{a:?} is now {b:?}, placing {places_positions}"
            );
        }
        v.undo();
        assert_eq!(v.mode, MouseMode::Relative, "one undo takes back the mode");
        assert_eq!(v.recording, before);
        assert!(!v.is_dirty() && !v.is_fixed());
        v.redo();
        assert_eq!(v.mode, MouseMode::Absolute);
        assert!(v.is_fixed());
    }
}

#[test]
fn saving_a_pin_keeps_it_and_the_playback_tab_follows() {
    let (mut v, _) = placed_for_pinning();
    v.places_positions = true;
    v.pin_to_screen();
    // The app sets the mode from the preset every frame: a pin not yet saved stays.
    v.set_mode(MouseMode::Relative);
    assert_eq!(v.mode, MouseMode::Absolute);
    v.mark_saved();
    assert!(!v.is_dirty());
    v.set_mode(MouseMode::Absolute);
    assert!(!v.is_dirty());
    v.undo();
    assert!(v.is_dirty(), "undoing it needs saving too");
    v.revert();
    assert_eq!(v.mode, MouseMode::Absolute);
    assert!(!v.is_dirty());
}

#[test]
fn pinning_refuses_what_it_cant_pin() {
    use follow_core::screens::Area;
    let monitor = || screens(&[Area::new(0, 0, 1920, 1080)]);
    let mut cases: Vec<(&str, AmendView)> = Vec::new();
    let mut fixed = wandering(true, false);
    fixed.set_screens(monitor());
    cases.push(("already plays at screen positions", fixed));
    let mut homed = wandering(false, true);
    homed.set_screens(monitor());
    cases.push(("already plays at screen positions", homed));
    let mut blank = AmendView::new(
        "p".into(),
        Recording {
            header: follow_core::recording::Header::new(false),
            events: Vec::new(),
        },
        MouseMode::Relative,
        true,
    );
    blank.set_screens(monitor());
    cases.push(("nothing to pin", blank));
    let mut steps = AmendView::new("p".into(), circle(), MouseMode::Relative, false);
    steps.set_screens(monitor());
    cases.push(("Convert steps to a drawing", steps));
    let mut corrected = view();
    corrected.set_screens(monitor());
    corrected.set_playback(1.0, MouseCorrection::CloseLoop);
    cases.push(("Mouse correction", corrected));
    let mut off = view();
    off.set_screens(monitor());
    off.start = (3000.0, 0.0);
    cases.push(("off the screen", off));
    cases.push(("monitors", view()));
    for (why, mut v) in cases {
        let (before, mode) = (v.recording.clone(), v.mode);
        v.pin_to_screen();
        let error = v.error.clone().unwrap_or_default();
        assert!(
            error.starts_with("Not pinned") && error.contains(why),
            "{why}: {error}"
        );
        assert_eq!((&v.recording, v.mode), (&before, mode), "{why}");
        assert!(v.undo.is_empty(), "{why}");
    }
}

#[test]
fn moving_all_of_a_script_offers_to_pin_it() {
    let mut v = view();
    v.tool = Tool::Box;
    v.select_all();
    let s = v.overlay_view((1.0, 1.0), (0.0, 0.0, 1920.0, 1080.0), 1.0);
    let grab = v.selection_frame(&s).unwrap().center();
    overlay_drag(&mut v, grab, grab + Vec2::new(200.0, -100.0), 1.0);
    assert!(v
        .note
        .as_deref()
        .is_some_and(|n| n.contains("Pin to screen")));
}

#[test]
fn pin_to_screen_is_offered_when_all_of_it_is_selected() {
    let mut v = view();
    v.set_screens(screens(&[follow_core::screens::Area::new(
        0, 0, 1920, 1080,
    )]));
    v.places_positions = true;
    v.tool = Tool::Box;
    v.select_all();
    let mut d = Driven::new(v);
    let button = d.text("Pin to screen").expect("the button");
    d.click(button.center());
    assert_eq!(d.v.mode, MouseMode::Absolute);
    assert!(d.v.is_fixed());
}

#[test]
fn renaming_keeps_edits_and_undo() {
    let mut v = view();
    v.select_all();
    v.erase_selection();
    v.renamed("q");
    assert_eq!(v.preset, "q");
    assert!(v.is_dirty());
    v.undo();
    assert_eq!(v.recording, circle());
}
