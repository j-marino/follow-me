//! The on-screen overlay: a native see-through window where there's one, and a
//! transparent egui window elsewhere, with its tools window.

use super::App;
use crate::amend_view::{AmendView, OverlayMode, Pointer, Surface};
use crate::scene::Layers;
use crate::theme;
use eframe::egui::{self, Pos2, Sense};
use follow_backend::OverlayEvent;
use follow_core::screens::Area;
use std::cell::RefCell;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

const OVERLAY_FPS: u64 = 30;

thread_local! {
    /// The native overlay's image, kept from frame to frame while its window is
    /// open. Only the GUI's thread draws it, and whatever it holds, it draws
    /// exactly what it's given.
    static LAYERS: RefCell<Option<Layers>> = const { RefCell::new(None) };
}

impl App {
    /// In physical pixels.
    fn screen(&self, ctx: &egui::Context) -> (f64, f64, f64, f64) {
        let ppp = f64::from(ctx.pixels_per_point());
        follow_backend::virtual_screen()
            .or_else(|| Area::around(&self.monitors).map(|a| (a.x, a.y, a.width, a.height)))
            .map(|(x, y, w, h)| (f64::from(x), f64::from(y), f64::from(w), f64::from(h)))
            .or_else(|| {
                ctx.input(|i| i.viewport().monitor_size)
                    .map(|size| (0.0, 0.0, f64::from(size.x) * ppp, f64::from(size.y) * ppp))
            })
            .unwrap_or((0.0, 0.0, 1920.0, 1080.0))
    }

    pub(super) fn overlay_viewport(&mut self, ctx: &egui::Context, busy: bool) {
        let asking = self.pending.is_some();
        if let Some(view) = &mut self.amend {
            view.set_locked(busy);
            view.set_paused(asking);
        }
        if asking && self.overlay == OverlayMode::Edit {
            self.overlay = OverlayMode::View;
        }
        if asking || self.overlay == OverlayMode::Off {
            self.close_native();
            return;
        }
        self.sync_amend();
        if self.amend.is_none() {
            self.overlay = OverlayMode::Off;
            return;
        }
        if busy && self.overlay == OverlayMode::Edit {
            self.overlay = OverlayMode::View;
        }
        if let Some(view) = &mut self.amend {
            view.advance_playback(ctx);
        }
        let screen = self.screen(ctx);
        // Under Wine, a long-lived overlay window can lose its state and show black.
        if self.overlay == OverlayMode::Edit && self.native_through == Some(true) {
            self.close_native();
        }
        if self.native.is_none() && !self.native_missing {
            let wake = ctx.clone();
            let area = overlay_area(screen);
            match follow_backend::open_overlay(
                (area.0 as i32, area.1 as i32),
                (area.2 as i32, area.3 as i32),
                std::sync::Arc::new(move || wake.request_repaint()),
            ) {
                Some(Ok(native)) => self.native = Some(native),
                Some(Err(e)) => {
                    self.message = Some(format!("The overlay couldn't open: {e:#}"));
                    self.overlay = OverlayMode::Off;
                    return;
                }
                None => self.native_missing = true,
            }
        }
        if self.native.is_some() {
            self.drive_native_overlay(ctx, screen);
        } else {
            self.egui_overlay(ctx, screen);
        }
        if self.overlay != OverlayMode::Off {
            self.overlay_tools_window(ctx, screen);
        }
    }

    fn close_native(&mut self) {
        self.native = None;
        self.native_through = None;
        self.native_frame = None;
        // Its whole-desktop images go with the window.
        LAYERS.with_borrow_mut(|layers| *layers = None);
    }

    fn drive_native_overlay(&mut self, ctx: &egui::Context, screen: (f64, f64, f64, f64)) {
        let edit = self.overlay == OverlayMode::Edit;
        let (Some(native), Some(view)) = (&mut self.native, &mut self.amend) else {
            return;
        };
        if self.native_through != Some(!edit) {
            native.set_click_through(!edit);
            self.native_through = Some(!edit);
        }
        let mut clickable = self.clickable.clone();
        clickable.extend(view.take_on_screen_choice());
        native.set_let_through(&in_screen_pixels(ctx, &clickable));
        let area = overlay_area(screen);
        let window = (area.0, area.1);
        let kind = Surface::Overlay { px_per_unit: 1.0 };
        let mut close = false;
        for event in native.events() {
            let pointer = match event {
                OverlayEvent::Press { x, y } => self.native_pointer.press(Pos2::new(x, y)),
                OverlayEvent::Move { x, y, shift } => {
                    self.native_pointer.moved(Pos2::new(x, y), shift)
                }
                OverlayEvent::Release { x, y } => self.native_pointer.release(Pos2::new(x, y)),
                OverlayEvent::Undo => {
                    view.undo();
                    Pointer::default()
                }
                OverlayEvent::Escape => {
                    close = true;
                    Pointer::default()
                }
            };
            if edit {
                // Afresh for each event, as drawing or dragging can move the origin.
                let surface = view.overlay_view(window, screen, 1.0);
                view.pointer_input(&pointer, &surface, kind);
            }
        }
        if close {
            self.overlay = OverlayMode::Off;
        }
        let surface = view.overlay_view(window, screen, 1.0);
        let scene = view.scene(&surface);
        let opacity = self.config.overlay_opacity;
        let state = (scene, edit, opacity);
        if self.native_frame.as_ref() == Some(&state) {
            return;
        }
        let gap = Duration::from_millis(1000 / OVERLAY_FPS);
        if self.native_drawn_at.is_some_and(|at| at.elapsed() < gap) {
            ctx.request_repaint_after(gap);
            return;
        }
        let (width, height) = native.size();
        LAYERS.with_borrow_mut(|layers| {
            let layers = layers.get_or_insert_with(Layers::default);
            native.show_frame(layers.draw(&state.0, width, height, opacity));
        });
        self.native_frame = Some(state);
        self.native_drawn_at = Some(Instant::now());
    }

    fn egui_overlay(&mut self, ctx: &egui::Context, screen: (f64, f64, f64, f64)) {
        let ppp = f64::from(ctx.pixels_per_point());
        let edit = self.overlay == OverlayMode::Edit;
        let area = overlay_area(screen);
        let builder = egui::ViewportBuilder::default()
            .with_title("follow-me overlay")
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false)
            .with_position([(area.0 / ppp) as f32, (area.1 / ppp) as f32])
            .with_inner_size([(area.2 / ppp) as f32, (area.3 / ppp) as f32])
            .with_mouse_passthrough(!edit);
        let mut closed = false;
        let mut unsupported = false;
        let opacity = self.config.overlay_opacity;
        let amend = &mut self.amend;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("follow-me-overlay"),
            builder,
            |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    unsupported = true;
                    return;
                }
                if ctx.input(|i| {
                    i.viewport().close_requested() || edit && i.key_pressed(egui::Key::Escape)
                }) {
                    closed = true;
                }
                let Some(view) = amend.as_mut() else {
                    return;
                };
                let pixels = f64::from(ctx.pixels_per_point());
                let inner = ctx
                    .input(|i| i.viewport().inner_rect)
                    .map_or(Pos2::ZERO, |r| r.min);
                let window = (f64::from(inner.x) * pixels, f64::from(inner.y) * pixels);
                let surface = view.overlay_view(window, screen, pixels);
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let rect = ui.max_rect();
                        let sense = if edit {
                            Sense::click_and_drag()
                        } else {
                            Sense::hover()
                        };
                        let response = ui.allocate_rect(rect, sense);
                        if edit {
                            view.pointer_input(
                                &Pointer::from_response_for_overlay(&response),
                                &surface,
                                Surface::Overlay {
                                    px_per_unit: pixels as f32,
                                },
                            );
                        }
                        let surface = view.overlay_view(window, screen, pixels);
                        view.scene(&surface).paint(ui.painter(), opacity);
                        view.hover_cursor(ui);
                    });
            },
        );
        if closed {
            self.overlay = OverlayMode::Off;
        }
        if unsupported {
            self.overlay = OverlayMode::Off;
            self.message = Some("This system can't open an overlay window.".into());
        }
    }

    fn overlay_tools_window(&mut self, ctx: &egui::Context, screen: (f64, f64, f64, f64)) {
        let ppp = f64::from(ctx.pixels_per_point());
        let builder = egui::ViewportBuilder::default()
            .with_title(follow_backend::OVERLAY_TOOLS_TITLE)
            // Hidden, not closed: a new one on each switch to Edit could knock the
            // overlay out of its window state, showing it on black under Wine.
            .with_visible(self.overlay == OverlayMode::Edit)
            .with_always_on_top()
            .with_resizable(false)
            .with_minimize_button(false)
            .with_position([
                ((screen.0 + screen.2 / 2.0) / ppp) as f32 - 240.0,
                (screen.1 / ppp) as f32 + 30.0,
            ])
            .with_inner_size(AmendView::TOOLS_SIZE);
        let mut action = None;
        let mut mode = self.overlay;
        let mut opacity = self.config.overlay_opacity;
        let amend = &mut self.amend;
        ctx.show_viewport_immediate(tools_viewport(), builder, |ctx, _| {
            if mode != OverlayMode::Edit {
                return;
            }
            let left = ctx.input(|i| {
                i.viewport().close_requested()
                    || i.viewport().minimized == Some(true)
                    || i.key_pressed(egui::Key::Escape)
            });
            if left {
                mode = OverlayMode::Off;
            }
            egui::CentralPanel::default()
                .frame(theme::filled_panel(ctx))
                .show(ctx, |ui| {
                    if let Some(view) = amend.as_mut() {
                        let note = if view.is_fixed() {
                            ""
                        } else {
                            "Drag empty space to move the drawing to where it'll start."
                        };
                        action = view.overlay_tools(ui, &mut mode, &mut opacity, note);
                    }
                });
        });
        if mode != self.overlay {
            self.overlay = mode;
            // The tools window may be all that's redrawing, and the overlay only
            // goes when the main window does.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        self.keep_view_choices();
        if opacity != self.config.overlay_opacity {
            self.config.overlay_opacity = opacity;
            self.save_config();
        }
        if let Some(action) = action {
            self.apply_action(action);
        }
    }
}

/// One pixel in from each edge: a window exactly covering a monitor is treated
/// as full screen, which turned this one black behind its lines.
pub(super) fn overlay_area(screen: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    (
        screen.0 + 1.0,
        screen.1 + 1.0,
        screen.2 - 2.0,
        screen.3 - 2.0,
    )
}

/// Parts of the main window, as the desktop's pixels.
fn in_screen_pixels(ctx: &egui::Context, rects: &[egui::Rect]) -> Vec<(i32, i32, i32, i32)> {
    let Some(window) = ctx.input(|i| i.viewport().inner_rect) else {
        return Vec::new();
    };
    let scale = ctx.pixels_per_point();
    rects
        .iter()
        .map(|rect| {
            let r = rect.translate(window.min.to_vec2()) * scale;
            (
                r.left().floor() as i32,
                r.top().floor() as i32,
                r.right().ceil() as i32,
                r.bottom().ceil() as i32,
            )
        })
        .collect()
}

pub(super) fn tools_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("follow-me-tools")
}
