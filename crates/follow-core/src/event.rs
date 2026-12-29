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

impl InputEvent {
    /// Does nothing but mark where a script ends, as the player takes a loop's
    /// length from its last event. It's a scroll of nothing because that, unlike a
    /// move of nothing, survives both mouse modes and Remove mouse movement.
    pub const END_MARKER: InputEvent = InputEvent::Wheel { dx: 0, dy: 0 };

    pub fn is_end_marker(&self) -> bool {
        *self == Self::END_MARKER
    }

    pub fn is_motion(&self) -> bool {
        matches!(
            self,
            InputEvent::MoveRel { .. } | InputEvent::MoveAbs { .. }
        )
    }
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
    /// Set on a hub combination's trigger, press and release, with the
    /// mapping's id. Such events are the hub's, never a recording's or a run's.
    pub hub: Option<u16>,
}

impl CapturedEvent {
    pub fn new(at_us: u64, event: InputEvent) -> Self {
        CapturedEvent {
            at_us,
            event,
            hub: None,
        }
    }
}

/// Microseconds on a process-wide monotonic clock.
pub fn mono_us() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}
