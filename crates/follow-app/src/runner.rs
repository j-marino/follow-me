//! Runs a preset on its own thread while the main thread watches hotkeys. Used
//! by both `play` and the daemon.

use anyhow::Result;
use follow_backend::LockState;
use follow_core::event::{mono_us, InputEvent};
use follow_core::hotkey::{ActivityDetector, HotkeyAction, Hotkeys, InputPause};
use follow_core::player::{
    play, Controls, Injector, PlayPlan, RealClock, RunReport, StopReason, StopSignal,
};
use follow_core::preset::{OnUserInput, Resume};
use follow_core::recording::Recording;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How often the lock is checked while something runs or records. This is how
/// long input can reach a lock screen for.
pub(crate) const LOCK_POLL: Duration = Duration::from_millis(20);
/// Where the lock can't be read, there's no point asking that often.
pub(crate) const UNKNOWN_POLL: Duration = Duration::from_millis(500);
/// Several polls long, so a busy computer doesn't let go of held keys.
const ANSWER_LASTS_US: u64 = 250_000;
const _: () = assert!(ANSWER_LASTS_US > 5 * LOCK_POLL.as_micros() as u64);
/// How long a readable lock can go unreadable before the run stops.
const LOST_US: u64 = 2_000_000;

fn kind_of(event: &InputEvent) -> &'static str {
    match event {
        InputEvent::Key { .. } => "a key",
        InputEvent::Button { .. } => "a mouse button",
        InputEvent::Wheel { .. } => "scrolling",
        InputEvent::MoveRel { .. } | InputEvent::MoveAbs { .. } => "mouse movement",
    }
}

fn not_started(signal: StopSignal) -> RunReport {
    RunReport {
        reason: StopReason::Signal(signal),
        loops_completed: 0,
        events_sent: 0,
        elapsed_us: 0,
        final_lag_us: 0,
        max_lag_us: 0,
    }
}

/// Stops a run when the screen locks, and keeps renewing its permission to send
/// while it's unlocked. On its own thread, as asking can hang.
fn watch_lock(
    controls: &Controls,
    finished: &AtomicBool,
    strict: bool,
    lock_state: &impl Fn() -> LockState,
    answered: &Sender<()>,
) {
    let mut last_unlocked = None;
    while !finished.load(Ordering::SeqCst) {
        // When it was asked, as the answer is no newer than that.
        let asked = mono_us();
        let state = lock_state();
        let stop = match state {
            LockState::Unlocked => {
                last_unlocked = Some(asked);
                controls.allow_until(asked + ANSWER_LASTS_US);
                false
            }
            LockState::Locked => true,
            LockState::Unknown => {
                strict || last_unlocked.is_some_and(|at| mono_us().saturating_sub(at) > LOST_US)
            }
        };
        if stop {
            controls.stop(StopSignal::ScreenLocked);
        }
        let _ = answered.send(());
        if stop {
            return;
        }
        thread::sleep(match last_unlocked {
            Some(_) => LOCK_POLL,
            None => UNKNOWN_POLL,
        });
    }
}

pub struct RunRequest {
    pub recording: Recording,
    pub plan: PlayPlan,
    pub start_delay_secs: u64,
    pub on_user_input: OnUserInput,
    pub resume: Resume,
    pub resume_after_us: u64,
    pub reverse_input: bool,
    /// An unknown lock state stops the run, as for schedules.
    pub strict_lock: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunStatus {
    /// Seconds until playback starts; 0 once it has.
    pub countdown: u64,
    pub paused: bool,
    pub paused_by_input: bool,
    pub loops: u64,
}

pub struct RunHandle {
    controls: Arc<Controls>,
    armed: Arc<AtomicBool>,
    countdown: Arc<AtomicU64>,
    on_user_input: OnUserInput,
    resume: Resume,
    resume_after_us: u64,
    reverse_input: bool,
    /// Mouse movement made during the current pause.
    moved: (i64, i64),
    /// Set while paused by the user's own input, not by the hotkey.
    input_pause: Option<InputPause>,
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

        let (answered, first_answer) = mpsc::channel();
        {
            let (controls, finished, strict) =
                (controls.clone(), finished.clone(), request.strict_lock);
            thread::spawn(move || watch_lock(&controls, &finished, strict, &lock_state, &answered));
        }

        let countdown = Arc::new(AtomicU64::new(request.start_delay_secs));
        let (on_user_input, resume, resume_after_us, reverse_input) = (
            request.on_user_input,
            request.resume,
            request.resume_after_us,
            request.reverse_input,
        );
        let join = {
            let (controls, armed, countdown) = (controls.clone(), armed.clone(), countdown.clone());
            thread::spawn(move || {
                struct Finish(Arc<AtomicBool>);
                impl Drop for Finish {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::SeqCst);
                    }
                }
                let _finish = Finish(finished);

                let _ = first_answer.recv();
                if let Some(signal) = controls.stop_signal() {
                    return Ok(not_started(signal));
                }
                let mut injector = make_injector()?;
                let clock = RealClock::new();
                for remaining in (1..=request.start_delay_secs).rev() {
                    println!("starting in {remaining}...");
                    countdown.store(remaining, Ordering::SeqCst);
                    for _ in 0..20 {
                        if let Some(signal) = controls.stop_signal() {
                            return Ok(not_started(signal));
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                countdown.store(0, Ordering::SeqCst);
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
            countdown,
            on_user_input,
            resume,
            resume_after_us,
            reverse_input,
            moved: (0, 0),
            input_pause: None,
            detector: ActivityDetector::default(),
            join,
        }
    }

    fn pause_run(&mut self) {
        self.detector = ActivityDetector::default();
        self.moved = (0, 0);
        self.controls.set_paused(true);
    }

    fn resume_run(&mut self) {
        if self.reverse_input && self.moved != (0, 0) {
            self.controls.request_reversal(-self.moved.0, -self.moved.1);
        }
        self.moved = (0, 0);
        self.input_pause = None;
        // Movement while paused says nothing about the resumed run.
        self.detector = ActivityDetector::default();
        self.controls.set_paused(false);
    }

    /// Handles a physical event. Returns the new paused state if it changed.
    pub fn on_event(&mut self, event: &InputEvent, at_us: u64, hotkeys: &Hotkeys) -> Option<bool> {
        let ignoring = self.on_user_input == OnUserInput::Ignore;
        match hotkeys.action(event) {
            Some(HotkeyAction::Panic) => self.stop(StopSignal::Panic),
            Some(HotkeyAction::PlayPause) if ignoring => {}
            Some(HotkeyAction::PlayPause) => {
                if self.controls.is_paused() {
                    self.resume_run();
                    return Some(false);
                }
                self.pause_run();
                return Some(true);
            }
            Some(HotkeyAction::Record | HotkeyAction::Overlay) => {}
            None if self.controls.is_paused() => {
                if let InputEvent::MoveRel { dx, dy } = *event {
                    self.moved.0 += i64::from(dx);
                    self.moved.1 += i64::from(dy);
                }
                if let Some(pause) = &mut self.input_pause {
                    pause.note(event, at_us);
                }
            }
            None => {
                let watching = !ignoring && self.armed.load(Ordering::SeqCst);
                if watching && self.detector.is_activity(event, hotkeys) {
                    // Never which key: under the daemon this goes to the journal.
                    println!("physical input detected: {}", kind_of(event));
                    if self.on_user_input == OnUserInput::Abort {
                        self.stop(StopSignal::UserInput);
                    } else {
                        // Motion below the threshold still moved the camera.
                        self.moved = self.detector.motion();
                        self.controls.set_paused(true);
                        let mut pause = InputPause::new(at_us);
                        pause.note(event, at_us);
                        self.input_pause = Some(pause);
                        return Some(true);
                    }
                }
            }
        }
        None
    }

    /// Call regularly. Returns true if a run paused by input just resumed.
    pub fn tick(&mut self, now_us: u64) -> bool {
        let ready = self.resume == Resume::Continue
            && self
                .input_pause
                .as_ref()
                .is_some_and(|p| p.idle_for(self.resume_after_us, now_us));
        if ready {
            self.resume_run();
        }
        ready
    }

    /// Sets the paused state directly, as a GUI button does.
    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            self.pause_run();
        } else {
            self.resume_run();
        }
    }

    pub fn status(&self) -> RunStatus {
        RunStatus {
            countdown: self.countdown.load(Ordering::SeqCst),
            paused: self.controls.is_paused(),
            paused_by_input: self.input_pause.is_some(),
            loops: self.controls.loops_completed(),
        }
    }

    pub fn stop(&self, signal: StopSignal) {
        self.controls.stop(signal);
    }

    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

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
            overlay: k("F8"),
        }
    }
    fn press(key: &str) -> InputEvent {
        InputEvent::Key {
            key: k(key),
            down: true,
        }
    }
    fn release(key: &str) -> InputEvent {
        InputEvent::Key {
            key: k(key),
            down: false,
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
                vary: Default::default(),
                mouse_resolved: false,
            },
            start_delay_secs: delay,
            on_user_input: if abort {
                OnUserInput::Abort
            } else {
                OnUserInput::Ignore
            },
            resume: Resume::Rest,
            resume_after_us: 100_000,
            reverse_input: false,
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

    /// Waits for the player's thread, rather than guessing how long it takes.
    fn wait_until(inj: &Shared, what: &str, done: impl Fn(&[InputEvent]) -> bool) {
        let begin = Instant::now();
        while !done(&inj.0.lock().unwrap().log) {
            assert!(begin.elapsed() < Duration::from_secs(5), "never {what}");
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
        h.on_event(&press("F12"), 0, &hotkeys());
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
        h.on_event(&InputEvent::MoveRel { dx: 50, dy: 0 }, 0, &hotkeys());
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
        h.on_event(&InputEvent::MoveRel { dx: 50, dy: 0 }, 0, &hotkeys());
        thread::sleep(Duration::from_millis(30));
        assert!(!h.is_finished());
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    #[test]
    fn input_during_countdown_does_not_abort_but_panic_does() {
        let (mut h, inj) = spawn(request(true, false, 1), LockState::Unlocked);
        h.on_event(&press("KeyA"), 0, &hotkeys());
        thread::sleep(Duration::from_millis(100));
        assert!(!h.is_finished());
        h.on_event(&press("F12"), 0, &hotkeys());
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
        assert_eq!(h.on_event(&press("F10"), 0, &hotkeys()), Some(true));
        thread::sleep(Duration::from_millis(30));
        h.on_event(&InputEvent::MoveRel { dx: 500, dy: 0 }, 0, &hotkeys());
        thread::sleep(Duration::from_millis(30));
        assert!(!h.is_finished());
        assert_released(&inj);
        assert_eq!(h.on_event(&press("F10"), 0, &hotkeys()), Some(false));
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

    fn pausing(resume: Resume) -> RunRequest {
        let mut r = request(true, false, 0);
        r.on_user_input = OnUserInput::Pause;
        r.resume = resume;
        r
    }

    #[test]
    fn nothing_is_sent_when_it_starts_locked() {
        let inj = Shared::default();
        let copy = inj.clone();
        let slow_to_say = || {
            thread::sleep(Duration::from_millis(40));
            LockState::Locked
        };
        let h = RunHandle::spawn(
            request(false, false, 0),
            move || Ok(Box::new(copy) as Box<dyn Injector>),
            slow_to_say,
        );
        let begin = Instant::now();
        while !h.is_finished() {
            assert!(begin.elapsed() < Duration::from_secs(5), "never finished");
            thread::sleep(Duration::from_millis(2));
        }
        h.finish().unwrap();
        assert!(inj.0.lock().unwrap().log.is_empty());
    }

    #[test]
    fn locking_stops_within_a_moment() {
        let locked = Arc::new(AtomicBool::new(false));
        let (inj, seen) = (Shared::default(), locked.clone());
        let copy = inj.clone();
        let h = RunHandle::spawn(
            request(false, false, 0),
            move || Ok(Box::new(copy) as Box<dyn Injector>),
            move || match seen.load(Ordering::SeqCst) {
                true => LockState::Locked,
                false => LockState::Unlocked,
            },
        );
        wait_for_first_event(&inj);
        locked.store(true, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(150));
        assert!(h.is_finished(), "still running");
        h.finish().unwrap();
        assert_released(&inj);
    }

    #[test]
    fn no_answer_lets_go_of_everything_until_there_is_one() {
        let hung = Arc::new(AtomicBool::new(false));
        let (inj, seen) = (Shared::default(), hung.clone());
        let copy = inj.clone();
        let h = RunHandle::spawn(
            request(false, false, 0),
            move || Ok(Box::new(copy) as Box<dyn Injector>),
            move || {
                while seen.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(5));
                }
                LockState::Unlocked
            },
        );
        wait_for_first_event(&inj);
        hung.store(true, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(500));
        assert_released(&inj);
        hung.store(false, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(150));
        assert_eq!(inj.0.lock().unwrap().log.last(), Some(&press("KeyW")));
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    #[test]
    fn a_panic_in_playback_lets_go_and_fails_the_run() {
        #[derive(Clone, Default)]
        struct Panicky(Shared);
        impl Injector for Panicky {
            fn inject(&mut self, e: &InputEvent) -> Result<()> {
                assert!(!matches!(e, InputEvent::MoveRel { .. }), "a bug");
                self.0.inject(e)
            }
            fn home(&mut self) -> Result<()> {
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        let mut req = request(false, false, 0);
        req.recording.events.insert(
            1,
            TimedEvent {
                t: 1_000,
                event: InputEvent::MoveRel { dx: 1, dy: 0 },
            },
        );
        let inj = Panicky::default();
        let copy = inj.clone();
        let h = RunHandle::spawn(
            req,
            move || Ok(Box::new(copy) as Box<dyn Injector>),
            || LockState::Unlocked,
        );
        let err = h.finish().unwrap_err();
        assert!(err.to_string().contains("panicked"), "{err}");
        assert_released(&inj.0);
    }

    #[test]
    fn what_is_printed_about_input_is_the_same_for_every_key() {
        assert_eq!(kind_of(&press("KeyH")), "a key");
        assert_eq!(kind_of(&press("KeyH")), kind_of(&press("Digit2")));
    }

    #[test]
    fn input_pauses_in_place_and_rest_waits_for_the_hotkey() {
        let (mut h, inj) = spawn(pausing(Resume::Rest), LockState::Unlocked);
        wait_for_first_event(&inj);
        assert_eq!(h.on_event(&press("KeyA"), 1000, &hotkeys()), Some(true));
        assert!(h.status().paused_by_input);
        thread::sleep(Duration::from_millis(30));
        assert_released(&inj);
        assert!(!h.tick(u64::MAX), "rest never resumes by itself");
        assert!(!h.is_finished(), "pausing doesn't end the run");
        assert_eq!(h.on_event(&press("F10"), 2000, &hotkeys()), Some(false));
        assert!(!h.status().paused_by_input);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            inj.0.lock().unwrap().log.last(),
            Some(&press("KeyW")),
            "continues from where it was"
        );
        h.on_event(&press("F12"), 3000, &hotkeys());
        assert_eq!(
            h.finish().unwrap().reason,
            StopReason::Signal(StopSignal::Panic)
        );
    }

    #[test]
    fn continue_resumes_after_idle_only_once_everything_is_released() {
        let (mut h, inj) = spawn(pausing(Resume::Continue), LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&press("KeyA"), 1000, &hotkeys());
        assert!(!h.tick(500_000), "KeyA is still held");
        let up = InputEvent::Key {
            key: k("KeyA"),
            down: false,
        };
        assert_eq!(h.on_event(&up, 600_000, &hotkeys()), None);
        assert!(!h.tick(650_000), "not idle for long enough");
        h.on_event(&InputEvent::MoveRel { dx: 1, dy: 0 }, 690_000, &hotkeys());
        assert!(!h.tick(750_000), "moving the mouse restarts the idle time");
        assert!(h.tick(790_000));
        assert!(!h.status().paused);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(inj.0.lock().unwrap().log.last(), Some(&press("KeyW")));
        // A new touch pauses it again rather than being ignored.
        assert_eq!(h.on_event(&press("KeyB"), 900_000, &hotkeys()), Some(true));
        h.on_event(&press("F12"), 950_000, &hotkeys());
        h.finish().unwrap();
        assert_released(&inj);
    }

    #[test]
    fn panic_still_works_while_paused_by_input() {
        let (mut h, inj) = spawn(pausing(Resume::Rest), LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&press("KeyA"), 1000, &hotkeys());
        h.on_event(&press("F12"), 2000, &hotkeys());
        assert_eq!(
            h.finish().unwrap().reason,
            StopReason::Signal(StopSignal::Panic)
        );
    }

    #[test]
    fn hotkey_pause_is_not_ended_by_idling() {
        let mut r = request(true, false, 0);
        r.on_user_input = OnUserInput::Pause;
        r.resume = Resume::Continue;
        let (mut h, inj) = spawn(r, LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&press("F10"), 1000, &hotkeys());
        assert!(!h.tick(u64::MAX));
        assert!(h.status().paused);
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    /// The net mouse motion injected so far.
    fn net_motion(inj: &Shared) -> (i64, i64) {
        inj.0
            .lock()
            .unwrap()
            .log
            .iter()
            .fold((0, 0), |a, e| match *e {
                InputEvent::MoveRel { dx, dy } => (a.0 + i64::from(dx), a.1 + i64::from(dy)),
                _ => a,
            })
    }

    #[test]
    fn auto_reversal_undoes_movement_made_during_a_pause() {
        let mut r = pausing(Resume::Continue);
        r.reverse_input = true;
        let (mut h, inj) = spawn(r, LockState::Unlocked);
        wait_for_first_event(&inj);
        // This move trips the pause, so it counts too.
        h.on_event(&InputEvent::MoveRel { dx: 30, dy: 5 }, 1000, &hotkeys());
        h.on_event(&InputEvent::MoveRel { dx: 70, dy: -25 }, 2000, &hotkeys());
        wait_until(&inj, "let go of W", |log| {
            log.last() == Some(&release("KeyW"))
        });
        assert!(h.tick(500_000));
        wait_until(&inj, "pressed W again", |log| {
            log.last() == Some(&press("KeyW"))
        });
        assert_eq!(net_motion(&inj), (-100, 20));
        assert_eq!(
            inj.0.lock().unwrap().log.last(),
            Some(&press("KeyW")),
            "held keys come back after moving"
        );
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    #[test]
    fn without_reversal_nothing_is_undone() {
        let (mut h, inj) = spawn(pausing(Resume::Continue), LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&InputEvent::MoveRel { dx: 100, dy: 0 }, 1000, &hotkeys());
        assert!(h.tick(500_000));
        thread::sleep(Duration::from_millis(30));
        assert_eq!(net_motion(&inj), (0, 0));
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    #[test]
    fn reversal_also_covers_a_hotkey_pause_and_the_rest_mode_resume() {
        let mut r = pausing(Resume::Rest);
        r.reverse_input = true;
        let (mut h, inj) = spawn(r, LockState::Unlocked);
        wait_for_first_event(&inj);
        h.on_event(&press("F10"), 1000, &hotkeys());
        h.on_event(&InputEvent::MoveRel { dx: -50, dy: 10 }, 2000, &hotkeys());
        h.on_event(&press("F10"), 3000, &hotkeys());
        thread::sleep(Duration::from_millis(40));
        assert_eq!(net_motion(&inj), (50, -10));
        h.stop(StopSignal::Interrupted);
        h.finish().unwrap();
    }

    #[test]
    fn ignore_mode_obeys_only_the_panic_hotkey() {
        let (mut h, inj) = spawn(request(false, false, 0), LockState::Unlocked);
        wait_for_first_event(&inj);
        assert_eq!(h.on_event(&press("F10"), 1000, &hotkeys()), None);
        assert!(!h.status().paused);
        h.on_event(&press("KeyA"), 1000, &hotkeys());
        h.on_event(&InputEvent::MoveRel { dx: 999, dy: 0 }, 1000, &hotkeys());
        thread::sleep(Duration::from_millis(20));
        assert!(!h.is_finished() && !h.status().paused);
        h.on_event(&press("F12"), 2000, &hotkeys());
        assert_eq!(
            h.finish().unwrap().reason,
            StopReason::Signal(StopSignal::Panic)
        );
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
