//! OS-specific capture and injection. Each module provides the same functions,
//! so adding an OS means adding one module here.

use follow_core::player::Injector;

#[cfg(target_os = "linux")]
mod linux;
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
    /// Schedules treat this as locked; they must never risk typing at a
    /// password prompt.
    Unknown,
}

/// Process-wide setup, such as timer resolution and DPI awareness.
pub fn init() {
    imp::init()
}

/// Streams physical input to `tx` for the life of the process. Input sent by
/// follow-me itself is filtered out.
pub fn start_capture(tx: Sender<CapturedEvent>) -> Result<()> {
    imp::start_capture(tx)
}

pub fn new_injector() -> Result<Box<dyn Injector>> {
    imp::new_injector()
}

/// Whether this OS can position the pointer and read its position directly.
pub fn supports_absolute() -> bool {
    imp::SUPPORTS_ABSOLUTE
}

/// The title of the overlay's toolbar window. A native overlay looks for this to
/// keep the toolbar above itself.
pub const OVERLAY_TOOLS_TITLE: &str = "follow-me tools";

/// Pointer and key input sent to a native overlay window.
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
    /// Shows an image of the window's size, `width * height * 4` bytes.
    fn show_frame(&mut self, rgba: &[u8]);
    /// Whether clicks go through to what's underneath, or to the overlay's events.
    fn set_click_through(&mut self, through: bool);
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

pub fn doctor() -> Vec<Check> {
    imp::doctor()
}

/// Registers `<exe> daemon <args>` to start at login, returning what was done.
pub fn install_autostart(exe: &std::path::Path, args: &[String]) -> Result<String> {
    imp::install_autostart(exe, args)
}

pub fn uninstall_autostart() -> Result<String> {
    imp::uninstall_autostart()
}
