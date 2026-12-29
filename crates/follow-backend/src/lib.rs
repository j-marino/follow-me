//! OS-specific capture and injection. Each OS module provides the same functions.

use follow_core::player::Injector;
use follow_core::screens::Area;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod linux_helper;
#[cfg(target_os = "linux")]
use linux as imp;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(not(any(target_os = "linux", windows)))]
mod unsupported;
#[cfg(not(any(target_os = "linux", windows)))]
use unsupported as imp;

mod autostart;
mod hook;

#[cfg(not(windows))]
use no_hub as hub_imp;
#[cfg(windows)]
use windows as hub_imp;

use anyhow::Result;
use follow_core::event::CapturedEvent;
use std::sync::mpsc::Sender;

/// One line of `follow-me doctor` output.
#[derive(Clone, Debug)]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockState {
    Locked,
    Unlocked,
    /// Locked for scheduled runs (`unknown_lock_state_stops_only_scheduled_runs`).
    Unknown,
}

pub fn init() {
    imp::init()
}

/// Physical input only: follow-me's own is filtered out.
pub fn start_capture(tx: Sender<CapturedEvent>) -> Result<()> {
    imp::start_capture(tx)
}

pub fn new_injector() -> Result<Box<dyn Injector>> {
    imp::new_injector()
}

/// What input follow-me needs to see. Only Linux's helper acts on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    Idle,
    ChooseKey,
    Record,
    Play,
}

pub fn set_capture_mode(mode: CaptureMode, hotkeys: &follow_core::hotkey::Hotkeys) {
    #[cfg(target_os = "linux")]
    linux_helper::set_mode(mode, hotkeys);
    #[cfg(not(target_os = "linux"))]
    let _ = (mode, hotkeys);
}

pub fn supports_absolute() -> bool {
    imp::SUPPORTS_ABSOLUTE
}

/// A native overlay finds its toolbar window by this title.
pub const OVERLAY_TOOLS_TITLE: &str = "follow-me tools";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverlayEvent {
    Press { x: f32, y: f32 },
    Move { x: f32, y: f32, shift: bool },
    Release { x: f32, y: f32 },
    Undo,
    Escape,
}

/// A see-through window over the whole desktop that shows a premultiplied RGBA
/// image and stays on top. `None` where the OS has no such thing: the GUI then
/// uses its own transparent window, which works on Linux.
pub fn open_overlay(
    position: (i32, i32),
    size: (i32, i32),
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
) -> Option<Result<Box<dyn NativeOverlay>>> {
    imp::open_overlay(position, size, wake)
}

pub trait NativeOverlay {
    /// `width * height * 4` bytes.
    fn show_frame(&mut self, rgba: &[u8]);
    fn set_click_through(&mut self, through: bool);
    /// Left, top, right and bottom of what can still be clicked while the overlay
    /// has the mouse, where that's this program's own window.
    fn set_let_through(&mut self, areas: &[(i32, i32, i32, i32)]);
    /// Input since the last call.
    fn events(&mut self) -> Vec<OverlayEvent>;
    fn size(&self) -> (i32, i32);
}

/// The whole desktop across all monitors, in physical pixels: x, y, width and
/// height. `None` where the OS doesn't say, as on Wayland.
pub fn virtual_screen() -> Option<(i32, i32, i32, i32)> {
    imp::virtual_screen()
}

pub fn lock_state() -> LockState {
    imp::lock_state()
}

#[cfg(windows)]
pub fn under_wine() -> bool {
    imp::under_wine()
}

/// Waits for input that hasn't been seen yet, for at most `timeout`, and not at
/// all if a message is waiting.
#[cfg(windows)]
pub fn wait_for_new_input(timeout: Option<std::time::Duration>) {
    imp::wait_for_new_input(timeout)
}

/// Every monitor in physical pixels, the primary first. Empty where the system
/// doesn't say where they are, as on Wayland.
pub fn monitors() -> Vec<Area> {
    imp::monitors()
}

pub fn doctor() -> Vec<Check> {
    imp::doctor()
}

/// Registers `<exe> daemon <args>` to start at login.
pub fn install_autostart(exe: &std::path::Path, args: &[String]) -> Result<String> {
    imp::install_autostart(exe, args)
}

pub fn uninstall_autostart() -> Result<String> {
    imp::uninstall_autostart()
}

/// On Linux, desktops bind combinations to `follow-me play` instead.
pub const HUB_SUPPORTED: bool = cfg!(windows);

/// False where it isn't supported.
pub fn set_hub(table: Option<Vec<follow_core::hub::Entry>>) -> bool {
    hub_imp::set_hub(table)
}

/// Makes this process the one that matches combinations, if no other is.
pub fn claim_hub() -> bool {
    hub_imp::claim_hub()
}

/// False if there's a background hub already.
pub fn claim_background() -> bool {
    hub_imp::claim_background()
}

pub fn request_background_quit() {
    hub_imp::request_background_quit()
}

pub fn background_quit_requested() -> bool {
    hub_imp::background_quit_requested()
}

/// Whether another program has the combination as its hotkey.
pub fn taken_elsewhere(combo: &follow_core::hub::Combo) -> bool {
    hub_imp::taken_elsewhere(combo)
}

pub fn install_hub_autostart(exe: &std::path::Path) -> Result<String> {
    hub_imp::install_hub_autostart(exe)
}

pub fn hub_autostart_installed() -> bool {
    hub_imp::hub_autostart_installed()
}

#[cfg(not(windows))]
mod no_hub {
    use anyhow::Result;
    use follow_core::hub::{Combo, Entry};

    pub fn set_hub(_: Option<Vec<Entry>>) -> bool {
        false
    }

    pub fn claim_hub() -> bool {
        true
    }

    pub fn claim_background() -> bool {
        true
    }

    pub fn request_background_quit() {}

    pub fn background_quit_requested() -> bool {
        false
    }

    pub fn taken_elsewhere(_: &Combo) -> bool {
        false
    }

    pub fn install_hub_autostart(_: &std::path::Path) -> Result<String> {
        anyhow::bail!("on this system, bind combinations in the desktop's shortcut settings")
    }

    pub fn hub_autostart_installed() -> bool {
        false
    }
}
