//! The event model shared by capture, recording files and playback.

use crate::keys::Key;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "e", rename_all = "snake_case")]
pub enum InputEvent {
    Key {
        key: Key,
        down: bool,
    },
    Button {
        button: MouseButton,
        down: bool,
    },
    /// Relative motion. This is what games with a captured cursor respond to.
    MoveRel {
        dx: i32,
        dy: i32,
    },
    /// Virtual-desktop pixels. Only recorded where the OS exposes the pointer
    /// position, which Wayland does not.
    MoveAbs {
        x: i32,
        y: i32,
    },
    /// Whole wheel detents; positive is up / right.
    Wheel {
        dx: i32,
        dy: i32,
    },
}

/// An event `t` microseconds after the start of a recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedEvent {
    pub t: u64,
    #[serde(flatten)]
    pub event: InputEvent,
}

/// A physical event from a capture backend, stamped with [`mono_us`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapturedEvent {
    pub at_us: u64,
    pub event: InputEvent,
}

/// Microseconds on a process-wide monotonic clock.
pub fn mono_us() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}
