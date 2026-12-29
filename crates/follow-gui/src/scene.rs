//! What's drawn for a script, independent of how: egui in the editor and on Linux,
//! and a software image for the layered overlay window on Windows.

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Vec2};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

pub type Rgba = [u8; 4];

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Line {
        points: Vec<[f32; 2]>,
        width: f32,
        colour: Rgba,
    },
    Disc {
        centre: [f32; 2],
        radius: f32,
        colour: Rgba,
    },
    Ring {
        centre: [f32; 2],
        radius: f32,
        width: f32,
        colour: Rgba,
    },
    Polygon {
        points: Vec<[f32; 2]>,
        colour: Rgba,
    },
    /// An arrowhead on a line, tip first. Unlike a polygon it has no outline, so
    /// it reads as part of the line.
    Arrow {
        points: [[f32; 2]; 3],
        colour: Rgba,
    },
    Label {
        at: [f32; 2],
        text: String,
        colour: Rgba,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub items: Vec<Item>,
}

const LABEL_SIZE: f32 = 12.0;
const LABEL_PLATE: Rgba = [20, 22, 26, 190];

fn colour32(c: Rgba, opacity: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], (f32::from(c[3]) * opacity) as u8)
}

impl Scene {
    pub fn paint(&self, painter: &egui::Painter, opacity: f32) {
        let pos = |p: [f32; 2]| Pos2::new(p[0], p[1]);
        for item in &self.items {
            match item {
                Item::Line {
                    points,
                    width,
                    colour,
                } => {
                    painter.add(egui::Shape::line(
                        points.iter().copied().map(pos).collect(),
                        egui::Stroke::new(*width, colour32(*colour, opacity)),
                    ));
                }
                Item::Disc {
                    centre,
                    radius,
                    colour,
                } => {
                    painter.circle_filled(pos(*centre), *radius, colour32(*colour, opacity));
                }
                Item::Ring {
                    centre,
                    radius,
                    width,
                    colour,
                } => {
                    painter.circle_stroke(
                        pos(*centre),
                        *radius,
                        egui::Stroke::new(*width, colour32(*colour, opacity)),
                    );
                }
                Item::Polygon { points, colour } => {
                    painter.add(egui::Shape::convex_polygon(
                        points.iter().copied().map(pos).collect(),
                        colour32(*colour, opacity),
                        egui::Stroke::new(1.0_f32, colour32([0, 0, 0, 255], opacity)),
                    ));
                }
                Item::Arrow { points, colour } => {
                    painter.add(egui::Shape::convex_polygon(
                        points.map(pos).to_vec(),
                        colour32(*colour, opacity),
                        egui::Stroke::NONE,
                    ));
                }
                Item::Label { at, text, colour } => {
                    let galley = painter.layout_no_wrap(
                        text.clone(),
                        FontId::proportional(LABEL_SIZE),
                        colour32([255, 255, 255, colour[3]], opacity),
                    );
                    let rect = Align2::LEFT_TOP
                        .anchor_size(pos(*at), galley.size())
                        .expand2(Vec2::new(4.0, 1.0));
                    painter.rect_filled(rect, 3.0, colour32(LABEL_PLATE, opacity));
                    painter.galley(pos(*at), galley, Color32::WHITE);
                }
            }
        }
    }

    /// Draws to a premultiplied RGBA image, all at once: what `Layers` is tested
    /// against.
    #[cfg(test)]
    pub fn rasterize(&self, width: i32, height: i32, opacity: f32) -> Vec<u8> {
        let Some(mut pixmap) = Pixmap::new(width.max(1) as u32, height.max(1) as u32) else {
            return Vec::new();
        };
        draw_items(&mut pixmap, &self.items, opacity);
        pixmap.take()
    }
}

/// Draws items over what's there, in order. Drawing a list in two calls gives
/// exactly the same pixels as drawing it in one.
fn draw_items(pixmap: &mut Pixmap, items: &[Item], opacity: f32) {
    if items.is_empty() {
        return;
    }
    let font = items
        .iter()
        .any(|i| matches!(i, Item::Label { .. }))
        .then(|| FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).ok())
        .flatten();
    let circle = |centre: [f32; 2], radius: f32| {
        let mut b = PathBuilder::new();
        b.push_circle(centre[0], centre[1], radius);
        b.finish()
    };
    let fill = |pixmap: &mut Pixmap, path: Option<Path>, colour: Rgba| {
        if let Some(path) = path {
            let paint = paint(colour, opacity);
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    };
    let stroke = |pixmap: &mut Pixmap, path: Option<Path>, colour: Rgba, stroke: Stroke| {
        if let Some(path) = path {
            let paint = paint(colour, opacity);
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    };
    for item in items {
        match item {
            Item::Line {
                points,
                width,
                colour,
            } => {
                let round = Stroke {
                    width: *width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                stroke(pixmap, polyline(points, false), *colour, round);
            }
            Item::Disc {
                centre,
                radius,
                colour,
            } => fill(pixmap, circle(*centre, *radius), *colour),
            Item::Ring {
                centre,
                radius,
                width,
                colour,
            } => {
                let plain = Stroke {
                    width: *width,
                    ..Stroke::default()
                };
                stroke(pixmap, circle(*centre, *radius), *colour, plain);
            }
            Item::Polygon { points, colour } => {
                fill(pixmap, polyline(points, true), *colour);
            }
            Item::Arrow { points, colour } => {
                fill(pixmap, polyline(points, true), *colour);
            }
            Item::Label { at, text, colour } => {
                if let Some(font) = &font {
                    draw_label(pixmap, font, *at, text, *colour, opacity);
                }
            }
        }
    }
}

/// The native overlay's image, drawn in two layers so a frame costs only what
/// changed. Stroking a long script's lines takes tens of milliseconds over a
/// whole desktop, but during a preview or a drag only what's drawn after them
/// changes: the played part, the cursor, a line being drawn. The items a frame
/// shares from the start with the one before are the still layer, drawn once and
/// kept, and each frame is a copy of it with the rest drawn on top. As tiny-skia
/// draws one item at a time onto the pixels already there, that's exactly the
/// image drawing the whole scene would give, clear pixels included.
#[derive(Default)]
pub struct Layers {
    size: (u32, u32),
    opacity: f32,
    /// The start of the last frame's items, drawn in `still_image` if
    /// `still_valid`.
    still: Vec<Item>,
    still_image: Option<Pixmap>,
    still_valid: bool,
    /// The rest of the last frame's items, after `still`.
    moving: Vec<Item>,
    /// Whether there was a last frame at this size and opacity.
    drawn: bool,
    /// Kept from frame to frame, as a fresh one costs as much again to clear.
    frame: Option<Pixmap>,
    /// How often the still layer's been drawn from scratch, for tests.
    rebuilds: usize,
}

impl Layers {
    /// The same premultiplied RGBA image as `Scene::rasterize`.
    pub fn draw(&mut self, scene: &Scene, width: i32, height: i32, opacity: f32) -> &[u8] {
        let size = (width.max(1) as u32, height.max(1) as u32);
        if size != self.size || opacity.to_bits() != self.opacity.to_bits() {
            *self = Layers {
                size,
                opacity,
                rebuilds: self.rebuilds,
                ..Layers::default()
            };
        }
        let items = &scene.items[..];
        // What's unchanged from the last frame; all of the first one, as what
        // follows often only changes what's on top.
        let shared = if self.drawn {
            let mut last = self.still.iter().chain(&self.moving);
            items.iter().take_while(|i| last.next() == Some(i)).count()
        } else {
            items.len()
        };
        self.drawn = true;
        if !(self.still_valid && items.starts_with(&self.still)) {
            self.still.clear();
            self.still_valid = false;
            if shared == 0 {
                // Everything's changed, so there'd be nothing in the still layer.
                self.moving.clone_from(&scene.items);
                let Some(frame) = cleared(&mut self.frame, size) else {
                    return &[];
                };
                draw_items(frame, items, opacity);
                return frame.data();
            }
            let Some(image) = cleared(&mut self.still_image, size) else {
                return &[];
            };
            draw_items(image, &items[..shared], opacity);
            self.still.extend_from_slice(&items[..shared]);
            self.still_valid = true;
            self.rebuilds += 1;
        } else if shared > self.still.len() {
            // More has stayed put than before: add it to the still layer.
            let from = self.still.len();
            if let Some(image) = &mut self.still_image {
                draw_items(image, &items[from..shared], opacity);
            }
            self.still.extend_from_slice(&items[from..shared]);
        }
        let from = self.still.len();
        self.moving.clear();
        self.moving.extend_from_slice(&items[from..]);
        let Some(still) = &self.still_image else {
            return &[];
        };
        if from == items.len() {
            return still.data();
        }
        let frame = match &mut self.frame {
            Some(frame) => {
                frame.data_mut().copy_from_slice(still.data());
                frame
            }
            slot => slot.insert(still.clone()),
        };
        draw_items(frame, &items[from..], opacity);
        frame.data()
    }

    #[cfg(test)]
    pub fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

/// A clear image of this size, reusing `slot`'s. `None` if it's too big.
fn cleared(slot: &mut Option<Pixmap>, size: (u32, u32)) -> Option<&mut Pixmap> {
    if slot
        .as_ref()
        .is_some_and(|image| (image.width(), image.height()) == size)
    {
        let image = slot.as_mut()?;
        image.data_mut().fill(0);
        Some(image)
    } else {
        *slot = Pixmap::new(size.0, size.1);
        slot.as_mut()
    }
}

fn paint(c: Rgba, opacity: f32) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(c[0], c[1], c[2], (f32::from(c[3]) * opacity) as u8);
    paint
}

fn polyline(points: &[[f32; 2]], close: bool) -> Option<Path> {
    let (first, rest) = points.split_first()?;
    let mut b = PathBuilder::new();
    b.move_to(first[0], first[1]);
    for p in rest {
        b.line_to(p[0], p[1]);
    }
    if close {
        b.close();
    }
    b.finish()
}

fn draw_label(
    pixmap: &mut Pixmap,
    font: &FontRef,
    at: [f32; 2],
    text: &str,
    colour: Rgba,
    opacity: f32,
) {
    let scaled = font.as_scaled(PxScale::from(LABEL_SIZE * 1.25));
    let width: f32 = text
        .chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum();
    let height = scaled.height();
    if let Some(rect) =
        tiny_skia::Rect::from_xywh(at[0] - 4.0, at[1] - 1.0, width + 8.0, height + 2.0)
    {
        pixmap.fill_rect(
            rect,
            &paint(LABEL_PLATE, opacity),
            Transform::identity(),
            None,
        );
    }
    let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    let mut x = at[0];
    // White on the dark plate, which reads over anything on the screen.
    let alpha = (f32::from(colour[3]) / 255.0 * opacity * 1.4).min(1.0);
    let colour: Rgba = [255, 255, 255, 255];
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        let glyph = id.with_scale_and_position(scaled.scale(), point(x, at[1] + scaled.ascent()));
        x += scaled.h_advance(id);
        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, coverage| {
            let (px, py) = (
                bounds.min.x as i32 + gx as i32,
                bounds.min.y as i32 + gy as i32,
            );
            if px < 0 || py < 0 || px >= w || py >= h {
                return;
            }
            let o = (py * w + px) as usize * 4;
            let a = coverage * alpha;
            for (i, channel) in colour.iter().take(3).enumerate() {
                let source = f32::from(*channel) * a;
                data[o + i] = (source + f32::from(data[o + i]) * (1.0 - a)) as u8;
            }
            data[o + 3] = (a * 255.0 + f32::from(data[o + 3]) * (1.0 - a)) as u8;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizing_leaves_the_background_clear_and_draws_lines() {
        let scene = Scene {
            items: vec![Item::Line {
                points: vec![[10.0, 10.0], [90.0, 10.0]],
                width: 4.0,
                colour: [255, 0, 0, 255],
            }],
        };
        let image = scene.rasterize(100, 50, 1.0);
        assert_eq!(image.len(), 100 * 50 * 4);
        let at = |x: usize, y: usize| &image[(y * 100 + x) * 4..(y * 100 + x) * 4 + 4];
        assert_eq!(at(50, 40), &[0, 0, 0, 0], "clear away from the line");
        assert_eq!(at(50, 10)[3], 255);
        assert_eq!(at(50, 10)[0], 255);
    }

    #[test]
    fn opacity_scales_alpha_and_is_premultiplied() {
        let scene = Scene {
            items: vec![Item::Disc {
                centre: [25.0, 25.0],
                radius: 10.0,
                colour: [200, 100, 0, 255],
            }],
        };
        let image = scene.rasterize(50, 50, 0.5);
        let p = &image[(25 * 50 + 25) * 4..(25 * 50 + 25) * 4 + 4];
        assert!((i32::from(p[3]) - 127).abs() <= 1, "{p:?}");
        assert!(
            (i32::from(p[0]) - 100).abs() <= 2,
            "colour is premultiplied: {p:?}"
        );
    }

    #[test]
    fn arrowheads_are_filled_and_nothing_else_is_touched() {
        let scene = Scene {
            items: vec![Item::Arrow {
                points: [[40.0, 20.0], [20.0, 10.0], [20.0, 30.0]],
                colour: [255, 0, 0, 255],
            }],
        };
        let image = scene.rasterize(50, 40, 1.0);
        let alpha = |x: usize, y: usize| image[(y * 50 + x) * 4 + 3];
        assert_eq!(alpha(25, 20), 255);
        assert_eq!(alpha(45, 20), 0, "clear beyond the tip");
    }

    #[test]
    fn an_empty_scene_is_completely_clear() {
        let clear = Scene::default().rasterize(10, 10, 1.0);
        assert!(clear.iter().all(|b| *b == 0));
    }

    #[test]
    fn labels_draw_text_on_a_plate() {
        let scene = Scene {
            items: vec![Item::Label {
                at: [5.0, 5.0],
                text: "Mouse left".into(),
                colour: [255, 255, 255, 255],
            }],
        };
        let image = scene.rasterize(120, 30, 1.0);
        let pixels = image.as_chunks::<4>().0;
        let max = pixels.iter().map(|p| p[0]).max().unwrap();
        assert!(max > 150, "some pixels are bright text: {max}");
        assert!(
            pixels.iter().any(|p| p[3] > 100 && p[0] < 60),
            "and a dark plate"
        );
    }

    /// On a layered window, colour without the alpha for it can show as black
    /// or glowing over the whole screen.
    #[test]
    fn every_item_keeps_clear_pixels_clear_at_any_opacity() {
        let colour = [250, 200, 30, 180];
        let scene = Scene {
            items: vec![
                Item::Line {
                    points: vec![[3.0, 3.0], [60.0, 37.0], [90.0, 5.0]],
                    width: 3.5,
                    colour,
                },
                Item::Disc {
                    centre: [20.0, 30.0],
                    radius: 6.0,
                    colour,
                },
                Item::Ring {
                    centre: [70.0, 25.0],
                    radius: 9.0,
                    width: 1.5,
                    colour,
                },
                Item::Polygon {
                    points: vec![[40.0, 5.0], [55.0, 5.0], [50.0, 15.0]],
                    colour,
                },
                Item::Arrow {
                    points: [[100.0, 20.0], [90.0, 15.0], [90.0, 25.0]],
                    colour,
                },
                Item::Label {
                    at: [10.0, 10.0],
                    text: "Mouse left down".into(),
                    colour,
                },
            ],
        };
        for opacity in [1.0, 0.5, 0.1, 0.003, 0.0] {
            let image = scene.rasterize(110, 45, opacity);
            for p in image.as_chunks::<4>().0 {
                assert!(p[..3].iter().all(|c| *c <= p[3]), "{p:?} at {opacity}");
            }
            if opacity == 0.0 {
                assert!(image.iter().all(|b| *b == 0), "nothing at all shows");
            }
        }
    }
}
