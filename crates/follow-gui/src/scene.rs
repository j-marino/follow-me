//! What's drawn for a script, independent of how: egui in the editor and on Linux,
//! and a software image for the layered overlay window on Windows.

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Vec2};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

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

    /// Draws to a premultiplied RGBA image, clear except for the script.
    pub fn rasterize(&self, width: i32, height: i32, opacity: f32) -> Vec<u8> {
        let Some(mut pixmap) = Pixmap::new(width.max(1) as u32, height.max(1) as u32) else {
            return Vec::new();
        };
        let paint_of = |c: Rgba| {
            let mut paint = Paint::default();
            paint.set_color_rgba8(c[0], c[1], c[2], (f32::from(c[3]) * opacity) as u8);
            paint.anti_alias = true;
            paint
        };
        let font = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).ok();
        let circle = |centre: [f32; 2], radius: f32| {
            let mut b = PathBuilder::new();
            b.push_circle(centre[0], centre[1], radius);
            b.finish()
        };
        for item in &self.items {
            match item {
                Item::Line {
                    points,
                    width,
                    colour,
                } => {
                    let mut b = PathBuilder::new();
                    for (i, p) in points.iter().enumerate() {
                        if i == 0 {
                            b.move_to(p[0], p[1]);
                        } else {
                            b.line_to(p[0], p[1]);
                        }
                    }
                    if let Some(path) = b.finish() {
                        let stroke = Stroke {
                            width: *width,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(
                            &path,
                            &paint_of(*colour),
                            &stroke,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                Item::Disc {
                    centre,
                    radius,
                    colour,
                } => {
                    if let Some(path) = circle(*centre, *radius) {
                        pixmap.fill_path(
                            &path,
                            &paint_of(*colour),
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                Item::Ring {
                    centre,
                    radius,
                    width,
                    colour,
                } => {
                    if let Some(path) = circle(*centre, *radius) {
                        let stroke = Stroke {
                            width: *width,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(
                            &path,
                            &paint_of(*colour),
                            &stroke,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                Item::Polygon { points, colour } => {
                    let mut b = PathBuilder::new();
                    for (i, p) in points.iter().enumerate() {
                        if i == 0 {
                            b.move_to(p[0], p[1]);
                        } else {
                            b.line_to(p[0], p[1]);
                        }
                    }
                    b.close();
                    if let Some(path) = b.finish() {
                        pixmap.fill_path(
                            &path,
                            &paint_of(*colour),
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                Item::Arrow { points, colour } => {
                    let mut b = PathBuilder::new();
                    b.move_to(points[0][0], points[0][1]);
                    b.line_to(points[1][0], points[1][1]);
                    b.line_to(points[2][0], points[2][1]);
                    b.close();
                    if let Some(path) = b.finish() {
                        pixmap.fill_path(
                            &path,
                            &paint_of(*colour),
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                Item::Label { at, text, colour } => {
                    if let Some(font) = &font {
                        draw_label(&mut pixmap, font, *at, text, *colour, opacity);
                    }
                }
            }
        }
        pixmap.take()
    }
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
        let mut paint = Paint::default();
        paint.set_color_rgba8(
            LABEL_PLATE[0],
            LABEL_PLATE[1],
            LABEL_PLATE[2],
            (f32::from(LABEL_PLATE[3]) * opacity) as u8,
        );
        pixmap.fill_rect(rect, &paint, Transform::identity(), None);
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
        // Any alpha at all can show as solid black over the whole screen.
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
        let max = image.chunks_exact(4).map(|p| p[0]).max().unwrap();
        assert!(max > 150, "some pixels are bright text: {max}");
        assert!(
            image.chunks_exact(4).any(|p| p[3] > 100 && p[0] < 60),
            "and a dark plate"
        );
    }
}
