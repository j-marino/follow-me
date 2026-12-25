//! The long-running state machine behind the daemon and the GUI: global
//! hotkeys, one run or recording at a time, and schedules.

use crate::runner::{RunHandle, RunRequest, RunStatus};
use crate::session::RecordSession;
use crate::{log_line, log_report, request_for};
use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use follow_backend::LockState;
use follow_core::event::{mono_us, CapturedEvent, InputEvent};
use follow_core::hotkey::{HotkeyAction, Hotkeys};
use follow_core::keys::Key;
use follow_core::player::{Injector, StopSignal};
use follow_core::preset::{Preset, PresetStore};
use follow_core::scheduler::{Decision, Scheduler};
use std::fs;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const STATE_FILE: &str = "scheduler-last-check";
const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(30);
const SCHEDULE_TICK: Duration = Duration::from_secs(1);

/// What the controller is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Running { name: String, status: RunStatus },
    RecordCountdown { name: String, seconds: u64 },
    Recording { name: String, events: u64 },
}

/// Lets tests run without real input devices.
pub type InjectorFactory = fn() -> Result<Box<dyn Injector>>;
pub type LockCheck = fn() -> LockState;

struct ActiveRun {
    name: String,
    handle: RunHandle,
}

pub struct Controller {
    store: PresetStore,
    hotkeys: Hotkeys,
    rx: Receiver<CapturedEvent>,
    pub active_preset: Option<String>,
    run: Option<ActiveRun>,
    recording: Option<(String, RecordSession)>,
    pending_record: Option<(String, Instant)>,
    scheduler: Option<Scheduler<Local>>,
    last_tick: Instant,
    last_save: Instant,
    capture_lost: bool,
    overlay_presses: u64,
    /// Countdown when the record hotkey is pressed.
    record_countdown: Duration,
    /// The next key pressed is wanted as a new hotkey, not acted on.
    listening: bool,
    heard: Option<Key>,
    make_injector: InjectorFactory,
    lock_state: LockCheck,
}

fn load_last_check(store: &PresetStore) -> DateTime<Local> {
    fs::read_to_string(store.root().join(STATE_FILE))
        .ok()
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map_or_else(Local::now, |d| d.with_timezone(&Local))
}

impl Controller {
    pub fn new(store: PresetStore, hotkeys: Hotkeys, rx: Receiver<CapturedEvent>) -> Self {
        Self::with_backend(
            store,
            hotkeys,
            rx,
            follow_backend::new_injector,
            follow_backend::lock_state,
        )
    }

    pub fn with_backend(
        store: PresetStore,
        hotkeys: Hotkeys,
        rx: Receiver<CapturedEvent>,
        make_injector: InjectorFactory,
        lock_state: LockCheck,
    ) -> Self {
        Controller {
            store,
            hotkeys,
            rx,
            active_preset: None,
            run: None,
            recording: None,
            pending_record: None,
            scheduler: None,
            last_tick: Instant::now(),
            last_save: Instant::now(),
            capture_lost: false,
            overlay_presses: 0,
            record_countdown: Duration::ZERO,
            listening: false,
            heard: None,
            make_injector,
            lock_state,
        }
    }

    pub fn store(&self) -> &PresetStore {
        &self.store
    }

    pub fn hotkeys(&self) -> Hotkeys {
        self.hotkeys
    }

    /// Without capture there is no panic stop, so nothing may run.
    pub fn capture_lost(&self) -> bool {
        self.capture_lost
    }

    pub fn set_hotkeys(&mut self, hotkeys: Hotkeys) {
        self.hotkeys = hotkeys;
    }

    pub fn set_record_countdown(&mut self, countdown: Duration) {
        self.record_countdown = countdown;
    }

    pub fn record_countdown(&self) -> Duration {
        self.record_countdown
    }

    /// Treats the next key pressed as a new hotkey choice.
    pub fn listen_for_key(&mut self) {
        self.listening = true;
        self.heard = None;
    }

    pub fn stop_listening(&mut self) {
        self.listening = false;
    }

    /// The key chosen after [`Self::listen_for_key`].
    pub fn take_heard_key(&mut self) -> Option<Key> {
        self.heard.take()
    }

    /// How many times the overlay hotkey has been pressed, at any time.
    pub fn overlay_presses(&self) -> u64 {
        self.overlay_presses
    }

    pub fn is_busy(&self) -> bool {
        self.run.is_some() || self.recording.is_some() || self.pending_record.is_some()
    }

    /// Starts following schedules, reading them fresh from the presets. Returns
    /// what was scheduled, for display.
    pub fn enable_schedules(&mut self) -> Result<Vec<String>> {
        let mut items = Vec::new();
        for name in self.store.list()? {
            match self.store.load(&name) {
                Ok(preset) => {
                    if let Some(schedule) = preset.schedule {
                        items.push((name, schedule));
                    }
                }
                // One bad preset must not stop every other schedule.
                Err(e) => log_line(&self.store, &format!("{name}: ignored: {e:#}")),
            }
        }
        let scheduler =
            Scheduler::new(items, load_last_check(&self.store)).context("loading schedules")?;
        let summary = scheduler
            .upcoming()
            .into_iter()
            .map(|(name, next)| match next {
                Some(t) => format!("{name}: next at {}", t.format("%Y-%m-%d %H:%M:%S")),
                None => format!("{name}: never matches again"),
            })
            .collect();
        self.scheduler = Some(scheduler);
        Ok(summary)
    }

    pub fn disable_schedules(&mut self) {
        self.scheduler = None;
    }

    pub fn activity(&self) -> Activity {
        if let Some(run) = &self.run {
            return Activity::Running {
                name: run.name.clone(),
                status: run.handle.status(),
            };
        }
        if let Some((name, session)) = &self.recording {
            return Activity::Recording {
                name: name.clone(),
                events: session.count(),
            };
        }
        if let Some((name, at)) = &self.pending_record {
            return Activity::RecordCountdown {
                name: name.clone(),
                seconds: at.saturating_duration_since(Instant::now()).as_secs() + 1,
            };
        }
        Activity::Idle
    }

    fn spawn(&self, request: RunRequest) -> RunHandle {
        let make_injector = self.make_injector;
        let lock_state = self.lock_state;
        RunHandle::spawn(request, make_injector, lock_state)
    }

    pub fn start_run(&mut self, name: &str, scheduled: bool) -> bool {
        if self.capture_lost || self.is_busy() {
            return false;
        }
        match request_for(&self.store, name, scheduled) {
            Ok(request) => {
                let origin = if scheduled { " (schedule)" } else { "" };
                log_line(&self.store, &format!("{name}: started{origin}"));
                let handle = self.spawn(request);
                self.run = Some(ActiveRun {
                    name: name.to_string(),
                    handle,
                });
                true
            }
            Err(e) => {
                log_line(&self.store, &format!("{name}: could not start: {e:#}"));
                false
            }
        }
    }

    pub fn stop(&mut self, signal: StopSignal) {
        if let Some(run) = &self.run {
            run.handle.stop(signal);
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if let Some(run) = &mut self.run {
            run.handle.set_paused(paused);
        }
    }

    fn begin_recording(&mut self, name: &str) {
        let started = (|| {
            let preset: Preset = if self.store.exists(name)? {
                self.store.load(name)?
            } else {
                let preset = Preset::default();
                self.store.save(name, &preset)?;
                preset
            };
            if preset.uses_script() {
                log_line(
                    &self.store,
                    &format!("{name}: note, this preset has math steps, which play instead of the recording"),
                );
            }
            RecordSession::start(&self.store, name, &preset, self.hotkeys)
        })();
        match started {
            Ok(session) => {
                log_line(&self.store, &format!("{name}: recording"));
                self.recording = Some((name.to_string(), session));
            }
            Err(e) => log_line(&self.store, &format!("{name}: could not record: {e:#}")),
        }
    }

    /// Starts recording after a delay, leaving time to get to the target
    /// window, as the click that asked for it shouldn't be recorded.
    pub fn record_after(&mut self, name: &str, delay: Duration) {
        if !self.capture_lost && !self.is_busy() {
            self.pending_record = Some((name.to_string(), Instant::now() + delay));
        }
    }

    pub fn cancel_recording(&mut self) {
        self.pending_record = None;
        if let Some((name, session)) = self.recording.take() {
            session.cancel();
            log_line(
                &self.store,
                &format!("{name}: recording cancelled; any existing recording was kept"),
            );
        }
    }

    pub fn finish_recording(&mut self) {
        if let Some((name, session)) = self.recording.take() {
            match session.finish() {
                Ok(count) => log_line(
                    &self.store,
                    &format!("{name}: recording saved ({count} events)"),
                ),
                Err(e) => log_line(&self.store, &format!("{name}: {e:#}")),
            }
        }
    }

    fn on_event(&mut self, captured: &CapturedEvent) {
        if self.listening {
            if let InputEvent::Key { key, down: true } = captured.event {
                self.listening = false;
                self.heard = Some(key);
            }
            return;
        }
        let action = self.hotkeys.action(&captured.event);
        if action == Some(HotkeyAction::Overlay) {
            self.overlay_presses += 1;
            return;
        }

        if self.pending_record.is_some() {
            match action {
                Some(HotkeyAction::Panic) => self.cancel_recording(),
                // The hotkey means "now".
                Some(HotkeyAction::Record) => {
                    if let Some((name, _)) = self.pending_record.take() {
                        self.begin_recording(&name);
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some((_, session)) = &mut self.recording {
            match action {
                Some(HotkeyAction::Panic) => self.cancel_recording(),
                Some(HotkeyAction::Record) => self.finish_recording(),
                _ => {
                    if let Err(e) = session.feed(captured) {
                        log_line(&self.store, &format!("recording failed: {e:#}"));
                        self.cancel_recording();
                    }
                }
            }
            return;
        }
        if let Some(run) = &mut self.run {
            if let Some(paused) =
                run.handle
                    .on_event(&captured.event, captured.at_us, &self.hotkeys)
            {
                let paused_by_input = run.handle.status().paused_by_input;
                let message = match (paused, paused_by_input) {
                    (true, true) => "paused by your input",
                    (true, false) => "paused",
                    (false, _) => "resumed",
                };
                log_line(&self.store, &format!("{}: {message}", run.name));
            }
            return;
        }
        let no_preset = "no active preset to use this hotkey on";
        match action {
            Some(HotkeyAction::Record) => match self.active_preset.clone() {
                Some(name) if self.record_countdown.is_zero() => self.begin_recording(&name),
                Some(name) => self.record_after(&name, self.record_countdown),
                None => println!("{no_preset}"),
            },
            Some(HotkeyAction::PlayPause) => match self.active_preset.clone() {
                Some(name) => {
                    self.start_run(&name, false);
                }
                None => println!("{no_preset}"),
            },
            _ => {}
        }
    }

    fn reap_run(&mut self) {
        if self.run.as_ref().is_some_and(|r| r.handle.is_finished()) {
            if let Some(run) = self.run.take() {
                log_report(&self.store, &run.name, run.handle.finish());
            }
        }
    }

    fn tick_schedules(&mut self) {
        if self.last_tick.elapsed() < SCHEDULE_TICK {
            return;
        }
        self.last_tick = Instant::now();
        let busy = self.is_busy();
        let now = Local::now();
        let lock_state = self.lock_state;
        let Some(scheduler) = &mut self.scheduler else {
            return;
        };
        let decisions = scheduler.tick(&now, busy, || lock_state() != LockState::Unlocked);
        // Saved right away after a decision, or restarting could run the same
        // occurrence twice.
        let save_now = !decisions.is_empty();
        for (name, decision) in decisions {
            let note = match decision {
                Decision::Run => {
                    self.start_run(&name, true);
                    continue;
                }
                Decision::SkippedLocked => "skipped, screen locked or lock state unknown",
                Decision::SkippedBusy => "skipped, another run or recording is active",
                Decision::SkippedMissed => "skipped a missed run (on_missed = \"skip\")",
                Decision::Waiting => "waiting for the screen to unlock",
            };
            log_line(&self.store, &format!("{name}: {note}"));
        }
        if save_now || self.last_save.elapsed() >= STATE_SAVE_INTERVAL {
            self.last_save = Instant::now();
            let _ = fs::write(self.store.root().join(STATE_FILE), now.to_rfc3339());
        }
    }

    /// Handles input and timers, waiting up to `wait` for something to happen.
    /// Call in a loop, on a thread that nothing else can hold up: the panic
    /// stop depends on it.
    pub fn poll(&mut self, wait: Duration) {
        match self.rx.recv_timeout(wait) {
            Ok(event) => {
                self.on_event(&event);
                // Drain whatever else has arrived.
                while let Ok(event) = self.rx.try_recv() {
                    self.on_event(&event);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if !self.capture_lost {
                    self.capture_lost = true;
                    log_line(&self.store, "input capture stopped, so nothing can run");
                }
                self.stop(StopSignal::Panic);
                self.cancel_recording();
            }
        }
        if let Some(run) = &mut self.run {
            if run.handle.tick(mono_us()) {
                let name = run.name.clone();
                log_line(&self.store, &format!("{name}: resumed after you stopped"));
            }
        }
        self.reap_run();
        if self
            .pending_record
            .as_ref()
            .is_some_and(|(_, at)| Instant::now() >= *at)
        {
            if let Some((name, _)) = self.pending_record.take() {
                self.begin_recording(&name);
            }
        }
        self.tick_schedules();
    }

    /// Stops everything and waits for it, for a clean exit.
    pub fn shutdown(&mut self) {
        self.cancel_recording();
        if let Some(run) = self.run.take() {
            run.handle.stop(StopSignal::Interrupted);
            log_report(&self.store, &run.name, run.handle.finish());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use follow_core::player::LogInjector;
    use std::sync::mpsc::{channel, Sender};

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
    fn fake_injector() -> Result<Box<dyn Injector>> {
        Ok(Box::<LogInjector>::default())
    }
    fn unlocked() -> LockState {
        LockState::Unlocked
    }

    struct Rig {
        c: Controller,
        tx: Sender<CapturedEvent>,
        _tmp: tempfile::TempDir,
    }

    fn rig() -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = channel();
        let store = PresetStore::new(tmp.path().to_path_buf());
        let mut c = Controller::with_backend(store, hotkeys(), rx, fake_injector, unlocked);
        c.active_preset = Some("p".into());
        Rig { c, tx, _tmp: tmp }
    }

    impl Rig {
        fn press(&mut self, key: &str, down: bool) {
            self.tx
                .send(CapturedEvent {
                    at_us: mono_us(),
                    event: InputEvent::Key { key: k(key), down },
                })
                .unwrap();
            self.c.poll(Duration::from_millis(1));
        }
        fn tap(&mut self, key: &str) {
            self.press(key, true);
            self.press(key, false);
        }
        fn wait_idle(&mut self) {
            let begin = Instant::now();
            while self.c.is_busy() {
                assert!(begin.elapsed() < Duration::from_secs(5), "never finished");
                self.c.poll(Duration::from_millis(2));
            }
        }
    }

    #[test]
    fn hotkey_record_then_play() {
        let mut r = rig();
        r.tap("F9");
        assert!(matches!(r.c.activity(), Activity::Recording { .. }));
        r.tap("KeyA");
        assert_eq!(
            r.c.activity(),
            Activity::Recording {
                name: "p".into(),
                events: 2
            }
        );
        r.press("F9", true);
        assert_eq!(r.c.activity(), Activity::Idle);

        let store = r.c.store();
        let mut preset = store.load("p").unwrap();
        assert_eq!(store.load_recording("p", &preset).unwrap().events.len(), 2);
        preset.start_delay_secs = 0;
        store.save("p", &preset).unwrap();

        r.press("F9", false);
        r.tap("F10");
        assert!(matches!(r.c.activity(), Activity::Running { .. }) || !r.c.is_busy());
        r.wait_idle();
        let log = crate::recent_log().join("\n");
        assert!(log.contains("p: completed; 1 loops, 2 events"), "{log}");
    }

    #[test]
    fn overlay_hotkey_counts_any_time_and_is_never_recorded() {
        let mut r = rig();
        r.tap("F8");
        assert_eq!(r.c.overlay_presses(), 1);
        r.tap("F9");
        r.tap("F8");
        assert_eq!(r.c.overlay_presses(), 2);
        assert_eq!(
            r.c.activity(),
            Activity::Recording {
                name: "p".into(),
                events: 0
            }
        );
        r.c.cancel_recording();
    }

    #[test]
    fn record_hotkey_uses_the_countdown_and_a_second_press_skips_it() {
        let mut r = rig();
        r.c.set_record_countdown(Duration::from_secs(60));
        r.tap("F9");
        assert!(matches!(r.c.activity(), Activity::RecordCountdown { .. }));
        r.tap("F9");
        assert!(matches!(r.c.activity(), Activity::Recording { .. }));
        r.c.cancel_recording();
    }

    #[test]
    fn listening_takes_the_next_key_without_acting_on_it() {
        let mut r = rig();
        r.c.listen_for_key();
        r.tap("F9");
        assert_eq!(
            r.c.activity(),
            Activity::Idle,
            "it wasn't treated as a hotkey"
        );
        assert_eq!(r.c.take_heard_key(), Some(k("F9")));
        assert_eq!(r.c.take_heard_key(), None);
    }

    #[test]
    fn new_hotkeys_apply_straight_away() {
        let mut r = rig();
        let mut h = hotkeys();
        h.record = k("F6");
        r.c.set_hotkeys(h);
        r.tap("F9");
        assert_eq!(r.c.activity(), Activity::Idle);
        r.tap("F6");
        assert!(matches!(r.c.activity(), Activity::Recording { .. }));
        r.c.cancel_recording();
    }

    #[test]
    fn panic_cancels_recording_and_keeps_the_old_one() {
        let mut r = rig();
        r.tap("F9");
        r.tap("KeyA");
        r.press("F9", true);
        let before = {
            let p = r.c.store().load("p").unwrap();
            r.c.store().load_recording("p", &p).unwrap()
        };
        r.press("F9", false);
        r.tap("F9");
        r.tap("KeyB");
        r.tap("F12");
        assert_eq!(r.c.activity(), Activity::Idle);
        let p = r.c.store().load("p").unwrap();
        assert_eq!(r.c.store().load_recording("p", &p).unwrap(), before);
    }

    #[test]
    fn delayed_recording_counts_down_and_hotkey_cuts_it_short() {
        let mut r = rig();
        r.c.record_after("q", Duration::from_millis(30));
        assert!(matches!(r.c.activity(), Activity::RecordCountdown { .. }));
        r.tap("KeyA");
        let begin = Instant::now();
        while !matches!(r.c.activity(), Activity::Recording { .. }) {
            assert!(begin.elapsed() < Duration::from_secs(2));
            r.c.poll(Duration::from_millis(2));
        }
        assert_eq!(
            r.c.activity(),
            Activity::Recording {
                name: "q".into(),
                events: 0
            },
            "input before the start isn't kept"
        );
        r.c.cancel_recording();

        r.c.record_after("q", Duration::from_secs(60));
        r.tap("F9");
        assert!(matches!(r.c.activity(), Activity::Recording { .. }));
        r.c.cancel_recording();

        r.c.record_after("q", Duration::from_secs(60));
        r.tap("F12");
        assert_eq!(r.c.activity(), Activity::Idle);
    }

    #[test]
    fn only_one_thing_at_a_time_and_lost_capture_blocks_everything() {
        let mut r = rig();
        r.c.store()
            .save(
                "p",
                &Preset {
                    start_delay_secs: 30,
                    steps: vec![follow_core::math::Step::Wait {
                        duration: "1s".into(),
                    }],
                    ..Preset::default()
                },
            )
            .unwrap();
        assert!(r.c.start_run("p", false));
        assert!(!r.c.start_run("p", false));
        r.c.record_after("p", Duration::ZERO);
        assert!(matches!(r.c.activity(), Activity::Running { .. }));

        drop(r.tx);
        r.c.poll(Duration::from_millis(1));
        assert!(r.c.capture_lost());
        let begin = Instant::now();
        while r.c.is_busy() {
            assert!(begin.elapsed() < Duration::from_secs(5));
            r.c.poll(Duration::from_millis(2));
        }
        assert!(!r.c.start_run("p", false));
    }
}
