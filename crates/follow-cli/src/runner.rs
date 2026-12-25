//! Runs a preset on its own thread while the main thread watches hotkeys. Used
//! by both `play` and the daemon.

use anyhow::Result;
use follow_backend::LockState;
use follow_core::event::InputEvent;
use follow_core::hotkey::{ActivityDetector, HotkeyAction, Hotkeys};
use follow_core::player::{
    play, Controls, Injector, PlayPlan, RealClock, RunReport, StopReason, StopSignal,
};
use follow_core::recording::Recording;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

const LOCK_POLL: Duration = Duration::from_secs(2);

pub struct RunRequest {
    pub recording: Recording,
    pub plan: PlayPlan,
    pub start_delay_secs: u64,
    pub abort_on_user_input: bool,
    /// Scheduled runs stop if the lock state can't be determined either.
    pub strict_lock: bool,
}

pub struct RunHandle {
    controls: Arc<Controls>,
    /// Set once the countdown ends. Input before that is the user getting
    /// ready, not taking over.
    armed: Arc<AtomicBool>,
    abort_on_user_input: bool,
    detector: ActivityDetector,
    join: JoinHandle<Result<RunReport>>,
}

impl RunHandle {
    pub fn spawn(
        request: RunRequest,
        make_injector: impl FnOnce() -> Result<Box<dyn Injector>> + Send + 'static,
        lock_state: impl Fn() -> LockState + Send + 'static,
    ) -> RunHandle {
        let controls = Arc::new(Controls::default());
        let armed = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));

        {
            let (controls, finished, strict) =
                (controls.clone(), finished.clone(), request.strict_lock);
            thread::spawn(move || {
                while !finished.load(Ordering::SeqCst) {
                    let state = lock_state();
                    if state == LockState::Locked || (strict && state == LockState::Unknown) {
                        controls.stop(StopSignal::ScreenLocked);
                        return;
                    }
                    thread::sleep(LOCK_POLL);
                }
            });
        }

        let abort_on_user_input = request.abort_on_user_input;
        let join = {
            let (controls, armed) = (controls.clone(), armed.clone());
            thread::spawn(move || {
                // Marks the run finished even if playback panics.
                struct Finish(Arc<AtomicBool>);
                impl Drop for Finish {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _finish = Finish(finished);

                let mut injector = make_injector()?;
                let clock = RealClock::new();
                for remaining in (1..=request.start_delay_secs).rev() {
                    println!("starting in {remaining}...");
                    for _ in 0..20 {
                        if let Some(signal) = controls.stop_signal() {
                            return Ok(RunReport {
                                reason: StopReason::Signal(signal),
                                loops_completed: 0,
                                events_sent: 0,
                                elapsed_us: 0,
                                final_lag_us: 0,
                                max_lag_us: 0,
                            });
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                armed.store(true, Ordering::SeqCst);
                play(
                    &request.recording,
                    &request.plan,
                    &mut injector,
                    &clock,
                    &controls,
                )
            })
        };
        RunHandle {
            controls,
            armed,
            abort_on_user_input,
            detector: ActivityDetector::default(),
            join,
        }
    }

    /// Handles a physical event. Returns the new paused state if it toggled.
    pub fn on_event(&mut self, event: &InputEvent, hotkeys: &Hotkeys) -> Option<bool> {
        match hotkeys.action(event) {
            Some(HotkeyAction::Panic) => self.stop(StopSignal::Panic),
            Some(HotkeyAction::PlayPause) => {
                let paused = self.controls.toggle_pause();
                // Movement while paused says nothing about the resumed run.
                self.detector = ActivityDetector::default();
                return Some(paused);
            }
            Some(HotkeyAction::Record) => {}
            None => {
                let watching = self.abort_on_user_input
                    && self.armed.load(Ordering::SeqCst)
                    && !self.controls.is_paused();
                if watching && self.detector.is_activity(event, hotkeys) {
                    // Named so a false abort can be diagnosed from the output.
                    println!("stopping because of physical input: {event:?}");
                    self.stop(StopSignal::UserInput);
                }
            }
        }
        None
    }

    pub fn stop(&self, signal: StopSignal) {
        self.controls.stop(signal);
    }

    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

    /// Waits for the run to end. A panic in playback becomes a failed report;
    /// held input was already released while unwinding.
    pub fn finish(self) -> Result<RunReport> {
        match self.join.join() {
            Ok(result) => result,
            Err(_) => anyhow::bail!("playback thread panicked; held input was released"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::event::TimedEvent;
    use follow_core::keys::Key;
    use follow_core::player::{LogInjector, Repeat};
    use follow_core::preset::MouseMode;
    use follow_core::recording::Header;
    use std::sync::Mutex;
    use std::time::Instant;

    fn k(name: &str) -> Key {
        Key::from_name(name).unwrap()
    }
    fn hotkeys() -> Hotkeys {
        Hotkeys {
            record: k("F9"),
            play_pause: k("F10"),
            panic: k("F12"),
        }
    }
    fn press(key: &str) -> InputEvent {
        InputEvent::Key {
            key: k(key),
            down: true,
        }
    }

    /// Holds W, then waits far longer than any test runs.
    fn request(abort: bool, strict: bool, delay: u64) -> RunRequest {
        RunRequest {
            recording: Recording {
                header: Header::new(false),
                events: vec![
                    TimedEvent {
                        t: 0,
                        event: press("KeyW"),
                    },
                    TimedEvent {
                        t: 600_000_000,
                        event: InputEvent::Key {
                            key: k("KeyW"),
                            down: false,
                        },
                    },
                ],
            },
            plan: PlayPlan {
                speed: 1.0,
                repeat: Repeat::Forever,
                gap_us: 0,
                max_runtime_us: None,
                mouse: MouseMode::Relative,
            },
            start_delay_secs: delay,
            abort_on_user_input: abort,
            strict_lock: strict,
        }
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<LogInjector>>);
    impl Injector for Shared {
        fn inject(&mut self, e: &InputEvent) -> Result<()> {
            self.0.lock().unwrap().inject(e)
        }
        fn home(&mut self) -> Result<()> {
            Ok(())
        }
        fn supports_absolute(&self) -> bool {
            false
        }
    }

    fn spawn(req: RunRequest, lock: LockState) -> (RunHandle, Shared) {
        let inj = Shared::default();
        let for_run = inj.clone();
        let handle = RunHandle::spawn(
            req,
            move || Ok(Box::new(for_run) as Box<dyn Injector>),
            move || lock,
        );
        (handle, inj)
    }

    fn wait_for_first_event(inj: &Shared) {
        let begin = Instant::now();
        while inj.0.lock().unwrap().log.is_empty() {
            assert!(
                begin.elapsed() < Duration::from_secs(5),
                "playback never started"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn assert_released(inj: &Shared) {
        assert_eq!(
            inj.0.lock().unwrap().log.last(),
            Some(&InputEvent::Key {
                key: k("KeyW"),
                down: false
            })
        );
    }

    #[test]
    fn panic_hotkey_stops_quickly_and_releases() {
        let (mut h, inj) = spawn(request(true, false, 0), LockState::Unlocked);
        wait_for_first_event(&inj);
        let begin = Instant::now();
        h.on_event(&press("F12"), &hotkeys());
        let report = h.finish().unwrap();
        assert_eq!(report.reason, StopReason::Signal(StopSignal::Panic));
        assert!(
            begin.elapsed() < Duration::from_millis(50),
            "{:?}",
            begin.elapsed()
        );
        assert_released(&inj);
    }

    #[test]
    fn moving_the_mouse_aborts_when_enabled() {
        let (mut h, inj) = spawn(request(true, false, 0), LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&InputEvent::MoveRel { dx: 50, dy: 0 }, &hotkeys());
        assert_eq!(
            h.finish().unwrap().reason,
            StopReason::Signal(StopSignal::UserInput)
        );
        assert_released(&inj);
    }

    #[test]
    fn moving_the_mouse_is_ignored_when_disabled() {
        let (mut h, inj) = spawn(request(false, false, 0), LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&InputEvent::MoveRel { dx: 50, dy: 0 }, &hotkeys());
        thread::sleep(Duration::from_millis(30));
        assert!(!h.is_finished());
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    #[test]
    fn input_during_countdown_does_not_abort_but_panic_does() {
        let (mut h, inj) = spawn(request(true, false, 1), LockState::Unlocked);
        h.on_event(&press("KeyA"), &hotkeys());
        thread::sleep(Duration::from_millis(100));
        assert!(!h.is_finished());
        h.on_event(&press("F12"), &hotkeys());
        let report = h.finish().unwrap();
        assert_eq!(report.reason, StopReason::Signal(StopSignal::Panic));
        assert!(
            inj.0.lock().unwrap().log.is_empty(),
            "nothing sent during the countdown"
        );
    }

    #[test]
    fn input_while_paused_does_not_abort() {
        let (mut h, inj) = spawn(request(true, false, 0), LockState::Unlocked);
        wait_for_first_event(&inj);
        assert_eq!(h.on_event(&press("F10"), &hotkeys()), Some(true));
        thread::sleep(Duration::from_millis(30));
        h.on_event(&InputEvent::MoveRel { dx: 500, dy: 0 }, &hotkeys());
        thread::sleep(Duration::from_millis(30));
        assert!(!h.is_finished());
        assert_released(&inj);
        assert_eq!(h.on_event(&press("F10"), &hotkeys()), Some(false));
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            inj.0.lock().unwrap().log.last(),
            Some(&press("KeyW")),
            "pressed again on resume"
        );
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
        assert_released(&inj);
    }

    #[test]
    fn locking_the_screen_stops_the_run() {
        let (h, _inj) = spawn(request(false, false, 0), LockState::Locked);
        assert_eq!(
            h.finish().unwrap().reason,
            StopReason::Signal(StopSignal::ScreenLocked)
        );
    }

    #[test]
    fn unknown_lock_state_stops_only_scheduled_runs() {
        let (h, _) = spawn(request(false, true, 0), LockState::Unknown);
        assert_eq!(
            h.finish().unwrap().reason,
            StopReason::Signal(StopSignal::ScreenLocked)
        );

        let (h, inj) = spawn(request(false, false, 0), LockState::Unknown);
        wait_for_first_event(&inj);
        assert!(!h.is_finished());
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }
}
