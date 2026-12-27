//! Windows of their own, which can be moved past the main window's edges.

use crate::theme;
use eframe::egui;

/// Shows `body` in its own OS window while `open`, or inside the main one where
/// there can't be another. `body` is told which, as in its own window its keys
/// don't reach the main window's shortcuts.
pub fn popout(
    ctx: &egui::Context,
    id: egui::ViewportId,
    title: &str,
    size: [f32; 2],
    open: &mut bool,
    mut body: impl FnMut(&mut egui::Ui, bool),
) {
    // Fixed while it's open: a builder that changes moves the window back.
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size);
    ctx.show_viewport_immediate(id, builder, |ctx, class| {
        if class == egui::ViewportClass::Embedded {
            egui::Window::new(title)
                .id(egui::Id::new(id))
                .open(open)
                .collapsible(false)
                .default_width(size[0])
                .vscroll(true)
                .show(ctx, |ui| body(ui, false));
            return;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            *open = false;
        }
        egui::CentralPanel::default()
            .frame(theme::filled_panel(ctx))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| body(ui, true));
            });
    });
}

#[cfg(test)]
pub(crate) mod real_windows {
    use eframe::egui;
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static OPENED: RefCell<Vec<egui::ViewportBuilder>> = const { RefCell::new(Vec::new()) };
        static INPUT: RefCell<HashMap<egui::ViewportId, egui::RawInput>> = RefCell::default();
    }

    /// Stands in for eframe: each immediate viewport becomes a window of its
    /// own, run with whatever input was [`send`] to it.
    pub fn install(ctx: &egui::Context) {
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
            OPENED.with_borrow_mut(|o| o.push(viewport.builder.clone()));
            let id = viewport.ids.this;
            let mut raw = INPUT.with_borrow_mut(|i| i.remove(&id)).unwrap_or_default();
            raw.viewport_id = id;
            raw.viewports.entry(id).or_default();
            let _ = ctx.run(raw, |ctx| (viewport.viewport_ui_cb)(ctx));
        });
    }

    pub fn send(id: egui::ViewportId, raw: egui::RawInput) {
        INPUT.with_borrow_mut(|i| i.insert(id, raw));
    }

    /// The windows shown since this was last asked.
    pub fn opened() -> Vec<egui::ViewportBuilder> {
        OPENED.take()
    }
}
