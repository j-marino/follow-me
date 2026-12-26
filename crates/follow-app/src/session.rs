//! A recording in progress. Writes to a temporary file, so cancelling or
//! crashing never damages the existing recording.
//!
//! Nothing is written until the screen is known to have been unlocked when it
//! happened, or the password typed to unlock would be saved.

use crate::runner::{LOCK_POLL, UNKNOWN_POLL};
use anyhow::{bail, Result};
use follow_backend::LockState;
use follow_core::event::{mono_us, CapturedEvent, TimedEvent};
use follow_core::hotkey::Hotkeys;
use follow_core::preset::{create_private, MouseMode, Preset, PresetStore};
use follow_core::recorder::Recorder;
use follow_core::recording::{Header, RecordingWriter};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

/// How far behind an "unlocked" answer events are written. Lock screens appear
/// a moment before they say so, and the keys that lock the screen come just
/// before that, so shouldn't be replayed.
const HOLD_BACK_US: u64 = 1_000_000;
/// With longer between answers, the screen could have locked and unlocked unseen.
const MAX_GAP_US: u64 = 2_000_000;

/// Why a recording ended by itself.
pub const CUT_SHORT: &str =
    "stopped as the screen locked or couldn't be checked, leaving out the end";
pub const LOCK_UNKNOWN: &str = "warning: can't tell when the screen locks here, so stop recording before you lock it, or your password will be recorded";

pub struct RecordSession {
    recorder: Recorder<File>,
    tmp: PathBuf,
    target: PathBuf,
    lock: LockGuard,
    checks: Receiver<(u64, LockState)>,
    lock_state: fn() -> LockState,
}

/// A finished recording.
#[derive(Debug)]
pub struct Saved {
    pub count: u64,
    /// Whether it ended by itself, for [`CUT_SHORT`].
    pub cut_short: bool,
}

/// Holds events back until they're known to be from an unlocked screen.
struct LockGuard {
    waiting: VecDeque<(u64, TimedEvent)>,
    /// Whether this system can say. If it never has, only "locked" stops it.
    can_tell: bool,
    checked_us: u64,
    stopped: bool,
}

impl LockGuard {
    fn new(at_us: u64, state: LockState) -> Self {
        LockGuard {
            waiting: VecDeque::new(),
            can_tell: state == LockState::Unlocked,
            checked_us: at_us,
            stopped: state == LockState::Locked,
        }
    }

    fn hold(&mut self, at_us: u64, event: TimedEvent) {
        if !self.stopped {
            self.waiting.push_back((at_us, event));
        }
    }

    /// Takes the state at `at_us`, and returns what's safe to write up to
    /// `hold_back` before then.
    fn checked(&mut self, at_us: u64, state: LockState, hold_back: u64) -> Vec<TimedEvent> {
        if self.stopped {
            return Vec::new();
        }
        let unsure = self.can_tell
            && (state == LockState::Unknown || at_us.saturating_sub(self.checked_us) > MAX_GAP_US);
        if state == LockState::Locked || unsure {
            self.stopped = true;
            self.waiting.clear();
            return Vec::new();
        }
        self.can_tell |= state == LockState::Unlocked;
        self.checked_us = at_us;
        let mut safe = Vec::new();
        while let Some(&(t, event)) = self.waiting.front() {
            if t.saturating_add(hold_back) > at_us {
                break;
            }
            safe.push(event);
            self.waiting.pop_front();
        }
        safe
    }
}

/// Asks on its own thread, as asking can be slow and mustn't hold up hotkeys.
/// It ends when the receiver is dropped.
fn watch(lock_state: fn() -> LockState, can_tell: bool) -> Receiver<(u64, LockState)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut can_tell = can_tell;
        loop {
            thread::sleep(if can_tell { LOCK_POLL } else { UNKNOWN_POLL });
            // When it was asked, as the answer may be older than its arrival.
            let at = mono_us();
            let state = lock_state();
            can_tell |= state == LockState::Unlocked;
            if tx.send((at, state)).is_err() {
                return;
            }
        }
    });
    rx
}

impl RecordSession {
    pub fn start(
        store: &PresetStore,
        name: &str,
        preset: &Preset,
        hotkeys: Hotkeys,
        lock_state: fn() -> LockState,
    ) -> Result<RecordSession> {
        // Before homing too, which would move the lock screen's pointer.
        let state = lock_state();
        if state == LockState::Locked {
            bail!("the screen is locked, or another user is using it");
        }
        // Wayland can't report pointer position, so absolute mode starts both
        // recording and replay from a known corner.
        let homed =
            preset.mouse_mode == MouseMode::Absolute && !follow_backend::supports_absolute();
        if homed {
            println!("moving the pointer to the top-left corner...");
            follow_backend::new_injector()?.home()?;
        }
        let target = store.recording_path(name, preset)?;
        let tmp = target.with_extension("jsonl.tmp");
        let writer = RecordingWriter::new(create_private(&tmp)?, &Header::new(homed))?;
        let now = mono_us();
        Ok(RecordSession {
            recorder: Recorder::new(writer, now, hotkeys),
            tmp,
            target,
            lock: LockGuard::new(now, state),
            checks: watch(lock_state, state == LockState::Unlocked),
            lock_state,
        })
    }

    /// False means [`LOCK_UNKNOWN`] needs saying.
    pub fn can_tell_when_locked(&self) -> bool {
        self.lock.can_tell
    }

    pub fn feed(&mut self, captured: &CapturedEvent) {
        if let Some(event) = self.recorder.accept(captured) {
            self.lock.hold(captured.at_us, event);
        }
    }

    /// Writes what's safe to. True means it has stopped and is to be finished.
    pub fn poll(&mut self) -> Result<bool> {
        while let Ok((at, state)) = self.checks.try_recv() {
            for event in self.lock.checked(at, state, HOLD_BACK_US) {
                self.recorder.write(&event)?;
            }
        }
        Ok(self.lock.stopped)
    }

    pub fn count(&self) -> u64 {
        self.recorder.count + self.lock.waiting.len() as u64
    }

    /// Saves the recording, keeping any previous one as `.bak`.
    pub fn finish(mut self) -> Result<Saved> {
        let saved = self.save();
        if saved.is_err() {
            let _ = fs::remove_file(&self.tmp);
        }
        saved
    }

    fn save(&mut self) -> Result<Saved> {
        if !self.poll()? {
            // Still unlocked at the end, so the last second is safe too.
            let (at, state) = (mono_us(), (self.lock_state)());
            for event in self.lock.checked(at, state, 0) {
                self.recorder.write(&event)?;
            }
        }
        let (count, cut_short) = (self.recorder.count, self.lock.stopped);
        if count == 0 {
            let why = if cut_short {
                format!("{CUT_SHORT}; ")
            } else {
                String::new()
            };
            bail!("{why}nothing was recorded, so the existing recording was kept");
        }
        if self.target.exists() {
            fs::rename(&self.target, self.target.with_extension("jsonl.bak"))?;
        }
        fs::rename(&self.tmp, &self.target)?;
        Ok(Saved { count, cut_short })
    }

    pub fn cancel(self) {
        let _ = fs::remove_file(&self.tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::InputEvent;
    use LockState::{Locked, Unknown, Unlocked};

    const S: u64 = 1_000_000;

    fn holding(start: LockState, times: &[u64]) -> LockGuard {
        let mut guard = LockGuard::new(0, start);
        for &t in times {
            let event = InputEvent::MoveRel { dx: 1, dy: 0 };
            guard.hold(t, TimedEvent { t, event });
        }
        guard
    }

    fn times(events: Vec<TimedEvent>) -> Vec<u64> {
        events.into_iter().map(|e| e.t).collect()
    }

    #[test]
    fn events_wait_until_the_screen_is_known_to_have_been_unlocked() {
        let mut g = holding(Unlocked, &[S, 2 * S, 3 * S]);
        assert!(times(g.checked(S + S / 2, Unlocked, S)).is_empty());
        assert_eq!(times(g.checked(3 * S, Unlocked, S)), [S, 2 * S]);
        assert_eq!(times(g.checked(3 * S + 1, Unlocked, 0)), [3 * S]);
    }

    #[test]
    fn locking_drops_what_was_waiting_for_good() {
        let mut g = holding(Unlocked, &[S, 2 * S]);
        assert!(times(g.checked(2 * S, Locked, S)).is_empty());
        assert!(g.stopped && g.waiting.is_empty());
        g.hold(
            3 * S,
            TimedEvent {
                t: 3 * S,
                event: InputEvent::END_MARKER,
            },
        );
        assert!(times(g.checked(4 * S, Unlocked, 0)).is_empty());
    }

    #[test]
    fn losing_the_lock_state_counts_as_locked() {
        let mut g = holding(Unlocked, &[S]);
        assert!(times(g.checked(2 * S, Unknown, S)).is_empty());
        assert!(g.stopped);
    }

    #[test]
    fn a_gap_between_answers_counts_as_locked() {
        let mut g = holding(Unlocked, &[S]);
        assert!(times(g.checked(MAX_GAP_US + 1, Unlocked, S)).is_empty());
        assert!(g.stopped);
    }

    #[test]
    fn systems_that_cant_tell_still_record() {
        let mut g = holding(Unknown, &[S]);
        assert_eq!(times(g.checked(9 * S, Unknown, S)), [S]);
        assert!(!g.stopped);
        g.checked(10 * S, Locked, S);
        assert!(g.stopped);
    }
}
