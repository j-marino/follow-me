//! Every cache answers as a fresh look would, after each kind of edit.

use super::*;

/// What the caches give, or what working it all out again gives.
#[derive(Debug, PartialEq)]
struct Answers {
    dirty: bool,
    strokes: Vec<Range<u64>>,
    hits: Vec<Option<(usize, Option<f64>)>>,
    focus: Vec<Option<Range<u64>>>,
    whole: Vec<Option<Range<u64>>>,
    bounds: Option<((f64, f64), (f64, f64))>,
    places: Vec<(f64, f64)>,
}

fn press_times(v: &AmendView) -> Vec<u64> {
    v.presses.iter().flat_map(|p| [p.down_t, p.up_t]).collect()
}

fn cached(v: &mut AmendView, view: &View, at: &[Pos2]) -> Answers {
    let (hover, tool) = (v.hover, v.tool);
    let mut answers = Answers {
        dirty: v.is_dirty(),
        strokes: v.strokes().to_vec(),
        hits: at.iter().map(|&p| v.path_hit(view, p)).collect(),
        focus: Vec::new(),
        whole: Vec::new(),
        bounds: v.selection_bounds(),
        places: press_times(v)
            .into_iter()
            .map(|t| v.marker_place(view, t))
            .collect(),
    };
    for &p in at {
        v.hover = Some(p);
        answers.focus.push(v.focused_stroke(view));
        v.tool = Tool::ErasePath;
        answers.whole.push(v.whole_stroke_at(p, view));
        v.tool = tool;
    }
    v.hover = hover;
    answers
}

/// The path hit as it was found before there were caches: every segment.
fn hit_afresh(v: &AmendView, view: &View, pos: Pos2) -> Option<(usize, Option<f64>)> {
    let screen = |i: usize| view.to_screen(v.points[i].x, v.points[i].y);
    let mut best: Option<(usize, f32, f32)> = None;
    for i in 0..v.points.len().saturating_sub(1) {
        let (d, f) = nearest(pos, screen(i), screen(i + 1));
        if d <= GRAB_PX && best.is_none_or(|(_, bd, _)| d < bd) {
            best = Some((i, d, f));
        }
    }
    let (segment, _, f) = best?;
    let (a, b) = (screen(segment), screen(segment + 1));
    if (a - pos).length() <= GRAB_PX && segment > 0 {
        Some((segment, None))
    } else if (b - pos).length() <= GRAB_PX {
        Some((segment + 1, None))
    } else {
        Some((segment, Some(f64::from(f))))
    }
}

fn whole_afresh(
    v: &AmendView,
    view: &View,
    pos: Pos2,
    strokes: &[Range<u64>],
) -> Option<Range<u64>> {
    let near = |r: &Range<u64>| {
        let from = v
            .points
            .partition_point(|p| p.t < r.start)
            .saturating_sub(1);
        let to = v.points.partition_point(|p| p.t < r.end.max(r.start + 1));
        v.points[from..to.min(v.points.len())].windows(2).any(|w| {
            let (a, b) = (
                view.to_screen(w[0].x, w[0].y),
                view.to_screen(w[1].x, w[1].y),
            );
            nearest(pos, a, b).0 <= STROKE_GRAB_PX
        })
    };
    let r = strokes.iter().find(|r| near(r))?;
    let first = v.points.partition_point(|p| p.t < r.start);
    let before = first.checked_sub(1).map_or(0, |i| v.points[i].t);
    let start = v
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

fn afresh(v: &AmendView, view: &View, at: &[Pos2]) -> Answers {
    let strokes = selection::strokes(&v.recording, &v.points);
    let hits: Vec<_> = at.iter().map(|&p| hit_afresh(v, view, p)).collect();
    let focus = hits
        .iter()
        .map(|hit| {
            let (point, split) = (*hit)?;
            let t = v.time_at_hit(point, split);
            strokes.iter().find(|r| r.start <= t && t <= r.end).cloned()
        })
        .collect();
    Answers {
        dirty: v.recording != v.saved || v.mode != v.saved_mode,
        hits,
        focus,
        whole: at
            .iter()
            .map(|&p| whole_afresh(v, view, p, &strokes))
            .collect(),
        strokes,
        bounds: transform::bounds(&v.points, &v.selection, v.recording.duration_us()),
        places: press_times(v)
            .into_iter()
            .map(|t| exact_position_at(&v.points, t))
            .collect(),
    }
}

/// Where to look: on the path's points, between them, and off it.
fn spots(v: &mut AmendView) -> Vec<Pos2> {
    let step = (v.points.len() / 40).max(1);
    let view = v.make_view(canvas_rect());
    let mut out: Vec<Pos2> = v
        .points
        .iter()
        .step_by(step)
        .map(|p| view.to_screen(p.x, p.y))
        .collect();
    let shifted: Vec<Pos2> = out.iter().map(|p| *p + Vec2::new(2.5, -1.5)).collect();
    out.extend(shifted);
    out.extend([Pos2::new(5.0, 5.0), canvas_rect().center()]);
    out
}

/// Asks everything twice, so the grid is made too.
fn warm(v: &mut AmendView, at: &[Pos2]) {
    let view = v.make_view(canvas_rect());
    for _ in 0..2 {
        cached(v, &view, at);
    }
}

fn check(v: &mut AmendView, at: &[Pos2], what: &str) {
    let view = v.make_view(canvas_rect());
    // First where the pointer last was, which the hit was kept for.
    let mut at: Vec<Pos2> = at.last().into_iter().chain(at).copied().collect();
    at.extend(spots(v));
    // Twice: once as the first search after the change, then with the grid.
    for _ in 0..2 {
        let fresh = afresh(v, &view, &at);
        assert_eq!(cached(v, &view, &at), fresh, "after {what}");
    }
    assert!(
        fresh_has_hits(v, &view, &at),
        "after {what}, nothing was under any spot, so this tested little"
    );
}

fn fresh_has_hits(v: &AmendView, view: &View, at: &[Pos2]) -> bool {
    at.iter().any(|&p| hit_afresh(v, view, p).is_some())
}

type Edit = (&'static str, fn(&mut AmendView));

fn select_middle(v: &mut AmendView) {
    let d = v.recording.duration_us();
    v.tool = Tool::Box;
    v.selection = Selection::new(std::iter::once(d / 3..d / 2), d);
}

const EDITS: [Edit; 15] = [
    ("drawing", |v| {
        v.tool = Tool::Pen;
        v.add_stroke(&[(0.0, 0.0), (40.0, 60.0), (120.0, 30.0)]);
    }),
    ("erasing", |v| {
        v.tool = Tool::Eraser;
        let (a, b) = (v.points[40], v.points[60]);
        drag_on(v, (a.x, a.y), (b.x, b.y), false);
    }),
    ("erasing whole strokes", |v| {
        v.tool = Tool::ErasePath;
        let p = v.points[100];
        click_on(v, (p.x, p.y));
    }),
    ("bending the path", |v| {
        v.tool = Tool::Select;
        let p = v.points[150];
        drag_on(v, (p.x, p.y), (p.x + 30.0, p.y - 20.0), false);
    }),
    ("moving", |v| {
        select_middle(v);
        v.shape_by(Affine::translate(30.0, 10.0));
    }),
    ("resizing", |v| {
        select_middle(v);
        v.shape_by(Affine::scale(1.5, 0.5, (0.0, 0.0)));
    }),
    ("resizing all of it", |v| {
        v.select_all();
        v.shape_by(Affine::scale(2.0, 1.5, (0.0, 0.0)));
    }),
    ("dragging the selection's frame", |v| {
        select_middle(v);
        let view = v.make_view(canvas_rect());
        let frame = v.selection_frame(&view).unwrap();
        drag(
            v,
            &view,
            frame.center(),
            frame.center() + Vec2::new(40.0, 25.0),
        );
    }),
    ("cutting", |v| {
        select_middle(v);
        v.erase_selection();
    }),
    ("undo", |v| {
        select_middle(v);
        v.erase_selection();
        v.undo();
    }),
    ("redo", |v| {
        select_middle(v);
        v.erase_selection();
        v.undo();
        v.redo();
    }),
    ("a speed", |v| {
        select_middle(v);
        v.set_speed(2.0);
    }),
    ("a speed and back", |v| {
        select_middle(v);
        v.set_speed(2.0);
        v.set_speed(1.0);
    }),
    ("trimming", |v| {
        let d = v.recording.duration_us() as i64;
        v.trim_to(d / 5..d);
    }),
    ("loading another recording", |v| {
        let mut other = wander(200, false, false);
        other.events.truncate(150);
        v.take_new_recording(other, MouseMode::Relative);
    }),
];

#[test]
fn caches_follow_each_kind_of_edit() {
    for (what, edit) in EDITS {
        let mut v = wandering(false, false);
        let at = spots(&mut v);
        v.select_all();
        warm(&mut v, &at);
        check(&mut v, &at, "opening");
        edit(&mut v);
        assert!(v.error.is_none(), "{what}: {:?}", v.error);
        check(&mut v, &at, what);
    }
}

#[test]
fn caches_follow_edits_in_a_row_and_saving() {
    let mut v = wandering(false, false);
    let at = spots(&mut v);
    for (what, edit) in EDITS {
        warm(&mut v, &at);
        edit(&mut v);
        check(&mut v, &at, what);
        v.mark_saved();
        assert!(!v.is_dirty(), "saved after {what}");
        check(&mut v, &at, what);
        v.undo();
        check(&mut v, &at, &format!("undoing {what} after saving"));
        v.redo();
        check(&mut v, &at, &format!("redoing {what} after saving"));
        v.revert();
        check(&mut v, &at, &format!("reverting {what}"));
    }
}

#[test]
fn caches_follow_pinning_and_its_undo() {
    let (mut v, _) = super::editing::placed_for_pinning();
    v.places_positions = true;
    let at = spots(&mut v);
    warm(&mut v, &at);
    v.pin_to_screen();
    assert!(v.error.is_none(), "{:?}", v.error);
    check(&mut v, &at, "pinning");
    v.undo();
    check(&mut v, &at, "undoing a pin");
    assert!(!v.is_dirty());
    v.redo();
    check(&mut v, &at, "redoing a pin");
}

#[test]
fn undo_back_to_saved_is_clean() {
    let mut v = wandering(false, false);
    let at = spots(&mut v);
    warm(&mut v, &at);
    select_middle(&mut v);
    v.erase_selection();
    assert!(v.is_dirty());
    v.undo();
    assert!(!v.is_dirty(), "back where it was saved");
    v.redo();
    assert!(v.is_dirty());
}

#[test]
fn a_long_script_hits_the_same_with_the_grid() {
    // Enough segments for a grid with many cells, and some long ones.
    let mut v = wandering_for(4000, false, false);
    let view = v.make_view(canvas_rect());
    let mut at = spots(&mut v);
    at.extend((0..40).map(|i| Pos2::new(20.0 * i as f32, 15.0 * i as f32)));
    for zoom in [1.0, 0.1, 7.0, 40.0] {
        v.zoom = zoom;
        let view = v.make_view(canvas_rect());
        for _ in 0..2 {
            assert_eq!(cached(&mut v, &view, &at), afresh(&v, &view, &at), "{zoom}");
        }
    }
    assert!(fresh_has_hits(&v, &view, &at));
}

#[test]
fn the_selections_box_follows_the_selection() {
    let mut v = wandering(false, false);
    let at = spots(&mut v);
    select_middle(&mut v);
    warm(&mut v, &at);
    v.select_all();
    check(&mut v, &at, "selecting all");
    v.selection = Selection::default();
    check(&mut v, &at, "selecting nothing");
}
