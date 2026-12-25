// No console window on Windows, except in debug builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod amend_view;
mod app;
mod scene;
mod steps;
mod theme;
mod timeline;
mod worker;

use eframe::egui;

fn main() -> eframe::Result {
    follow_backend::init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("follow-me")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([760.0, 480.0])
            // On Linux, the overlay is an egui window, and this picks a display mode
            // that allows it to be transparent. Windows uses a layered window, so
            // its main window needs nothing special.
            .with_transparent(cfg!(not(windows))),
        ..Default::default()
    };
    eframe::run_native(
        "follow-me",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
