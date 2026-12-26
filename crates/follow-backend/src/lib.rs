//! OS-specific capture and injection. Each module provides the same functions,
//! so adding an OS means adding one module here.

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

/// What follow-me is doing, which decides what input it needs to see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// Only the hotkeys.
    Idle,
    /// The next key, for choosing a hotkey.
    ChooseKey,
    /// Everything.
    Record,
    /// The hotkeys, and that you touched the keyboard or mouse.
    Play,
}

/// Tells capture what's needed now. Only Linux's input helper acts on it, as it
/// passes on no more than that; elsewhere everything is seen anyway.
pub fn set_capture_mode(mode: CaptureMode, hotkeys: &follow_core::hotkey::Hotkeys) {
    #[cfg(target_os = "linux")]
    linux_helper::set_mode(mode, hotkeys);
    #[cfg(not(target_os = "linux"))]
    let _ = (mode, hotkeys);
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

/// Whether this Windows build is running under Wine.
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

/// Registers `<exe> daemon <args>` to start at login, returning what was done.
pub fn install_autostart(exe: &std::path::Path, args: &[String]) -> Result<String> {
    imp::install_autostart(exe, args)
}

pub fn uninstall_autostart() -> Result<String> {
    imp::uninstall_autostart()
}

/// Whether combinations are matched here. On Linux, desktops bind them to
/// `follow-me play` instead.
pub const HUB_SUPPORTED: bool = cfg!(windows);

/// The combinations to match and swallow, or none. False where it isn't
/// supported.
pub fn set_hub(table: Option<Vec<follow_core::hub::Entry>>) -> bool {
    #[cfg(windows)]
    return imp::set_hub(table);
    #[cfg(not(windows))]
    {
        let _ = table;
        false
    }
}

/// Makes this process the one that matches combinations, if no other is.
pub fn claim_hub() -> bool {
    #[cfg(windows)]
    return imp::claim_hub();
    #[cfg(not(windows))]
    true
}

/// Makes this the one background hub. False if there's one already.
pub fn claim_background() -> bool {
    #[cfg(windows)]
    return imp::claim_background();
    #[cfg(not(windows))]
    true
}

pub fn request_background_quit() {
    #[cfg(windows)]
    imp::request_background_quit();
}

pub fn background_quit_requested() -> bool {
    #[cfg(windows)]
    return imp::background_quit_requested();
    #[cfg(not(windows))]
    false
}

/// Whether another program has a combination as its hotkey.
pub fn taken_elsewhere(combo: &follow_core::hub::Combo) -> bool {
    #[cfg(windows)]
    return imp::taken_elsewhere(combo);
    #[cfg(not(windows))]
    {
        let _ = combo;
        false
    }
}

/// Starts the hub at login, in the background.
pub fn install_hub_autostart(exe: &std::path::Path) -> Result<String> {
    #[cfg(windows)]
    return imp::install_hub_autostart(exe);
    #[cfg(not(windows))]
    {
        let _ = exe;
        anyhow::bail!("on this system, bind combinations in the desktop's shortcut settings")
    }
}

pub fn hub_autostart_installed() -> bool {
    #[cfg(windows)]
    return imp::hub_autostart_installed();
    #[cfg(not(windows))]
    false
}
