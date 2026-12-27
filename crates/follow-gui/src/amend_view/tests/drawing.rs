use super::*;

#[test]
fn undo_redo_and_dirty_tracking() {
    let mut v = view();
    assert!(!v.is_dirty());
    let original = v.recording.clone();
    v.apply(drag_path(&original, false, 10, 5.0, 5.0, 3));
    assert!(v.is_dirty());
    v.undo();
    assert_eq!(v.recording, original);
    assert!(!v.is_dirty());
    v.redo();
    assert!(v.is_dirty());
    v.mark_saved();
    assert!(!v.is_dirty());
    v.apply(delete_event(&v.recording.clone(), 0));
    v.revert();
    assert!(!v.is_dirty());
}

#[test]
fn view_maps_both_ways() {
    let mut v = view();
    let view = v.make_view(canvas_rect());
    let (x, y) = view.to_world(view.to_screen(37.0, -12.0));
    assert!((x - 37.0).abs() < 0.01 && (y + 12.0).abs() < 0.01);
}

#[test]
fn hit_testing_finds_points_and_splits_long_segments() {
    let r = compile(
        &[Step::Line {
            dx: 100.0,
            dy: 0.0,
            duration: "8ms".into(),
        }],
        None,
    )
    .unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    assert_eq!(v.points.len(), 2);
    let view = v.make_view(canvas_rect());
    let on = view.to_screen(50.0, 0.0);
    let (segment, split) = v.path_hit(&view, on).unwrap();
    assert_eq!(segment, 0);
    assert!((split.unwrap() - 0.5).abs() < 0.01, "mid-segment splits");
    assert_eq!(
        v.path_hit(&view, view.to_screen(100.0, 0.0)),
        Some((1, None))
    );
    assert_eq!(v.path_hit(&view, view.to_screen(50.0, 40.0)), None);
}

#[test]
fn the_fit_holds_while_editing_and_resets_on_request() {
    let mut v = view();
    let before = v.make_view(canvas_rect()).to_screen(10.0, 10.0);
    let bent = drag_path(&v.recording.clone(), false, 30, 500.0, 500.0, 5);
    v.apply(bent);
    assert_eq!(v.make_view(canvas_rect()).to_screen(10.0, 10.0), before);
    v.fit = None;
    assert_ne!(v.make_view(canvas_rect()).to_screen(10.0, 10.0), before);
}

#[test]
fn a_blank_page_is_true_size_and_starts_with_the_pen() {
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
    assert_eq!(v.tool, Tool::Pen);
    let surface = v.make_view(canvas_rect());
    assert_eq!(surface.scale, 1.0);
    drag_on(&mut v, (0.0, 0.0), (300.0, 0.0), false);
    let end = v.points[v.points.len() - 1];
    assert!((end.x - 300.0).abs() <= 1.0, "{end:?}");
    assert_eq!(
        v.make_view(canvas_rect()).scale,
        1.0,
        "and stays that way as it's drawn on"
    );
}

#[test]
fn the_first_line_on_a_blank_page_starts_the_script_and_stays_where_drawn() {
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    let mut v = AmendView::new("p".into(), blank, MouseMode::Relative, true);
    let before = v.make_view(canvas_rect());
    let drawn_at = before.to_screen(150.0, 80.0);
    drag_on(&mut v, (150.0, 80.0), (350.0, 80.0), false);
    let p = v.presses[0];
    assert_eq!(
        exact_position_at(&v.points, p.down_t),
        (0.0, 0.0),
        "no travel first"
    );
    assert_eq!(exact_position_at(&v.points, p.up_t), (200.0, 0.0));
    let after = v.make_view(canvas_rect());
    let shown = after.to_screen(0.0, 0.0);
    assert!(
        (shown - drawn_at).length() < 1.0,
        "{shown:?} vs {drawn_at:?}"
    );
}

#[test]
fn many_presses_only_label_near_the_pointer() {
    let mut r = circle();
    for i in 0..10 {
        r = add_press(
            &r,
            Input::Key(Key::from_name("KeyE").unwrap()),
            i * 90_000,
            10_000,
        )
        .unwrap();
    }
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    let surface = v.make_view(canvas_rect());
    let labels = |v: &AmendView, s: &View| {
        v.scene(s)
            .items
            .iter()
            .filter(|i| matches!(i, Item::Label { .. }))
            .count()
    };
    assert_eq!(labels(&v, &surface), 0);
    let at = exact_position_at(&v.points, 0);
    v.hover = Some(surface.to_screen(at.0, at.1));
    assert!(labels(&v, &surface) >= 1);
}

#[test]
fn lines_carry_arrowheads_in_their_own_colour() {
    let mut v = view();
    let surface = v.make_view(canvas_rect());
    let colours = |v: &AmendView| -> Vec<Rgba> {
        v.scene(&surface)
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Arrow { colour, .. } => Some(*colour),
                _ => None,
            })
            .collect()
    };
    let idle = colours(&v);
    assert!(!idle.is_empty());
    assert!(idle.iter().all(|c| *c == STROKE_IDLE));

    v.playhead = v.recording.duration_us() / 2;
    let half = colours(&v);
    assert!(half.contains(&PLAYHEAD) && half.contains(&STROKE_IDLE));

    v.playhead = 0;
    let end = v.recording.duration_us();
    v.apply(add_press(&v.recording, Input::Button(MouseButton::Left), 1, end - 2).unwrap());
    assert!(colours(&v).contains(&STROKE_HELD));
}

#[test]
fn dragging_bar_ends_keeps_to_the_undo_limit() {
    let r = add_press(
        &circle(),
        Input::Button(MouseButton::Left),
        300_000,
        300_000,
    )
    .unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    for _ in 0..MAX_UNDO {
        let now = v.recording.clone();
        v.remember(now, None);
    }
    v.bar.snap = false;
    let mut d = Driven::new(v);
    let (bars, zero, _) = d.strip();
    let from = Pos2::new(bars[0].left() + 0.5, zero.y);
    d.drag(from, from - Vec2::new(30.0, 0.0), 4);
    let mut v = d.v;
    assert!(v.is_dirty(), "the drag moved the press");
    assert_eq!(v.undo.len(), MAX_UNDO);
    v.undo();
    assert!(!v.is_dirty(), "one undo puts it back");
}

fn blank_page() -> AmendView {
    let blank = Recording {
        header: follow_core::recording::Header::new(false),
        events: vec![],
    };
    AmendView::new("p".into(), blank, MouseMode::Relative, true)
}

/// Draws with the pen through screen points, showing each frame as the app does.
fn pen_through(v: &mut AmendView, surface: &View, kind: Surface, points: &[Pos2]) {
    v.tool = Tool::Pen;
    let mut t = PointerTracker::default();
    v.pointer_input(&t.press(points[0]), surface, kind);
    for p in &points[1..] {
        v.pointer_input(&t.moved(*p, false), surface, kind);
        v.scene(surface);
    }
    v.pointer_input(&t.release(points[points.len() - 1]), surface, kind);
}

fn arrow_centres(v: &mut AmendView) -> Vec<Pos2> {
    let surface = v.make_view(canvas_rect());
    v.scene(&surface)
        .items
        .iter()
        .filter_map(|i| match i {
            // Halfway from the tip to the back.
            Item::Arrow { points: p, .. } => Some(Pos2::new(
                p[0][0] / 2.0 + (p[1][0] + p[2][0]) / 4.0,
                p[0][1] / 2.0 + (p[1][1] + p[2][1]) / 4.0,
            )),
            _ => None,
        })
        .collect()
}

fn upward(length: i32) -> Vec<Pos2> {
    (0..=length / 4)
        .map(|i| Pos2::new(300.0 + i as f32, 560.0 - 4.0 * i as f32))
        .collect()
}

#[test]
fn undone_strokes_leave_no_arrowheads_for_the_next() {
    let draw = |v: &mut AmendView, length| {
        let surface = v.make_view(canvas_rect());
        pen_through(v, &surface, Surface::Canvas, &upward(length));
        arrow_centres(v);
    };
    let mut alone = blank_page();
    draw(&mut alone, 420);
    for arrows_shown in [true, false] {
        let mut v = blank_page();
        for length in [200, 260, 320] {
            draw(&mut v, length);
            v.show_arrows = arrows_shown;
            v.undo();
            arrow_centres(&mut v);
            v.show_arrows = true;
        }
        draw(&mut v, 420);
        assert_eq!(arrow_centres(&mut v).len(), arrow_centres(&mut alone).len());
    }
}

#[test]
fn a_slow_shaky_start_doesnt_bundle_arrowheads() {
    let mut points: Vec<Pos2> = (0..900)
        .map(|i| {
            let i = i as f32;
            let (x, y) = ((i * 2.1).sin() * 1.6, (i * 1.3).cos() * 1.6);
            Pos2::new(300.0 + i * 0.04 + x, 300.0 + y)
        })
        .collect();
    points.extend((1..100).map(|i| Pos2::new(336.0 + i as f32 * 4.0, 300.0)));
    let mut v = blank_page();
    let surface = v.make_view(canvas_rect());
    pen_through(&mut v, &surface, Surface::Canvas, &points);
    let centres = arrow_centres(&mut v);
    assert!(!centres.is_empty());
    for (i, a) in centres.iter().enumerate() {
        for b in &centres[i + 1..] {
            assert!((*a - *b).length() > 45.0, "{a:?} and {b:?}");
        }
    }
}

#[test]
fn tracing_over_a_line_doesnt_double_its_arrowheads() {
    let mut v = blank_page();
    for _ in 0..3 {
        let surface = v.make_view(canvas_rect());
        pen_through(&mut v, &surface, Surface::Canvas, &upward(420));
        // The blank page shifts to keep the first line where it was drawn.
        let centres = arrow_centres(&mut v);
        for (i, a) in centres.iter().enumerate() {
            for b in &centres[i + 1..] {
                assert!((*a - *b).length() > 15.0, "{a:?} and {b:?}");
            }
        }
    }
}

#[test]
fn the_first_line_on_the_overlay_stays_where_drawn() {
    for (px, scale, left) in [
        (1.0, 1.0, 0.0),
        (1.5, 1.0, 0.0),
        (1.0, 2.5, -1920.0),
        (2.0, 0.5, -1920.0),
    ] {
        let screen = (left, 0.0, 1920.0, 1080.0);
        let window = (left + 1.0, 1.0);
        let kind = Surface::Overlay {
            px_per_unit: px as f32,
        };
        let mut v = blank_page();
        v.overlay_scale = scale;
        let surface = v.overlay_view(window, screen, px);
        let from = Pos2::new(120.0, 90.0);
        pen_through(&mut v, &surface, kind, &[from, Pos2::new(330.0, 90.0)]);
        let after = v.overlay_view(window, screen, px);
        let shown = after.to_screen(0.0, 0.0);
        assert!((shown - from).length() < 1.0, "{shown:?} vs {from:?}");
    }
}

#[test]
fn a_click_for_a_first_dot_on_the_overlay_stays_put() {
    let screen = (0.0, 0.0, 1920.0, 1080.0);
    let kind = Surface::Overlay { px_per_unit: 1.0 };
    let mut v = blank_page();
    let surface = v.overlay_view((0.0, 0.0), screen, 1.0);
    let at = Pos2::new(300.0, 250.0);
    pen_through(&mut v, &surface, kind, &[at]);
    let after = v.overlay_view((0.0, 0.0), screen, 1.0);
    assert!((after.to_screen(0.0, 0.0) - at).length() < 1.0);
}

#[test]
fn drawing_in_the_editor_keeps_an_open_overlay_in_step() {
    let screen = (0.0, 0.0, 1920.0, 1080.0);
    let mut v = blank_page();
    let overlay = v.overlay_view((0.0, 0.0), screen, 1.0);
    let canvas = v.make_view(canvas_rect());
    let from = Pos2::new(150.0, 120.0);
    let world = canvas.to_world(from);
    let drafted = overlay.to_screen(world.0, world.1);
    pen_through(
        &mut v,
        &canvas,
        Surface::Canvas,
        &[from, Pos2::new(350.0, 120.0)],
    );
    let after = v.overlay_view((0.0, 0.0), screen, 1.0);
    assert!((after.to_screen(0.0, 0.0) - drafted).length() < 1.0);
}

#[test]
fn undo_across_a_new_recording_fits_what_it_shows() {
    let mut v = view();
    let line = |dx| {
        compile(
            &[Step::Line {
                dx,
                dy: 0.0,
                duration: "1s".into(),
            }],
            None,
        )
        .unwrap()
    };
    v.apply(line(100.0));
    v.take_new_recording(line(5000.0), MouseMode::Relative);
    let end_shows = |v: &mut AmendView, x: f64| {
        let surface = v.make_view(canvas_rect());
        canvas_rect().contains(surface.to_screen(x, 0.0))
    };
    assert!(end_shows(&mut v, 5000.0));
    v.undo();
    assert!(end_shows(&mut v, 100.0) && end_shows(&mut v, 0.0));
    v.redo();
    assert!(end_shows(&mut v, 5000.0));
}

#[test]
fn rubbing_slowly_along_a_line_leaves_the_rest_of_it() {
    for eraser in [10.0, 30.0, 80.0] {
        let r = compile(
            &[Step::Line {
                dx: 800.0,
                dy: 0.0,
                duration: "1600ms".into(),
            }],
            None,
        )
        .unwrap();
        let r = add_press(&r, Input::Button(MouseButton::Left), 1_000, 1_598_000).unwrap();
        let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
        v.tool = Tool::Eraser;
        v.eraser_size = eraser;
        let surface = v.make_view(canvas_rect());
        let (a, b) = (surface.to_screen(300.0, 0.0), surface.to_screen(500.0, 0.0));
        let mut t = PointerTracker::default();
        v.pointer_input(&t.press(a), &surface, Surface::Canvas);
        let steps = (b.x - a.x) as usize;
        for i in 1..=steps {
            let at = a + (b - a) * (i as f32 / steps as f32);
            v.pointer_input(&t.moved(at, false), &surface, Surface::Canvas);
        }
        v.pointer_input(&t.release(b), &surface, Surface::Canvas);
        let held: Vec<(f64, f64)> = v
            .presses
            .iter()
            .map(|p| {
                let at = |t| exact_position_at(&v.points, t).0;
                (at(p.down_t), at(p.up_t))
            })
            .collect();
        let slack = f64::from(eraser) / surface.scale / 2.0 + 16.0;
        assert_eq!(held.len(), 2, "eraser {eraser}: {held:?}");
        assert!(
            (held[0].1 - 300.0).abs() <= slack,
            "eraser {eraser}: {held:?}"
        );
        assert!(
            (held[1].0 - 500.0).abs() <= slack,
            "eraser {eraser}: {held:?}"
        );
    }
}

#[test]
fn every_input_kind_has_a_name() {
    let kinds = input_kinds();
    assert_eq!(kinds.len(), 5 + KEYS.len());
    assert!(kinds.iter().all(|(_, name)| !name.is_empty()));
}

#[test]
fn overlay_mapping_is_true_size_at_any_display_scale() {
    for ppp in [1.0f64, 1.25, 2.0] {
        let mut v = view();
        let surface = v.overlay_view((0.0, 0.0), (0.0, 0.0, 1920.0, 1080.0), ppp);
        let (a, b) = (surface.to_screen(0.0, 0.0), surface.to_screen(100.0, 0.0));
        assert!((f64::from(b.x - a.x) * ppp - 100.0).abs() < 0.01);
        assert!(
            (f64::from(a.x) * ppp - 960.0).abs() < 0.01,
            "starts at the screen's centre"
        );
    }
}

#[test]
fn overlay_mapping_accounts_for_monitors_left_of_the_main_one() {
    let mut v = view();
    // Desktop from x=-1920: the window's corner is there.
    let surface = v.overlay_view((-1920.0, 0.0), (-1920.0, 0.0, 3840.0, 1080.0), 1.0);
    assert!((surface.to_screen(0.0, 0.0).x - 1920.0).abs() < 0.01);
}

#[test]
fn adding_a_press_respects_overlaps() {
    let mut v = view();
    v.new_input = Input::Key(Key::from_name("KeyE").unwrap());
    v.add_press_at(500_000);
    assert_eq!(v.presses.len(), 1);
    assert_eq!(v.playhead, 500_000);
    v.add_press_at(520_000);
    assert!(v.error.is_some(), "overlapping press is refused");
    assert_eq!(v.presses.len(), 1);
}

#[test]
fn the_press_tool_adds_where_the_line_is_clicked() {
    let mut v = view();
    v.tool = Tool::Press;
    let p = v.points[v.points.len() / 2];
    click_on(&mut v, (p.x, p.y));
    assert_eq!(v.presses.len(), 1);
    assert!(v.presses[0].down_t.abs_diff(p.t) < 20_000);
}

#[test]
fn dragging_a_click_moves_it_and_bends_the_line_to_it() {
    let mut r = compile(
        &[Step::Line {
            dx: 800.0,
            dy: 0.0,
            duration: "1600ms".into(),
        }],
        None,
    )
    .unwrap();
    r = add_press(&r, Input::Button(MouseButton::Left), 800_000, 8_000).unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    let before = exact_position_at(&v.points, 800_000);
    drag_on(&mut v, before, (before.0, 150.0), false);
    let after = exact_position_at(&v.points, v.presses[0].down_t);
    assert!((after.1 - 150.0).abs() <= 1.0, "{after:?}");
    assert_eq!(v.presses[0].down_t, 800_000, "its moment doesn't change");
    assert!(v.is_dirty());
    v.undo();
    assert!(!v.is_dirty(), "one undo puts it back");
}

#[test]
fn shift_dragging_a_click_slides_it_along_the_line() {
    let mut r = compile(
        &[Step::Line {
            dx: 800.0,
            dy: 0.0,
            duration: "1600ms".into(),
        }],
        None,
    )
    .unwrap();
    r = add_press(&r, Input::Button(MouseButton::Left), 800_000, 8_000).unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    let before = exact_position_at(&v.points, 800_000);
    drag_on(&mut v, before, (100.0, 0.0), true);
    // A press can't pass its own release, so move the press back.
    assert!(v.presses[0].down_t < 300_000, "{}", v.presses[0].down_t);
    assert!(
        v.points.iter().all(|p| p.y == 0.0),
        "the line stays straight"
    );
}

#[test]
fn the_pen_draws_a_new_line_and_a_click_makes_a_dot() {
    let mut v = AmendView::new(
        "p".into(),
        Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        },
        MouseMode::Relative,
        true,
    );
    v.tool = Tool::Pen;
    drag_on(&mut v, (0.0, 0.0), (200.0, 100.0), false);
    assert!(v.has_motion());
    let end = v.points[v.points.len() - 1];
    assert!(
        (end.x - 200.0).abs() <= 1.0 && (end.y - 100.0).abs() <= 1.0,
        "{end:?}"
    );
    assert_eq!(v.presses.len(), 1, "left button by default");
    let drawn = v.presses.len();
    click_on(&mut v, (300.0, 100.0));
    assert_eq!(
        v.presses.len(),
        drawn + 1,
        "a click with the pen adds a click"
    );
}

#[test]
fn the_line_tool_draws_straight_whatever_the_pointer_does() {
    let mut v = view();
    v.tool = Tool::Line;
    v.pen_button = None;
    let before = v.points.len();
    drag_on(&mut v, (500.0, 0.0), (700.0, 0.0), false);
    assert!(v.points.len() > before);
    let end = v.points[v.points.len() - 1];
    assert!((end.x - 700.0).abs() <= 1.0);
}

#[test]
fn the_eraser_rubs_out_and_leaves_the_ends_in_place() {
    let mut r = compile(
        &[Step::Line {
            dx: 800.0,
            dy: 0.0,
            duration: "1600ms".into(),
        }],
        None,
    )
    .unwrap();
    r = add_press(&r, Input::Button(MouseButton::Left), 1_000, 1_590_000).unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.tool = Tool::Eraser;
    v.eraser_size = 30.0;
    let surface = v.make_view(canvas_rect());
    drag_on(&mut v, (300.0, 0.0), (500.0, 0.0), false);
    let _ = surface;
    assert_eq!(v.presses.len(), 2, "one stroke became two");
    let end = v.points[v.points.len() - 1];
    assert_eq!(
        (end.x, end.y),
        (800.0, 0.0),
        "what's after the gap doesn't move"
    );
    v.undo();
    assert_eq!(v.presses.len(), 1, "one undo restores it all");
}

#[test]
fn the_eraser_removes_a_click_it_touches() {
    let r = add_press(
        &circle(),
        Input::Key(Key::from_name("KeyE").unwrap()),
        400_000,
        100_000,
    )
    .unwrap();
    let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
    v.tool = Tool::Eraser;
    let at = exact_position_at(&v.points, 400_000);
    click_on(&mut v, at);
    assert!(v.presses.len() < 2, "{:?}", v.presses);
}

#[test]
fn a_waiting_question_blocks_drawing_and_shortcuts() {
    let mut v = view();
    v.set_paused(true);
    let before = v.recording.clone();
    v.tool = Tool::Pen;
    drag_on(&mut v, (0.0, 0.0), (50.0, 50.0), false);
    click_on(&mut v, (0.0, 0.0));
    assert_eq!(v.recording, before);

    v.apply(drag_path(&before, false, 10, 5.0, 5.0, 3));
    let edited = v.recording.clone();
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let input = egui::RawInput {
        events: vec![
            key(egui::Key::Z, egui::Modifiers::COMMAND),
            key(egui::Key::S, egui::Modifiers::COMMAND),
            key(egui::Key::E, egui::Modifiers::NONE),
            key(egui::Key::Space, egui::Modifiers::NONE),
        ],
        ..Default::default()
    };
    let _ = egui::Context::default().run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let mut action = None;
            v.shortcuts(ui, &mut action, false);
            assert!(action.is_none(), "no save");
        });
    });
    assert_eq!(v.recording, edited, "no undo");
    assert!(
        v.tool == Tool::Pen && !v.playing,
        "no tool change or preview"
    );
}

#[test]
fn locked_views_do_not_edit() {
    let mut v = view();
    v.set_locked(true);
    v.tool = Tool::Pen;
    let before = v.recording.clone();
    drag_on(&mut v, (0.0, 0.0), (50.0, 50.0), false);
    click_on(&mut v, (0.0, 0.0));
    assert_eq!(v.recording, before);
}

#[test]
fn remove_jitter_is_undoable_and_says_when_theres_nothing_to_do() {
    let mut v = AmendView::new(
        "p".into(),
        Recording {
            header: follow_core::recording::Header::new(false),
            events: vec![],
        },
        MouseMode::Relative,
        true,
    );
    v.remove_jitter(Smoothing::Medium);
    assert!(v
        .note
        .as_deref()
        .is_some_and(|n| n.contains("no mouse movement")));
    let mut v = view();
    let original = v.recording.clone();
    v.remove_jitter(Smoothing::Strong);
    assert!(v.is_dirty());
    v.undo();
    assert_eq!(v.recording, original);
}

#[test]
fn tracker_tells_clicks_from_drags() {
    let mut t = PointerTracker::default();
    t.press(Pos2::new(10.0, 10.0));
    let m = t.moved(Pos2::new(11.0, 10.0), false);
    assert!(!m.started && !m.dragging);
    assert!(t.release(Pos2::new(11.0, 10.0)).clicked);

    t.press(Pos2::new(10.0, 10.0));
    let m = t.moved(Pos2::new(30.0, 10.0), true);
    assert!(m.started && m.dragging && m.shift);
    let m = t.moved(Pos2::new(35.0, 10.0), false);
    assert!(!m.started && m.dragging);
    assert_eq!(m.delta, Vec2::new(5.0, 0.0));
    let r = t.release(Pos2::new(35.0, 10.0));
    assert!(r.stopped && !r.clicked);

    let hover = t.moved(Pos2::new(1.0, 1.0), false);
    assert!(!hover.dragging && !hover.started);
}

/// The overlay's toolbar in its window: the text on it, and where it ends.
fn overlay_tools(v: &mut AmendView) -> (Vec<String>, f32) {
    let size = Vec2::from(AmendView::TOOLS_SIZE);
    let ctx = egui::Context::default();
    let (mut texts, mut bottom) = (Vec::new(), 0.0);
    for _ in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(theme::filled_panel(ctx))
                .show(ctx, |ui| {
                    let (mut mode, mut opacity) = (OverlayMode::Edit, 0.6);
                    v.overlay_tools(
                        ui,
                        &mut mode,
                        &mut opacity,
                        "Drag empty space to move the drawing to where it'll start.",
                    );
                    bottom = ui.min_rect().bottom();
                });
        });
        texts = output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
    }
    (texts, bottom)
}

#[test]
fn the_overlay_toolbar_fits_its_window_with_the_pinning_note() {
    let mut v = view();
    v.tool = Tool::Box;
    v.select_all();
    v.note = Some(super::super::selection_ops::PINNING_NOTE.into());
    let (texts, bottom) = overlay_tools(&mut v);
    assert!(texts.iter().any(|t| t == "Pin to screen"));
    let height = AmendView::TOOLS_SIZE[1];
    assert!(bottom <= height, "{bottom} is past the window's {height}");
}

#[test]
fn the_overlay_toolbar_offers_pin_to_screen_once() {
    let end = circle().duration_us();
    for selected in [None, Some(0..end), Some(end / 2..end)] {
        let mut v = view();
        v.tool = Tool::Box;
        if let Some(r) = selected.clone() {
            v.selection = Selection::new(vec![r], end);
        }
        let (texts, _) = overlay_tools(&mut v);
        let pins = texts.iter().filter(|t| *t == "Pin to screen").count();
        assert_eq!(pins, 1, "with {selected:?} selected");
    }
}

#[test]
fn arrowheads_dont_make_room_for_labels_that_come_and_go() {
    let end = circle().duration_us();
    let key = Input::Key(Key::from_name("ContextMenu").unwrap());
    for at in (1..40).map(|i| end * i / 40) {
        let arrows = |hover: bool| {
            let r = add_press(&circle(), key, at, 10_000).unwrap();
            let mut v = AmendView::new("p".into(), r, MouseMode::Relative, true);
            v.labels = Labels::NearPointer;
            let surface = v.make_view(canvas_rect());
            if hover {
                let p = exact_position_at(&v.points, at);
                v.hover = Some(surface.to_screen(p.0, p.1));
            }
            let scene = v.scene(&surface);
            let labelled = scene.items.iter().any(|i| matches!(i, Item::Label { .. }));
            assert_eq!(labelled, hover);
            scene
                .items
                .into_iter()
                .filter_map(|i| match i {
                    Item::Arrow { points, .. } => Some(points),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(arrows(true), arrows(false), "a press at {at}");
    }
}
