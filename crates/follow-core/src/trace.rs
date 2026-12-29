//! Turns a PNG with a transparent background into a script: whatever is drawn
//! on it is thinned to one-pixel lines, which the mouse then follows.

use crate::event::{InputEvent, MouseButton, TimedEvent};
use crate::math::MOTION_INTERVAL_US;
use crate::recording::{Header, Recording};
use anyhow::{bail, Context, Result};

/// Pixels at least this opaque count as drawn.
const ALPHA_THRESHOLD: u8 = 128;
/// Above this share of opaque pixels, there's no usable transparent background.
const MAX_COVERAGE: f64 = 0.6;
const MAX_PIXELS: u64 = 100_000_000;
/// Shorter marks are treated as stray specks.
const MIN_STROKE_PIXELS: usize = 3;
/// Side branches shorter than this are roughness left over from thinning.
const MAX_SPUR_PIXELS: usize = 6;
/// How far a simplified line may stray from the drawn one, in pixels.
const SIMPLIFY_TOLERANCE: f64 = 0.8;
/// Stops a huge drawing at a very slow speed from exhausting memory.
const MAX_EVENTS: u64 = 2_000_000;
/// Above this relative speed, Windows may accelerate movement (see the README).
pub const SAFE_RELATIVE_SPEED: f64 = 600.0;

/// Where a traced script plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    /// Starts at wherever the pointer is. For games.
    FromCursor,
    /// Image pixels are screen pixels, plus an offset for where the image's
    /// top-left corner sits on the desktop.
    Screen { x: i32, y: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TraceOptions {
    /// Pointer speed in pixels (or mouse counts) per second.
    pub speed: f64,
    /// A mouse button to hold while following each line.
    pub press: Option<MouseButton>,
    pub placement: Placement,
}

impl Default for TraceOptions {
    fn default() -> Self {
        TraceOptions {
            speed: 500.0,
            press: None,
            placement: Placement::FromCursor,
        }
    }
}

/// Which pixels are drawn.
pub struct Mask {
    width: usize,
    height: usize,
    set: Vec<bool>,
}

impl Mask {
    fn at(&self, x: i64, y: i64) -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < self.width
            && (y as usize) < self.height
            && self.set[y as usize * self.width + x as usize]
    }

    fn clear(&mut self, x: i64, y: i64) {
        self.set[y as usize * self.width + x as usize] = false;
    }

    /// How many drawn pixels touch this one.
    fn degree(&self, x: i64, y: i64) -> usize {
        NEIGHBOURS
            .iter()
            .filter(|(dx, dy)| self.at(x + dx, y + dy))
            .count()
    }

    /// Row by row, which `remove_corners` relies on.
    fn drawn(&self) -> Vec<(i64, i64)> {
        (0..self.height as i64)
            .flat_map(|y| (0..self.width as i64).map(move |x| (x, y)))
            .filter(|&(x, y)| self.at(x, y))
            .collect()
    }

    pub fn count(&self) -> usize {
        self.set.iter().filter(|s| **s).count()
    }
}

pub fn decode_png(bytes: &[u8]) -> Result<Mask> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Also expands palette transparency into an alpha channel.
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .context("this isn't a readable PNG file")?;
    let (width, height) = {
        let info = reader.info();
        (info.width as usize, info.height as usize)
    };
    if width as u64 * height as u64 > MAX_PIXELS {
        bail!("this image is {width}x{height}, which is too large; the limit is 100 megapixels");
    }
    let size = reader
        .output_buffer_size()
        .context("this image is too large to read")?;
    let mut buffer = vec![0; size];
    let frame = reader
        .next_frame(&mut buffer)
        .context("this PNG file is damaged")?;
    let channels = frame.color_type.samples();
    if !matches!(channels, 2 | 4) {
        bail!("this PNG has no transparency; save it with a transparent background");
    }
    let stride = frame.line_size;
    let mut set = vec![false; width * height];
    for y in 0..height {
        let row = &buffer[y * stride..y * stride + width * channels];
        for x in 0..width {
            set[y * width + x] = row[x * channels + channels - 1] >= ALPHA_THRESHOLD;
        }
    }
    let mask = Mask { width, height, set };
    let drawn = mask.count();
    if drawn == 0 {
        bail!("this image is completely transparent, so there's nothing to follow");
    }
    if drawn as f64 / (width * height) as f64 > MAX_COVERAGE {
        bail!("most of this image is opaque; it needs thin lines on a transparent background");
    }
    Ok(mask)
}

const NEIGHBOURS: [(i64, i64); 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];

/// Zhang-Suen thinning: reduces thick lines to one pixel wide, down their middle.
/// Only looks at drawn pixels, as most of an image is empty.
fn thin(mask: &mut Mask) {
    let mut pixels = mask.drawn();
    loop {
        let mut changed = false;
        for pass in 0..2 {
            let mut doomed = Vec::new();
            for &(x, y) in &pixels {
                let n: Vec<bool> = NEIGHBOURS
                    .iter()
                    .map(|(dx, dy)| mask.at(x + dx, y + dy))
                    .collect();
                let count = n.iter().filter(|v| **v).count();
                if !(2..=6).contains(&count) {
                    continue;
                }
                let transitions = (0..8).filter(|&i| !n[i] && n[(i + 1) % 8]).count();
                if transitions != 1 {
                    continue;
                }
                let (p2, p4, p6, p8) = (n[0], n[2], n[4], n[6]);
                let ok = if pass == 0 {
                    !(p4 && p6 && (p2 || p8))
                } else {
                    !(p2 && p8 && (p4 || p6))
                };
                if ok {
                    doomed.push((x, y));
                }
            }
            changed |= !doomed.is_empty();
            for &(x, y) in &doomed {
                mask.clear(x, y);
            }
        }
        if !changed {
            return;
        }
        pixels.retain(|&(x, y)| mask.at(x, y));
    }
}

/// Thinning can leave staircase corners, where a pixel joins two others that
/// already touch diagonally. They look like junctions, so remove them.
fn remove_corners(mask: &mut Mask) {
    // Each removal changes what the next pixel sees.
    for (x, y) in mask.drawn() {
        let corner = [(1, 1), (1, -1), (-1, 1), (-1, -1)]
            .iter()
            .any(|(h, v)| mask.at(x + h, y) && mask.at(x, y + v) && !mask.at(x - h, y - v));
        if corner {
            mask.clear(x, y);
        }
    }
}

/// Removes short side branches: from each line end, walks to the first junction
/// and, if that's close, erases the way there. A stand-alone short line has no
/// junction, so it's left for the stroke filter to judge.
fn prune_spurs(mask: &mut Mask) {
    let mut ends = mask.drawn();
    ends.retain(|&(x, y)| mask.degree(x, y) == 1);
    for (sx, sy) in ends {
        let mut walked = vec![(sx, sy)];
        let (mut x, mut y) = (sx, sy);
        let reached_junction = loop {
            if walked.len() > MAX_SPUR_PIXELS {
                break false;
            }
            let next: Vec<(i64, i64)> = NEIGHBOURS
                .iter()
                .map(|(dx, dy)| (x + dx, y + dy))
                .filter(|&(nx, ny)| mask.at(nx, ny) && !walked.contains(&(nx, ny)))
                .collect();
            match next.as_slice() {
                [] => break false,
                [only] => {
                    if mask.degree(only.0, only.1) >= 3 {
                        break true;
                    }
                    (x, y) = *only;
                    walked.push(*only);
                }
                _ => break true,
            }
        };
        if reached_junction {
            for (px, py) in walked {
                mask.clear(px, py);
            }
        }
    }
}

type Stroke = Vec<(i64, i64)>;

/// Follows the one-pixel lines, carrying straight on through junctions where it
/// can, and returns each as a list of pixels.
fn follow_lines(mask: &Mask) -> Vec<Stroke> {
    let index = |x: i64, y: i64| y as usize * mask.width + x as usize;
    let mut visited = vec![false; mask.set.len()];
    let pixels = mask.drawn();
    // Line ends first, so lines are followed end to end, then whatever's left,
    // which is closed loops.
    let ends = pixels.iter().filter(|&&(x, y)| mask.degree(x, y) == 1);
    let starts = ends.chain(&pixels).copied();

    let mut strokes = Vec::new();
    for (sx, sy) in starts {
        if visited[index(sx, sy)] {
            continue;
        }
        let mut stroke = vec![(sx, sy)];
        visited[index(sx, sy)] = true;
        let (mut x, mut y) = (sx, sy);
        let mut heading = (0i64, 0i64);
        loop {
            let next = NEIGHBOURS
                .iter()
                .filter(|(dx, dy)| mask.at(x + dx, y + dy) && !visited[index(x + dx, y + dy)])
                // Straightest first, then orthogonal steps over diagonal ones,
                // which avoids skipping corner pixels.
                .max_by_key(|(dx, dy)| (dx * heading.0 + dy * heading.1, -(dx.abs() + dy.abs())));
            let Some(&(dx, dy)) = next else {
                break;
            };
            x += dx;
            y += dy;
            heading = (dx, dy);
            visited[index(x, y)] = true;
            stroke.push((x, y));
        }
        // Joins the line's end to what it ran into: a junction, or its own start
        // if it's a closed loop.
        let previous = stroke.len().checked_sub(2).map(|i| stroke[i]);
        let join = NEIGHBOURS
            .iter()
            .map(|(dx, dy)| (x + dx, y + dy))
            .filter(|&(nx, ny)| mask.at(nx, ny) && Some((nx, ny)) != previous)
            .filter(|p| stroke.len() > 3 && *p == (sx, sy) || !stroke.contains(p))
            .max_by_key(|p| *p == (sx, sy));
        if let Some(p) = join {
            stroke.push(p);
        }
        strokes.push(stroke);
    }
    strokes.retain(|s| s.len() >= MIN_STROKE_PIXELS);
    strokes
}

fn distance_to_segment(p: (i64, i64), a: (i64, i64), b: (i64, i64)) -> f64 {
    let (ax, ay, bx, by, px, py) = (
        a.0 as f64, a.1 as f64, b.0 as f64, b.1 as f64, p.0 as f64, p.1 as f64,
    );
    let (dx, dy) = (bx - ax, by - ay);
    let len = dx * dx + dy * dy;
    if len == 0.0 {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len).clamp(0.0, 1.0);
    (px - (ax + t * dx)).hypot(py - (ay + t * dy))
}

/// Douglas-Peucker: keeps only the corners, which removes pixel stair-steps.
fn simplify(stroke: &Stroke) -> Stroke {
    if stroke.len() < 3 {
        return stroke.clone();
    }
    let mut keep = vec![false; stroke.len()];
    let last = stroke.len() - 1;
    keep[0] = true;
    keep[last] = true;
    let mut stack = vec![(0, last)];
    while let Some((a, b)) = stack.pop() {
        let mut furthest = (0.0, a);
        for i in a + 1..b {
            let d = distance_to_segment(stroke[i], stroke[a], stroke[b]);
            if d > furthest.0 {
                furthest = (d, i);
            }
        }
        if furthest.0 > SIMPLIFY_TOLERANCE {
            keep[furthest.1] = true;
            stack.push((a, furthest.1));
            stack.push((furthest.1, b));
        } else if stroke[a] == stroke[b] && b > a + 2 {
            // A closed loop has no distance from a point to its own ends until
            // it's split somewhere.
            let middle = (a + b) / 2;
            keep[middle] = true;
            stack.push((a, middle));
            stack.push((middle, b));
        }
    }
    stroke
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// Puts lines in a short travelling order, flipping them where that helps.
fn order(mut strokes: Vec<Stroke>) -> Vec<Stroke> {
    let mut out = Vec::with_capacity(strokes.len());
    let mut at = (0i64, 0i64);
    let far = |a: (i64, i64), b: (i64, i64)| (a.0 - b.0).pow(2) + (a.1 - b.1).pow(2);
    while !strokes.is_empty() {
        let (index, flip) = strokes
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let (first, last) = (far(at, s[0]), far(at, s[s.len() - 1]));
                (i, last < first, first.min(last))
            })
            .min_by_key(|(.., d)| *d)
            .map(|(i, flip, _)| (i, flip))
            .expect("strokes isn't empty");
        let mut stroke = strokes.swap_remove(index);
        if flip {
            stroke.reverse();
        }
        at = stroke[stroke.len() - 1];
        out.push(stroke);
    }
    out
}

/// The lines drawn on an image, in the order they'll be followed.
pub fn trace(mut mask: Mask) -> Vec<Stroke> {
    thin(&mut mask);
    remove_corners(&mut mask);
    prune_spurs(&mut mask);
    remove_corners(&mut mask);
    let lines = follow_lines(&mask);
    order(lines.iter().map(simplify).collect())
}

/// Builds moves along straight runs between points, at a steady speed.
struct Writer {
    events: Vec<TimedEvent>,
    t: u64,
    /// Position in `f64`, as rounding happens on the running total.
    at: (f64, f64),
    sent: (i64, i64),
    speed: f64,
    absolute: bool,
}

impl Writer {
    fn move_to(&mut self, to: (f64, f64)) -> Result<()> {
        let length = (to.0 - self.at.0).hypot(to.1 - self.at.1);
        let interval = MOTION_INTERVAL_US as f64 / 1e6;
        let steps = (length / (self.speed * interval)).ceil().max(1.0) as u64;
        if self.events.len() as u64 + steps > MAX_EVENTS {
            bail!("this drawing makes too many events at this speed; raise the speed or use a smaller image");
        }
        let from = self.at;
        for i in 1..=steps {
            let f = i as f64 / steps as f64;
            let (x, y) = (from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f);
            let target = (x.round() as i64, y.round() as i64);
            self.t += MOTION_INTERVAL_US;
            let delta = (target.0 - self.sent.0, target.1 - self.sent.1);
            if delta == (0, 0) {
                continue;
            }
            let event = if self.absolute {
                InputEvent::MoveAbs {
                    x: target.0 as i32,
                    y: target.1 as i32,
                }
            } else {
                InputEvent::MoveRel {
                    dx: delta.0 as i32,
                    dy: delta.1 as i32,
                }
            };
            self.sent = target;
            self.events.push(TimedEvent { t: self.t, event });
        }
        self.at = to;
        Ok(())
    }

    fn button(&mut self, button: Option<MouseButton>, down: bool) {
        if let Some(button) = button {
            self.t += MOTION_INTERVAL_US;
            self.events.push(TimedEvent {
                t: self.t,
                event: InputEvent::Button { button, down },
            });
        }
    }
}

/// Without `supports_absolute`, a screen placement is homed, as absolute
/// recordings are on Wayland.
pub fn to_recording(
    strokes: &[Stroke],
    options: &TraceOptions,
    supports_absolute: bool,
) -> Result<Recording> {
    if !(options.speed.is_finite() && options.speed >= 1.0) {
        bail!("speed must be at least 1");
    }
    let Some(first) = strokes.first().and_then(|s| s.first()) else {
        bail!("no lines were found in this image");
    };
    let (offset, absolute, homed, start) = match options.placement {
        Placement::FromCursor => ((-first.0, -first.1), false, false, (0.0, 0.0)),
        Placement::Screen { x, y } if supports_absolute => {
            let at = (
                (first.0 + i64::from(x)) as f64,
                (first.1 + i64::from(y)) as f64,
            );
            ((i64::from(x), i64::from(y)), true, false, at)
        }
        Placement::Screen { x, y } => ((i64::from(x), i64::from(y)), false, true, (0.0, 0.0)),
    };
    let mut w = Writer {
        events: Vec::new(),
        t: 0,
        at: start,
        sent: (start.0 as i64, start.1 as i64),
        speed: options.speed,
        absolute,
    };
    if absolute {
        w.events.push(TimedEvent {
            t: 0,
            event: InputEvent::MoveAbs {
                x: start.0 as i32,
                y: start.1 as i32,
            },
        });
    }
    for stroke in strokes {
        let point = |p: &(i64, i64)| ((p.0 + offset.0) as f64, (p.1 + offset.1) as f64);
        w.move_to(point(&stroke[0]))?;
        w.button(options.press, true);
        for p in &stroke[1..] {
            w.move_to(point(p))?;
        }
        w.button(options.press, false);
    }
    Ok(Recording {
        header: Header::new(homed),
        events: w.events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::amend::{path, PathPoint};

    /// Encodes an RGBA image where `drawn` says which pixels are opaque.
    fn png_of(width: u32, height: u32, drawn: impl Fn(u32, u32) -> bool) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let mut data = Vec::new();
            for y in 0..height {
                for x in 0..width {
                    let a = if drawn(x, y) { 255 } else { 0 };
                    data.extend_from_slice(&[10, 20, 30, a]);
                }
            }
            writer.write_image_data(&data).unwrap();
        }
        out
    }

    fn strokes_of(png: &[u8]) -> Vec<Stroke> {
        trace(decode_png(png).unwrap())
    }

    fn points(strokes: &[Stroke], options: &TraceOptions) -> Vec<PathPoint> {
        let r = to_recording(strokes, options, true).unwrap();
        let absolute = matches!(options.placement, Placement::Screen { .. });
        path(&r, absolute)
    }

    #[test]
    fn a_thin_straight_line_becomes_two_points() {
        let s = strokes_of(&png_of(200, 50, |x, y| y == 20 && (30..150).contains(&x)));
        assert_eq!(s, vec![vec![(30, 20), (149, 20)]]);
    }

    #[test]
    fn a_thick_line_thins_down_its_middle() {
        let s = strokes_of(&png_of(200, 50, |x, y| {
            (15..=25).contains(&y) && (30..170).contains(&x)
        }));
        assert_eq!(s.len(), 1);
        for (x, y) in &s[0] {
            assert!((18..=22).contains(y), "({x},{y}) isn't near the middle");
        }
        let (a, b) = (s[0][0], s[0][s[0].len() - 1]);
        assert!(a.0.abs_diff(b.0) > 110, "the length survives: {a:?} {b:?}");
    }

    #[test]
    fn a_drawn_circle_becomes_one_closed_loop_of_the_right_size() {
        let (cx, cy, r) = (100.0f64, 100.0f64, 70.0f64);
        let s = strokes_of(&png_of(200, 200, |x, y| {
            let d = (x as f64 - cx).hypot(y as f64 - cy);
            (d - r).abs() <= 2.0
        }));
        assert_eq!(s.len(), 1, "one loop, not pieces");
        let (first, last) = (s[0][0], s[0][s[0].len() - 1]);
        assert!(
            first.0.abs_diff(last.0) <= 1 && first.1.abs_diff(last.1) <= 1,
            "{first:?} {last:?}"
        );
        for (x, y) in &s[0] {
            let d = (*x as f64 - cx).hypot(*y as f64 - cy);
            assert!((d - r).abs() < 3.0, "({x},{y}) is {d} from the centre");
        }
        assert!(s[0].len() > 8, "keeps enough corners to stay round");
    }

    #[test]
    fn separate_lines_are_separate_and_in_a_short_order() {
        let s = strokes_of(&png_of(300, 100, |x, y| {
            y == 50 && ((10..90).contains(&x) || (200..280).contains(&x))
        }));
        assert_eq!(s.len(), 2);
        assert!(s[0][0].0 < 100, "starts with the nearer line");
        assert!(
            s[0][0].0 < s[0][1].0 && s[1][0].0 < s[1][1].0,
            "flows left to right: {s:?}"
        );
    }

    #[test]
    fn a_branch_is_followed_and_joins_up() {
        // A T shape.
        let s = strokes_of(&png_of(120, 120, |x, y| {
            (y == 20 && (10..110).contains(&x)) || (x == 60 && (20..100).contains(&y))
        }));
        assert_eq!(s.len(), 2, "{s:?}");
        let touching = s
            .iter()
            .flatten()
            .filter(|p| p.0.abs_diff(60) <= 1 && p.1.abs_diff(20) <= 1)
            .count();
        assert!(touching >= 1, "the stem reaches the bar: {s:?}");
    }

    #[test]
    fn specks_are_ignored() {
        let s = strokes_of(&png_of(100, 100, |x, y| {
            (x == 50 && y == 50) || (y == 10 && (10..80).contains(&x))
        }));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn bad_images_get_clear_errors() {
        let err = |b: &[u8]| format!("{:#}", decode_png(b).err().unwrap());
        assert!(err(b"not a png").contains("readable"));
        assert!(err(&png_of(10, 10, |_, _| false)).contains("completely transparent"));
        assert!(err(&png_of(10, 10, |_, _| true)).contains("transparent background"));

        let mut opaque = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut opaque, 4, 4);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[9; 48])
                .unwrap();
        }
        assert!(err(&opaque).contains("transparency"));
    }

    #[test]
    fn an_image_over_100_megapixels_is_refused_before_it_is_read() {
        // The start of the data is all there is, as the size is refused first.
        let mut big = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut big, 20_000, 5_001);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_chunk(png::chunk::IDAT, &[0x78, 0x9c]).unwrap();
        }
        let err = format!("{:#}", decode_png(&big).err().unwrap());
        assert!(err.contains("the limit is 100 megapixels"), "{err}");
    }

    #[test]
    fn from_cursor_starts_at_zero_and_keeps_the_drawn_size_exactly() {
        let s: Vec<Stroke> = vec![vec![(100, 50), (300, 50), (300, 150)]];
        let p = points(&s, &TraceOptions::default());
        assert_eq!((p[0].x, p[0].y), (0.0, 0.0));
        let end = p[p.len() - 1];
        assert_eq!((end.x, end.y), (200.0, 100.0), "1 image pixel is 1 count");
        assert!(
            p.iter().all(|q| q.x == 200.0 || q.y == 0.0),
            "no corner cutting"
        );
    }

    #[test]
    fn screen_placement_uses_image_pixels_as_screen_pixels() {
        let s: Vec<Stroke> = vec![vec![(100, 50), (140, 50)]];
        let options = TraceOptions {
            placement: Placement::Screen { x: -1920, y: 10 },
            ..Default::default()
        };
        let r = to_recording(&s, &options, true).unwrap();
        assert_eq!(
            r.events[0].event,
            InputEvent::MoveAbs { x: -1820, y: 60 },
            "second monitor to the left"
        );
        assert_eq!(
            r.events.last().unwrap().event,
            InputEvent::MoveAbs { x: -1780, y: 60 }
        );
        assert!(!r.header.homed);
    }

    #[test]
    fn screen_placement_without_absolute_support_travels_from_the_corner() {
        let s: Vec<Stroke> = vec![vec![(100, 50), (140, 50)]];
        let options = TraceOptions {
            placement: Placement::Screen { x: 0, y: 0 },
            ..Default::default()
        };
        let r = to_recording(&s, &options, false).unwrap();
        assert!(r.header.homed);
        let p = path(&r, false);
        assert_eq!((p[p.len() - 1].x, p[p.len() - 1].y), (140.0, 50.0));
    }

    #[test]
    fn button_follows_each_line_and_lifts_to_travel() {
        let s: Vec<Stroke> = vec![vec![(0, 0), (50, 0)], vec![(50, 40), (90, 40)]];
        let options = TraceOptions {
            press: Some(MouseButton::Left),
            ..Default::default()
        };
        let r = to_recording(&s, &options, true).unwrap();
        let (mut x, mut y, mut down, mut drawn) = (0, 0, false, Vec::new());
        for e in &r.events {
            match e.event {
                InputEvent::Button { down: d, .. } => down = d,
                InputEvent::MoveRel { dx, dy } => {
                    x += dx;
                    y += dy;
                    drawn.push((x, y, down));
                }
                _ => {}
            }
        }
        assert!(!down, "nothing left held");
        assert!(
            drawn.iter().filter(|p| p.1 == 40).all(|p| p.2 || p.0 == 50),
            "draws along y=40"
        );
        assert!(
            drawn
                .iter()
                .filter(|p| p.0 == 50 && p.1 > 0 && p.1 < 40)
                .all(|p| !p.2),
            "lifts while travelling"
        );
        assert!(r.events.windows(2).all(|w| w[0].t <= w[1].t));
    }

    #[test]
    fn speed_sets_the_duration_and_is_validated() {
        let s: Vec<Stroke> = vec![vec![(0, 0), (500, 0)]];
        let r = to_recording(&s, &TraceOptions::default(), true).unwrap();
        assert!(
            r.duration_us().abs_diff(1_000_000) < 16_000,
            "500 px at 500/s: {}",
            r.duration_us()
        );
        for speed in [0.0, -5.0, f64::NAN] {
            assert!(to_recording(
                &s,
                &TraceOptions {
                    speed,
                    ..Default::default()
                },
                true
            )
            .is_err());
        }
        let huge: Vec<Stroke> = vec![vec![(0, 0), (100_000, 0)]];
        assert!(to_recording(
            &huge,
            &TraceOptions {
                speed: 1.0,
                ..Default::default()
            },
            true
        )
        .is_err());
        assert!(to_recording(&[], &TraceOptions::default(), true).is_err());
    }

    #[test]
    fn steady_speed_stays_under_the_acceleration_threshold() {
        let s: Vec<Stroke> = vec![vec![(0, 0), (900, 300)]];
        let r = to_recording(
            &s,
            &TraceOptions {
                speed: SAFE_RELATIVE_SPEED,
                ..Default::default()
            },
            true,
        )
        .unwrap();
        for e in &r.events {
            if let InputEvent::MoveRel { dx, dy } = e.event {
                assert!(dx.abs() <= 5 && dy.abs() <= 5, "{dx},{dy}");
            }
        }
    }
}
