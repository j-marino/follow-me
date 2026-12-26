//! The look of the app: modern spacing, rounded controls, a system font where
//! there is one, and small drawn icons, as fonts don't reliably have those.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontFamily, Pos2, Rect, Stroke, Vec2};
use follow_core::preset::Theme;
use std::sync::Arc;

pub const ACCENT: Color32 = Color32::from_rgb(56, 132, 255);
pub const RED: Color32 = Color32::from_rgb(226, 75, 74);
pub const AMBER: Color32 = Color32::from_rgb(224, 160, 50);
pub const GREEN: Color32 = Color32::from_rgb(70, 180, 105);

/// Uses the system's own interface font, where it can be found.
pub fn load_fonts(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    let Some(data) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert("system".to_string(), Arc::new(FontData::from_owned(data)));
    if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
        family.insert(0, "system".to_string());
    }
    ctx.set_fonts(fonts);
}

/// The background behind the panels.
pub fn surface(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(30, 31, 34)
    } else {
        Color32::from_rgb(248, 248, 250)
    }
}

/// A panel that paints its own background, for windows other than the main one.
pub fn filled_panel(ctx: &egui::Context) -> egui::Frame {
    let style = ctx.style();
    egui::Frame::central_panel(&style).fill(surface(style.visuals.dark_mode))
}

pub fn apply(ctx: &egui::Context, theme: Theme) {
    ctx.set_theme(match theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
    for (which, mut visuals) in [
        (egui::Theme::Dark, egui::Visuals::dark()),
        (egui::Theme::Light, egui::Visuals::light()),
    ] {
        let dark = which == egui::Theme::Dark;
        let radius = CornerRadius::same(6);
        // The main window is cleared to the surface colour, so panels needn't
        // paint it again. With no GPU, filling the window was most of each frame.
        // Other windows are cleared to transparent, so their panels must fill.
        visuals.panel_fill = Color32::TRANSPARENT;
        visuals.window_fill = if dark {
            Color32::from_rgb(38, 39, 43)
        } else {
            Color32::WHITE
        };
        visuals.extreme_bg_color = if dark {
            Color32::from_rgb(20, 21, 23)
        } else {
            Color32::WHITE
        };
        visuals.faint_bg_color = if dark {
            Color32::from_rgb(42, 43, 47)
        } else {
            Color32::from_rgb(238, 238, 242)
        };
        visuals.window_corner_radius = CornerRadius::same(10);
        visuals.menu_corner_radius = CornerRadius::same(8);
        visuals.window_stroke = Stroke::new(
            1.0_f32,
            if dark {
                Color32::from_rgb(60, 62, 68)
            } else {
                Color32::from_rgb(215, 216, 222)
            },
        );
        visuals.selection.bg_fill = ACCENT;
        visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
        visuals.hyperlink_color = ACCENT;
        let (idle, hover, active) = if dark {
            (
                Color32::from_rgb(52, 53, 58),
                Color32::from_rgb(64, 66, 72),
                Color32::from_rgb(74, 76, 84),
            )
        } else {
            (
                Color32::from_rgb(232, 233, 238),
                Color32::from_rgb(222, 223, 230),
                Color32::from_rgb(208, 210, 220),
            )
        };
        for w in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            w.corner_radius = radius;
            w.expansion = 0.0;
        }
        visuals.widgets.inactive.bg_fill = idle;
        visuals.widgets.inactive.weak_bg_fill = idle;
        visuals.widgets.hovered.bg_fill = hover;
        visuals.widgets.hovered.weak_bg_fill = hover;
        visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        visuals.widgets.active.bg_fill = active;
        visuals.widgets.active.weak_bg_fill = active;
        visuals.widgets.active.bg_stroke = Stroke::NONE;
        visuals.widgets.open.bg_fill = active;
        visuals.widgets.open.weak_bg_fill = active;
        ctx.set_visuals_of(which, visuals);
    }
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.interact_size.y = 26.0;
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.window_margin = egui::Margin::same(14);
        for (text, size) in [
            (egui::TextStyle::Body, 14.0),
            (egui::TextStyle::Button, 14.0),
            (egui::TextStyle::Small, 12.0),
            (egui::TextStyle::Heading, 20.0),
        ] {
            if let Some(font) = style.text_styles.get_mut(&text) {
                font.size = size;
            }
        }
    });
}

/// The editor's tools, and a few commands, as small drawings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Select,
    Box,
    Pen,
    Line,
    Eraser,
    ErasePath,
    Press,
}

pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, colour: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    let p = |x: f32, y: f32| Pos2::new(c.x + x * s, c.y + y * s);
    let stroke = Stroke::new(1.7_f32, colour);
    match icon {
        Icon::Select => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(-0.45, -0.8), p(-0.45, 0.55), p(-0.1, 0.2), p(0.45, 0.2)],
                colour,
                Stroke::NONE,
            ));
            painter.line_segment([p(0.0, 0.2), p(0.3, 0.75)], stroke);
        }
        Icon::Pen => {
            painter.line_segment([p(-0.55, 0.6), p(0.45, -0.4)], Stroke::new(3.0_f32, colour));
            painter.line_segment([p(0.45, -0.4), p(0.7, -0.65)], stroke);
            painter.add(egui::Shape::convex_polygon(
                vec![p(-0.72, 0.78), p(-0.55, 0.35), p(-0.3, 0.6)],
                colour,
                Stroke::NONE,
            ));
        }
        Icon::Line => {
            painter.line_segment([p(-0.6, 0.6), p(0.6, -0.6)], stroke);
            painter.circle_filled(p(-0.6, 0.6), 2.6, colour);
            painter.circle_filled(p(0.6, -0.6), 2.6, colour);
        }
        Icon::Box => {
            // A dashed square.
            let corners = [p(-0.7, -0.7), p(0.7, -0.7), p(0.7, 0.7), p(-0.7, 0.7)];
            for i in 0..4 {
                let (a, b) = (corners[i], corners[(i + 1) % 4]);
                for k in 0..3 {
                    let (f, t) = (k as f32 / 3.0, (k as f32 + 0.55) / 3.0);
                    painter.line_segment([a + (b - a) * f, a + (b - a) * t], stroke);
                }
            }
        }
        Icon::Eraser => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(-0.7, 0.2), p(0.0, -0.6), p(0.7, 0.0), p(0.0, 0.75)],
                Color32::TRANSPARENT,
                stroke,
            ));
            painter.line_segment([p(-0.35, -0.2), p(0.35, 0.4)], stroke);
        }
        Icon::ErasePath => {
            // The eraser, with a cross: it takes the path away altogether.
            painter.add(egui::Shape::convex_polygon(
                vec![p(-0.7, 0.2), p(0.0, -0.6), p(0.7, 0.0), p(0.0, 0.75)],
                Color32::TRANSPARENT,
                stroke,
            ));
            painter.line_segment([p(0.35, -0.75), p(0.85, -0.25)], stroke);
            painter.line_segment([p(0.85, -0.75), p(0.35, -0.25)], stroke);
        }
        Icon::Press => {
            painter.circle_filled(c, s * 0.32, colour);
            painter.circle_stroke(c, s * 0.72, stroke);
        }
    }
}
