//! The monitor's borders and centre in the editor and on the overlay, and its
//! settings.

use crate::scene::{Item, Rgba};
use crate::theme;
use eframe::egui::{self, Pos2, Rect};
use follow_core::screens::{Area, Border, MonitorView, Source, STANDARD};

const BORDER: Rgba = [140, 150, 175, 190];
const OTHER: Rgba = [140, 150, 175, 110];
const WIDTH: f32 = 1.5;
/// Half the centre cross.
pub const CROSS_PX: f32 = 9.0;

/// The borders, under everything else. Each is drawn just inside its edge, so
/// one around the real screen can be seen.
pub fn items(
    borders: &[Border],
    note: Option<&str>,
    visible: Rect,
    to_screen: impl Fn(f64, f64) -> Pos2,
) -> Vec<Item> {
    let mut items = Vec::new();
    for (i, border) in borders.iter().enumerate() {
        let inside = Rect::from_min_max(
            to_screen(border.min.0, border.min.1),
            to_screen(border.max.0, border.max.1),
        )
        .shrink(WIDTH);
        let colour = if i == 0 { BORDER } else { OTHER };
        let corners = [
            inside.left_top(),
            inside.right_top(),
            inside.right_bottom(),
            inside.left_bottom(),
            inside.left_top(),
        ];
        items.push(Item::Line {
            points: corners.map(|p| [p.x, p.y]).to_vec(),
            width: WIDTH,
            colour,
        });
        let centre = border.centre();
        let c = to_screen(centre.0, centre.1);
        for (dx, dy) in [(CROSS_PX, 0.0), (0.0, CROSS_PX)] {
            items.push(Item::Line {
                points: vec![[c.x - dx, c.y - dy], [c.x + dx, c.y + dy]],
                width: WIDTH,
                colour,
            });
        }
        let shown = inside.intersect(visible);
        if shown.width() > 90.0 && shown.height() > 24.0 {
            let mut text = format!("{} × {}", border.size.0, border.size.1);
            if let (0, Some(note)) = (i, note) {
                text = format!("{text}, {note}");
            }
            // The top is where the overlay's toolbar goes.
            items.push(Item::Label {
                at: [shown.left() + 8.0, shown.bottom() - 21.0],
                text,
                colour,
            });
        }
    }
    items
}

fn size_text(width: i32, height: i32) -> String {
    format!("{width} × {height}")
}

/// Settings, Monitor. `draft` can be invalid while it's typed, and is then not
/// saved. Returns whether it's changed.
pub fn settings_ui(ui: &mut egui::Ui, draft: &mut MonitorView, detected: &[Area]) -> bool {
    let before = draft.clone();
    ui.horizontal(|ui| {
        ui.selectable_value(&mut draft.source, Source::Detected, "Detected");
        ui.selectable_value(&mut draft.source, Source::Standard, "Standard");
        ui.selectable_value(&mut draft.source, Source::Custom, "Custom");
    });
    if draft.source == Source::Standard && draft.validate().is_err() {
        (draft.width, draft.height) = (1920, 1080);
    }
    match draft.source {
        Source::Detected => {
            if detected.is_empty() {
                ui.weak("This system doesn't say where its monitors are. If the size is wrong, choose it under Standard or Custom.");
            } else {
                let named = |i: usize| {
                    let a = detected[i];
                    let which = if i == 0 { " (primary)" } else { "" };
                    format!("{}{which}", size_text(a.width, a.height))
                };
                let shown = if draft.index < detected.len() {
                    draft.index
                } else {
                    0
                };
                egui::ComboBox::from_id_salt("monitor-detected")
                    .selected_text(named(shown))
                    .show_ui(ui, |ui| {
                        for i in 0..detected.len() {
                            ui.selectable_value(&mut draft.index, i, named(i));
                        }
                    });
            }
        }
        Source::Standard => {
            egui::ComboBox::from_id_salt("monitor-standard")
                .selected_text(size_text(draft.width, draft.height))
                .height(340.0)
                .show_ui(ui, |ui| {
                    for (shape, sizes) in STANDARD {
                        ui.weak(shape);
                        for &(width, height) in sizes {
                            let chosen = (draft.width, draft.height) == (width, height);
                            if ui
                                .selectable_label(chosen, size_text(width, height))
                                .clicked()
                            {
                                (draft.width, draft.height) = (width, height);
                            }
                        }
                    }
                });
        }
        Source::Custom => {
            egui::Grid::new("monitor-custom")
                .num_columns(4)
                .show(ui, |ui| {
                    let field = |ui: &mut egui::Ui, label: &str, value: &mut i32| {
                        ui.label(label);
                        ui.add(egui::DragValue::new(value).suffix(" px"));
                    };
                    field(ui, "Width", &mut draft.width);
                    field(ui, "Height", &mut draft.height);
                    ui.end_row();
                    field(ui, "Left", &mut draft.left);
                    field(ui, "Top", &mut draft.top);
                    ui.end_row();
                });
            ui.weak("Left and top place it for scripts that use screen positions.");
        }
    }
    if let Err(why) = draft.validate() {
        ui.colored_label(theme::RED, format!("Not saved: {why:#}"));
    }
    *draft != before
}
