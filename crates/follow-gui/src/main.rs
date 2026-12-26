// No console window on Windows, except in debug builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod amend_view;
mod app;
mod arrows;
mod bar;
mod hub_view;
mod manager;
mod monitor;
mod pacing;
mod preview;
mod scene;
mod steps;
mod templates_view;
mod theme;
#[cfg(windows)]
mod wine;
mod worker;

use eframe::egui;

fn main() -> eframe::Result {
    follow_backend::init();
    if std::env::args().any(|a| a == "--background") {
        background();
        return Ok(());
    }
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
    let creator: eframe::AppCreator<'_> = Box::new(|cc| Ok(Box::new(app::App::new(cc))));
    #[cfg(windows)]
    if follow_backend::under_wine() {
        return wine::run("follow-me", options, creator);
    }
    eframe::run_native("follow-me", options, creator)
}

/// The hub and schedules with no window, until another follow-me asks it to
/// stop. Only one runs at a time.
fn background() {
    use follow_app::controller::Controller;
    use std::time::Duration;
    if !follow_backend::claim_background() {
        return;
    }
    let Ok(store) = follow_app::default_store() else {
        return;
    };
    let config = store.config().unwrap_or_default();
    let (tx, rx) = std::sync::mpsc::channel();
    if let Err(e) = follow_backend::start_capture(tx) {
        follow_app::log_line(
            &store,
            &format!("hub: can't start in the background: {e:#}"),
        );
        return;
    }
    let mut controller = Controller::new(store, config.hotkeys(), rx);
    controller.enable_hub();
    if let Err(e) = controller.enable_schedules() {
        follow_app::log_line(controller.store(), &format!("schedules: {e:#}"));
    }
    follow_app::log_line(controller.store(), "hub: running in the background");
    while !controller.capture_lost() {
        controller.poll(Duration::from_millis(50));
        if follow_backend::background_quit_requested() {
            break;
        }
    }
    controller.shutdown();
    follow_app::log_line(controller.store(), "hub: stopped running in the background");
}
