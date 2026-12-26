//! Placeholder so the workspace builds on other systems, such as macOS. All
//! input functions report that the OS isn't supported.

use crate::{Check, CheckStatus, LockState};
use anyhow::{bail, Result};
use follow_core::event::CapturedEvent;
use follow_core::player::Injector;
use std::sync::mpsc::Sender;

pub const SUPPORTS_ABSOLUTE: bool = false;

pub fn init() {}

pub fn start_capture(_: Sender<CapturedEvent>) -> Result<()> {
    bail!(
        "input capture is not implemented for {}",
        std::env::consts::OS
    )
}

pub fn new_injector() -> Result<Box<dyn Injector>> {
    bail!(
        "input injection is not implemented for {}",
        std::env::consts::OS
    )
}

pub fn open_overlay(
    _: (i32, i32),
    _: (i32, i32),
    _: std::sync::Arc<dyn Fn() + Send + Sync>,
) -> Option<Result<Box<dyn crate::NativeOverlay>>> {
    None
}

pub fn virtual_screen() -> Option<(i32, i32, i32, i32)> {
    None
}

pub fn monitors() -> Vec<follow_core::screens::Area> {
    Vec::new()
}

pub fn lock_state() -> LockState {
    LockState::Unknown
}

pub fn doctor() -> Vec<Check> {
    vec![Check {
        name: "platform".into(),
        status: CheckStatus::Fail,
        detail: format!("{} is not supported yet", std::env::consts::OS),
    }]
}

pub fn install_autostart(_: &std::path::Path, _: &[String]) -> Result<String> {
    bail!("autostart is not implemented for {}", std::env::consts::OS)
}

pub fn uninstall_autostart() -> Result<String> {
    bail!("autostart is not implemented for {}", std::env::consts::OS)
}
