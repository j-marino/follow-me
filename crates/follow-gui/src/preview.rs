//! Small previews of what plays, in Math steps and Chain: the mouse's path, and
//! whether a loop drifts.

use crate::arrows::{Frame, Layout, Obstacles, Run, Waypoint};
use crate::scene::{Item, Rgba, Scene};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use follow_core::event::InputEvent;
use follow_core::recording::Recording;

const MAX_PATH_POINTS: usize = 4000;
const PATH_WIDTH: f32 = 1.5;
const PATH_COLOUR: Rgba = [110, 180, 120, 255];

#[derive(Debug, Default, PartialEq)]
pub struct Analysis {
    pub duration_us: u64,
    /// Mouse positions relative to the start.
    pub path: Vec<(f32, f32)>,
    /// Where relative motion ends up after one loop.
    pub net: (i64, i64),
}

/// Drift in words, such as "240 right, 24 down".
pub fn describe_net(net: (i64, i64)) -> String {
    let horizontal = if net.0 < 0 { "left" } else { "right" };
    let vertical = if net.1 < 0 { "up" } else { "down" };
    match net {
        (0, y) => format!("{} {vertical}", y.abs()),
        (x, 0) => format!("{} {horizontal}", x.abs()),
        (x, y) => format!("{} {horizontal}, {} {vertical}", x.abs(), y.abs()),
    }
}

/// Keeps roughly `limit` items, always including the last.
fn thin<T: Copy>(items: Vec<T>, limit: usize) -> Vec<T> {
    if items.len() <= limit {
        return items;
    }
    let stride = items.len().div_ceil(limit);
    let last = items[items.len() - 1];
    let mut out: Vec<T> = items.into_iter().step_by(stride).collect();
    out.push(last);
    out
}

pub fn analyse(recording: &Recording) -> Analysis {
    let duration_us = recording.duration_us();
    let mut rel_path = vec![(0f32, 0f32)];
    let mut abs_path: Vec<(f32, f32)> = Vec::new();
    let (mut x, mut y) = (0i64, 0i64);

    for e in &recording.events {
        match e.event {
            InputEvent::MoveRel { dx, dy } if (dx, dy) != (0, 0) => {
                x += i64::from(dx);
                y += i64::from(dy);
                rel_path.push((x as f32, y as f32));
            }
            InputEvent::MoveAbs { x, y } => abs_path.push((x as f32, y as f32)),
            _ => {}
        }
    }

    // A recording with only absolute positions still has a path to show.
    let path = if rel_path.len() > 1 || abs_path.is_empty() {
        rel_path
    } else {
        let (ox, oy) = abs_path[0];
        abs_path.iter().map(|(px, py)| (px - ox, py - oy)).collect()
    };
    Analysis {
        duration_us,
        path: thin(path, MAX_PATH_POINTS),
        net: (x, y),
    }
}

pub fn path_ui(ui: &mut egui::Ui, analysis: &Analysis, size: f32, arrows: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    if analysis.path.len() < 2 {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "no mouse motion",
            FontId::proportional(13.0),
            ui.visuals().weak_text_color(),
        );
        return;
    }
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for &(x, y) in &analysis.path {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let span = (max_x - min_x).max(max_y - min_y).max(1.0);
    let scale = (size - 24.0) / span;
    let centre = Pos2::new((min_x + max_x) / 2.0, (min_y + max_y) / 2.0);
    let to_screen = |(x, y): (f32, f32)| {
        rect.center() + Vec2::new((x - centre.x) * scale, (y - centre.y) * scale)
    };
    let points: Vec<Pos2> = analysis.path.iter().map(|&p| to_screen(p)).collect();
    painter.add(Shape::line(
        points.clone(),
        Stroke::new(
            PATH_WIDTH,
            Color32::from_rgb(PATH_COLOUR[0], PATH_COLOUR[1], PATH_COLOUR[2]),
        ),
    ));
    if arrows {
        path_arrows(rect, &points).paint(&painter, 1.0);
    }
    painter.circle_filled(points[0], 4.0, Color32::from_rgb(80, 200, 90));
    painter.circle_stroke(
        points[points.len() - 1],
        6.0,
        Stroke::new(1.5_f32, Color32::from_rgb(230, 90, 80)),
    );
}

/// The same arrowheads as the editor's, for a small path preview.
fn path_arrows(visible: Rect, points: &[Pos2]) -> Scene {
    // These previews don't play or get dragged, so the order does as the time.
    let run = Run {
        points: points
            .iter()
            .enumerate()
            .map(|(i, &at)| Waypoint { at, t: i as u64 })
            .collect(),
        width: PATH_WIDTH,
    };
    let frame = Frame {
        visible,
        origin: visible.min,
        scale: 1.0,
        revision: 0,
    };
    let items = Layout::default()
        .update(&[run], frame, false, || Obstacles {
            marks: points
                .first()
                .into_iter()
                .chain(points.last())
                .copied()
                .collect(),
            labels: Vec::new(),
        })
        .into_iter()
        .map(|arrow| Item::Arrow {
            points: arrow.triangle(),
            colour: PATH_COLOUR,
        })
        .collect();
    Scene { items }
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::TimedEvent;
    use follow_core::math::{compile, Step};
    use follow_core::recording::Header;

    fn rec(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header::new(false),
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }

    #[test]
    fn net_shows_drift_and_a_circle_has_none() {
        let a = analyse(&rec(vec![
            (0, InputEvent::MoveRel { dx: 5, dy: 1 }),
            (1, InputEvent::MoveRel { dx: 2, dy: -3 }),
        ]));
        assert_eq!(a.net, (7, -2));
        assert_eq!(a.path, vec![(0.0, 0.0), (5.0, 1.0), (7.0, -2.0)]);

        let circle = Step::Circle {
            radius: 50.0,
            turns: 1.0,
            start_degrees: 0.0,
            clockwise: true,
            duration: "1s".into(),
        };
        let a = analyse(&compile(&[circle], None).unwrap());
        assert_eq!(a.net, (0, 0));
        assert_eq!(a.path.first(), a.path.last());
    }

    #[test]
    fn absolute_only_recordings_still_have_a_path() {
        let a = analyse(&rec(vec![
            (0, InputEvent::MoveAbs { x: 100, y: 100 }),
            (1, InputEvent::MoveAbs { x: 130, y: 90 }),
        ]));
        assert_eq!(a.path, vec![(0.0, 0.0), (30.0, -10.0)]);
    }

    #[test]
    fn long_paths_are_thinned_but_keep_the_end() {
        let events = (0..100_000)
            .map(|i| (i, InputEvent::MoveRel { dx: 1, dy: 0 }))
            .collect();
        let a = analyse(&rec(events));
        assert!(a.path.len() <= MAX_PATH_POINTS + 1);
        assert_eq!(a.path.last(), Some(&(100_000.0, 0.0)));
        assert_eq!(a.net, (100_000, 0));
    }

    #[test]
    fn drift_reads_naturally() {
        assert_eq!(describe_net((240, 24)), "240 right, 24 down");
        assert_eq!(describe_net((-5, -7)), "5 left, 7 up");
        assert_eq!(describe_net((-5, 0)), "5 left");
        assert_eq!(describe_net((0, 3)), "3 down");
    }

    #[test]
    fn path_previews_show_which_way_the_mouse_moves() {
        let a = analyse(&rec(vec![(1, InputEvent::MoveRel { dx: -300, dy: 0 })]));
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| path_ui(ui, &a, 260.0, true));
        });
        let heads: Vec<&Vec<Pos2>> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Path(p) if p.closed && p.points.len() == 3 => Some(&p.points),
                _ => None,
            })
            .collect();
        assert!(!heads.is_empty());
        assert!(heads.iter().all(|p| p[0].x < p[1].x && p[0].x < p[2].x));
    }
}
