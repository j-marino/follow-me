//! The timeline tab: when each input happens, the mouse's path, and whether a
//! loop drifts.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use follow_core::event::{InputEvent, MouseButton};
use follow_core::recording::Recording;
use std::collections::BTreeMap;

const MAX_PATH_POINTS: usize = 4000;
const MAX_TICKS: usize = 2000;
const ROW_HEIGHT: f32 = 20.0;
const LABEL_WIDTH: f32 = 120.0;

/// A row's finished bars, and when its current press began.
type RowBuilder = (Vec<(u64, u64)>, Option<u64>);

#[derive(Debug, Default, PartialEq)]
pub struct Analysis {
    pub duration_us: u64,
    /// One row per key or button: its label and when it's held.
    pub rows: Vec<(String, Vec<(u64, u64)>)>,
    pub move_times: Vec<u64>,
    pub wheel_times: Vec<u64>,
    /// Mouse positions relative to the start.
    pub path: Vec<(f32, f32)>,
    /// Where relative motion ends up after one loop.
    pub net: (i64, i64),
}

fn button_label(b: MouseButton) -> &'static str {
    match b {
        MouseButton::Left => "Mouse left",
        MouseButton::Right => "Mouse right",
        MouseButton::Middle => "Mouse middle",
        MouseButton::Back => "Mouse back",
        MouseButton::Forward => "Mouse forward",
    }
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
    let mut rows: BTreeMap<String, RowBuilder> = BTreeMap::new();
    let mut moves = Vec::new();
    let mut wheel = Vec::new();
    let mut rel_path = vec![(0f32, 0f32)];
    let mut abs_path: Vec<(f32, f32)> = Vec::new();
    let (mut x, mut y) = (0i64, 0i64);

    for e in &recording.events {
        let press = match e.event {
            InputEvent::Key { key, down } => Some((key.to_string(), down)),
            InputEvent::Button { button, down } => Some((button_label(button).to_string(), down)),
            InputEvent::MoveRel { dx, dy } => {
                if dx != 0 || dy != 0 {
                    x += i64::from(dx);
                    y += i64::from(dy);
                    moves.push(e.t);
                    rel_path.push((x as f32, y as f32));
                }
                None
            }
            InputEvent::MoveAbs { x, y } => {
                abs_path.push((x as f32, y as f32));
                None
            }
            InputEvent::Wheel { .. } => {
                wheel.push(e.t);
                None
            }
        };
        if let Some((label, down)) = press {
            let (bars, open) = rows.entry(label).or_default();
            if down {
                open.get_or_insert(e.t);
            } else if let Some(start) = open.take() {
                bars.push((start, e.t));
            }
        }
    }
    let rows = rows
        .into_iter()
        .map(|(label, (mut bars, open))| {
            if let Some(start) = open {
                bars.push((start, duration_us));
            }
            (label, bars)
        })
        .collect();

    // A recording with only absolute positions still has a path to show.
    let path = if rel_path.len() > 1 || abs_path.is_empty() {
        rel_path
    } else {
        let (ox, oy) = abs_path[0];
        abs_path.iter().map(|(px, py)| (px - ox, py - oy)).collect()
    };
    Analysis {
        duration_us,
        rows,
        move_times: thin(moves, MAX_TICKS),
        wheel_times: thin(wheel, MAX_TICKS),
        path: thin(path, MAX_PATH_POINTS),
        net: (x, y),
    }
}

/// The selected part of the timeline, from 0 to 1.
pub struct Trim {
    pub start: f32,
    pub end: f32,
}

impl Default for Trim {
    fn default() -> Self {
        Trim {
            start: 0.0,
            end: 1.0,
        }
    }
}

impl Trim {
    pub fn is_full(&self) -> bool {
        self.start <= 0.0 && self.end >= 1.0
    }
}

pub fn timeline_ui(ui: &mut egui::Ui, analysis: &Analysis, trim: &mut Trim, can_trim: bool) {
    let rows = analysis.rows.len() + 1;
    let height = ROW_HEIGHT * rows as f32 + 26.0;
    let (outer, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let painter = ui.painter_at(outer);
    let visuals = ui.visuals().clone();
    let area = Rect::from_min_max(
        Pos2::new(outer.left() + LABEL_WIDTH, outer.top() + 18.0),
        outer.max,
    );
    let duration = analysis.duration_us.max(1) as f32;
    let x_at = |t: u64| area.left() + area.width() * (t as f32 / duration);
    let text = FontId::proportional(12.0);
    let text_colour = visuals.text_color();

    // Seconds across the top.
    let seconds = analysis.duration_us as f32 / 1e6;
    let step = nice_step(seconds);
    // Enough decimals that marks a fraction of a second apart look different.
    let decimals = if step > 0.0 {
        (-step.log10().floor()).max(0.0) as usize
    } else {
        0
    };
    let mut mark = 0.0;
    while mark <= seconds && step > 0.0 {
        let x = area.left() + area.width() * (mark / seconds.max(f32::EPSILON));
        painter.line_segment(
            [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
            Stroke::new(1.0_f32, visuals.faint_bg_color),
        );
        painter.text(
            Pos2::new(x, outer.top()),
            Align2::LEFT_TOP,
            format!("{mark:.decimals$}s"),
            text.clone(),
            visuals.weak_text_color(),
        );
        mark += step;
    }

    let row_rect = |i: usize| {
        let top = area.top() + ROW_HEIGHT * i as f32;
        (top + 2.0, top + ROW_HEIGHT - 2.0)
    };
    for (i, (label, bars)) in analysis.rows.iter().enumerate() {
        let (top, bottom) = row_rect(i);
        painter.text(
            Pos2::new(outer.left(), top),
            Align2::LEFT_TOP,
            label,
            text.clone(),
            text_colour,
        );
        for &(start, end) in bars {
            let rect = Rect::from_min_max(
                Pos2::new(x_at(start), top),
                Pos2::new(x_at(end).max(x_at(start) + 2.0), bottom),
            );
            painter.rect_filled(rect, 2.0, Color32::from_rgb(70, 130, 200));
        }
    }
    let (top, bottom) = row_rect(analysis.rows.len());
    painter.text(
        Pos2::new(outer.left(), top),
        Align2::LEFT_TOP,
        "Mouse motion",
        text,
        text_colour,
    );
    for &t in &analysis.move_times {
        let x = x_at(t);
        painter.line_segment(
            [Pos2::new(x, top), Pos2::new(x, bottom)],
            Stroke::new(1.0_f32, Color32::from_rgb(110, 180, 120)),
        );
    }
    for &t in &analysis.wheel_times {
        let x = x_at(t);
        painter.line_segment(
            [Pos2::new(x, top), Pos2::new(x, bottom)],
            Stroke::new(1.0_f32, Color32::from_rgb(210, 170, 80)),
        );
    }

    if can_trim {
        let shade = Color32::from_black_alpha(120);
        let sx = area.left() + area.width() * trim.start;
        let ex = area.left() + area.width() * trim.end;
        painter.rect_filled(
            Rect::from_min_max(area.min, Pos2::new(sx, area.bottom())),
            0.0,
            shade,
        );
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(ex, area.top()), area.max),
            0.0,
            shade,
        );
        for (is_start, x) in [(true, sx), (false, ex)] {
            let hit = Rect::from_center_size(
                Pos2::new(x, area.center().y),
                Vec2::new(12.0, area.height()),
            );
            let response = ui
                .interact(hit, ui.id().with(("trim", is_start)), Sense::drag())
                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
            if response.dragged() {
                if let Some(p) = response.interact_pointer_pos() {
                    let f = ((p.x - area.left()) / area.width()).clamp(0.0, 1.0);
                    if is_start {
                        trim.start = f.min(trim.end - 0.001).max(0.0);
                    } else {
                        trim.end = f.max(trim.start + 0.001).min(1.0);
                    }
                }
            }
            painter.line_segment(
                [Pos2::new(x, area.top()), Pos2::new(x, area.bottom())],
                Stroke::new(2.0_f32, Color32::from_rgb(230, 120, 60)),
            );
        }
    }
}

/// A round interval giving around eight marks across the timeline.
fn nice_step(seconds: f32) -> f32 {
    if seconds <= 0.0 {
        return 0.0;
    }
    let rough = seconds / 8.0;
    let magnitude = 10f32.powf(rough.log10().floor());
    let scaled = rough / magnitude;
    let nice = if scaled <= 1.0 {
        1.0
    } else if scaled <= 2.0 {
        2.0
    } else if scaled <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * magnitude
}

pub fn path_ui(ui: &mut egui::Ui, analysis: &Analysis, size: f32) {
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
        Stroke::new(1.5_f32, Color32::from_rgb(110, 180, 120)),
    ));
    painter.circle_filled(points[0], 4.0, Color32::from_rgb(80, 200, 90));
    painter.circle_stroke(
        points[points.len() - 1],
        6.0,
        Stroke::new(1.5_f32, Color32::from_rgb(230, 90, 80)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::TimedEvent;
    use follow_core::keys::Key;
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
    fn held_inputs_become_bars_and_unreleased_ones_run_to_the_end() {
        let w = Key::from_name("KeyW").unwrap();
        let a = analyse(&rec(vec![
            (0, InputEvent::Key { key: w, down: true }),
            (
                100,
                InputEvent::Key {
                    key: w,
                    down: false,
                },
            ),
            (200, InputEvent::Key { key: w, down: true }),
            (
                300,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            ),
            (900, InputEvent::Wheel { dx: 0, dy: 1 }),
        ]));
        assert_eq!(a.duration_us, 900);
        assert_eq!(
            a.rows,
            vec![
                ("KeyW".to_string(), vec![(0, 100), (200, 900)]),
                ("Mouse left".to_string(), vec![(300, 900)]),
            ]
        );
        assert_eq!(a.wheel_times, vec![900]);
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
    fn nice_steps_are_round() {
        assert_eq!(nice_step(0.0), 0.0);
        assert!((nice_step(8.0) - 1.0).abs() < 1e-4);
        assert!((nice_step(60.0) - 10.0).abs() < 1e-3);
    }
}
