//! The long-running state machine behind the daemon and the GUI: global
//! hotkeys, one run or recording at a time, and schedules.

use crate::runner::{RunHandle, RunStatus};
use crate::session::{RecordSession, CUT_SHORT, LOCK_UNKNOWN};
use crate::{log_line, log_report, request_for};
use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use follow_backend::LockState;
use follow_core::event::MouseButton;
use follow_core::event::{mono_us, CapturedEvent, InputEvent};
use follow_core::hotkey::{HotkeyAction, Hotkeys};
use follow_core::hub::{Combo, Countdown, DuringRun, Entry, Hub, Matcher, Trigger};
use follow_core::keys::Key;
use follow_core::player::{Injector, StopSignal};
use follow_core::preset::{Preset, PresetStore};
use follow_core::scheduler::{Decision, Scheduler};
use std::collections::BTreeSet;
use std::fs;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const STATE_FILE: &str = "scheduler-last-check";
const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(30);
const SCHEDULE_TICK: Duration = Duration::from_secs(1);
/// How long a combination may stay held before its run is given up.
const HUB_RELEASE_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Running { name: String, status: RunStatus },
    RecordCountdown { name: String, seconds: u64 },
    Recording { name: String, events: u64 },
}

pub type InjectorFactory = fn() -> Result<Box<dyn Injector>>;
pub type LockCheck = fn() -> LockState;

struct ActiveRun {
    name: String,
    handle: RunHandle,
}

/// A combination that was pressed, waiting for its keys to be let go (and,
/// for Replace, for the other run to finish) before it plays.
struct HubWait {
    preset: String,
    countdown: Countdown,
    keys: Vec<Key>,
    button: Option<MouseButton>,
    give_up: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubState {
    Off,
    On,
    /// Another follow-me (background mode) has it.
    Elsewhere,
    Unsupported,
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
    record_countdown: Duration,
    listening: bool,
    heard: Option<Key>,
    make_injector: InjectorFactory,
    lock_state: LockCheck,
    told: Option<(follow_backend::CaptureMode, Hotkeys)>,
    held_keys: BTreeSet<Key>,
    held_buttons: Vec<MouseButton>,
    hub: Hub,
    /// `hub.toml`'s modified time when it was read.
    hub_read: Option<std::time::SystemTime>,
    hub_wanted: bool,
    hub_owner: bool,
    hub_told: Option<Vec<Entry>>,
    hub_skipped: Vec<String>,
    hub_wait: Option<HubWait>,
    combo_listener: Option<Matcher>,
    heard_combo: Option<Combo>,
    last_hub_check: Option<Instant>,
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
            told: None,
            held_keys: BTreeSet::new(),
            held_buttons: Vec::new(),
            hub: Hub::default(),
            hub_read: None,
            hub_wanted: false,
            hub_owner: false,
            hub_told: None,
            hub_skipped: Vec::new(),
            hub_wait: None,
            combo_listener: None,
            heard_combo: None,
            last_hub_check: None,
        }
    }

    /// Matches the hub's combinations from now on, once no other follow-me
    /// has them, reading `hub.toml` again whenever it changes.
    pub fn enable_hub(&mut self) {
        self.hub_wanted = true;
        self.last_hub_check = None;
        self.sync_hub();
    }

    pub fn hub_state(&self) -> HubState {
        if !follow_backend::HUB_SUPPORTED {
            HubState::Unsupported
        } else if self.hub_wanted && !self.hub_owner {
            HubState::Elsewhere
        } else if self.hub_owner && self.hub.on {
            HubState::On
        } else {
            HubState::Off
        }
    }

    pub fn hub_skipped(&self) -> &[String] {
        &self.hub_skipped
    }

    /// Reads `hub.toml` now, rather than within a second.
    pub fn reload_hub(&mut self) {
        self.last_hub_check = None;
        self.hub_read = None;
        self.sync_hub();
    }

    fn sync_hub(&mut self) {
        if self
            .last_hub_check
            .is_some_and(|t| t.elapsed() < SCHEDULE_TICK)
        {
            return;
        }
        self.last_hub_check = Some(Instant::now());
        if self.hub_wanted && !self.hub_owner {
            self.hub_owner = follow_backend::claim_hub();
        }
        let modified = fs::metadata(self.store.hub_path())
            .and_then(|m| m.modified())
            .ok();
        if self.hub_read.is_none() || modified != self.hub_read {
            self.hub_read = modified.or(Some(std::time::SystemTime::UNIX_EPOCH));
            match self.store.hub() {
                Ok((hub, problems)) => {
                    for p in &problems {
                        log_line(&self.store, &format!("hub: {p}"));
                    }
                    self.hub = hub;
                }
                Err(e) => log_line(&self.store, &format!("hub: {e:#}")),
            }
            self.hub_told = None;
        }
        self.tell_hub();
    }

    fn tell_hub(&mut self) {
        let store = &self.store;
        let (table, skipped) = self
            .hub
            .table(&self.hotkeys, |p| store.exists(p).unwrap_or(false));
        if skipped != self.hub_skipped {
            for s in &skipped {
                log_line(&self.store, &format!("hub: skipped {s}"));
            }
            self.hub_skipped = skipped;
        }
        let active = self.hub_owner
            && self.hub.on
            && !self.listening
            && self.combo_listener.is_none()
            && !self.capture_lost;
        let table = if active { table } else { Vec::new() };
        if self.hub_told.as_ref() != Some(&table) {
            follow_backend::set_hub(Some(table.clone()));
            self.hub_told = Some(table);
        }
    }

    /// Treats the next combination pressed as a new mapping's, not acted on.
    pub fn listen_for_combo(&mut self) {
        self.combo_listener = Some(Matcher::default());
        self.heard_combo = None;
        self.tell_hub();
    }

    pub fn stop_listening_for_combo(&mut self) {
        self.combo_listener = None;
        self.tell_hub();
    }

    pub fn is_listening_for_combo(&self) -> bool {
        self.combo_listener.is_some()
    }

    pub fn take_heard_combo(&mut self) -> Option<Combo> {
        self.heard_combo.take()
    }

    fn note_held(&mut self, event: &InputEvent) {
        match *event {
            InputEvent::Key { key, down: true } => {
                self.held_keys.insert(key);
            }
            InputEvent::Key { key, down: false } => {
                self.held_keys.remove(&key);
            }
            InputEvent::Button { button, down } => {
                self.held_buttons.retain(|b| *b != button);
                if down {
                    self.held_buttons.push(button);
                }
            }
            _ => {}
        }
    }

    fn hub_pressed(&mut self, id: u16) {
        let Some(mapping) = self.hub.mappings.get(usize::from(id)).cloned() else {
            return;
        };
        let Ok(combo) = mapping.combo() else {
            return;
        };
        let name = mapping.preset.clone();
        let say = |c: &Self, what: &str| log_line(&c.store, &format!("hub: {name} {what}"));
        if self.recording.is_some() || self.pending_record.is_some() {
            say(self, "not started, recording");
            return;
        }
        if self.hub_wait.is_some() {
            return;
        }
        if self.capture_lost {
            say(self, "not started, input capture stopped");
            return;
        }
        if let Some(run) = &self.run {
            if run.name == name {
                run.handle.stop(StopSignal::Interrupted);
                say(self, "stopped");
                return;
            }
            match mapping.during_run {
                DuringRun::Ignore => {
                    let other = run.name.clone();
                    say(self, &format!("not started, {other} is running"));
                    return;
                }
                DuringRun::Replace => {
                    run.handle.stop(StopSignal::Interrupted);
                }
            }
        }
        if (self.lock_state)() == LockState::Locked {
            say(self, "not started, screen locked");
            return;
        }
        let (keys, button) = combo.keys();
        self.hub_wait = Some(HubWait {
            preset: name,
            countdown: mapping.countdown,
            keys,
            button,
            give_up: Instant::now() + HUB_RELEASE_WAIT,
        });
    }

    fn tick_hub_wait(&mut self) {
        let Some(wait) = &self.hub_wait else {
            return;
        };
        let held = wait.keys.iter().any(|k| self.held_keys.contains(k))
            || wait.button.is_some_and(|b| self.held_buttons.contains(&b));
        if held || self.run.is_some() {
            if Instant::now() >= wait.give_up {
                let what = if held {
                    "the combination was held too long"
                } else {
                    "the other run didn't stop"
                };
                log_line(
                    &self.store,
                    &format!("hub: {} not started, {what}", wait.preset),
                );
                self.hub_wait = None;
            }
            return;
        }
        let Some(wait) = self.hub_wait.take() else {
            return;
        };
        if (self.lock_state)() == LockState::Locked {
            log_line(
                &self.store,
                &format!("hub: {} not started, screen locked", wait.preset),
            );
            return;
        }
        let countdown = match wait.countdown {
            Countdown::None => Some(0),
            Countdown::Preset => None,
        };
        self.start_run_with(&wait.preset, false, countdown, " (hub)");
    }

    /// On Linux the helper passes on no more than this
    /// (`typing_is_only_seen_while_recording_or_choosing_a_key`).
    fn tell_capture(&mut self) {
        use follow_backend::CaptureMode;
        let mode = if self.listening || self.combo_listener.is_some() {
            CaptureMode::ChooseKey
        } else if self.recording.is_some() {
            CaptureMode::Record
        } else if self.run.is_some() {
            CaptureMode::Play
        } else {
            CaptureMode::Idle
        };
        if self.told != Some((mode, self.hotkeys)) {
            follow_backend::set_capture_mode(mode, &self.hotkeys);
            self.told = Some((mode, self.hotkeys));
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
        self.tell_hub();
    }

    pub fn set_record_countdown(&mut self, countdown: Duration) {
        self.record_countdown = countdown;
    }

    pub fn record_countdown(&self) -> Duration {
        self.record_countdown
    }

    pub fn listen_for_key(&mut self) {
        self.listening = true;
        self.heard = None;
        self.tell_hub();
    }

    pub fn stop_listening(&mut self) {
        self.listening = false;
        self.tell_hub();
    }

    pub fn take_heard_key(&mut self) -> Option<Key> {
        self.heard.take()
    }

    pub fn overlay_presses(&self) -> u64 {
        self.overlay_presses
    }

    pub fn is_busy(&self) -> bool {
        self.run.is_some()
            || self.recording.is_some()
            || self.pending_record.is_some()
            || self.hub_wait.is_some()
    }

    /// Reads schedules fresh from the presets. Returns what was scheduled.
    pub fn enable_schedules(&mut self) -> Result<Vec<String>> {
        let mut items = Vec::new();
        for name in self.store.list()? {
            match self.store.load(&name) {
                Ok(preset) => {
                    if let Some(schedule) = preset.schedule {
                        items.push((name, schedule));
                    }
                }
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

    pub fn start_run(&mut self, name: &str, scheduled: bool) -> bool {
        let origin = if scheduled { " (schedule)" } else { "" };
        self.start_run_with(name, scheduled, None, origin)
    }

    fn start_run_with(
        &mut self,
        name: &str,
        scheduled: bool,
        countdown: Option<u64>,
        origin: &str,
    ) -> bool {
        if self.capture_lost || self.is_busy() {
            return false;
        }
        match request_for(&self.store, name, scheduled) {
            Ok(mut request) => {
                if let Some(secs) = countdown {
                    request.start_delay_secs = secs;
                }
                log_line(&self.store, &format!("{name}: started{origin}"));
                self.run = Some(ActiveRun {
                    name: name.to_string(),
                    handle: RunHandle::spawn(request, self.make_injector, self.lock_state),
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
            RecordSession::start(&self.store, name, &preset, self.hotkeys, self.lock_state)
        })();
        match started {
            Ok(session) => {
                log_line(&self.store, &format!("{name}: recording"));
                if !session.can_tell_when_locked() {
                    log_line(&self.store, &format!("{name}: {LOCK_UNKNOWN}"));
                }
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
                Ok(saved) => {
                    // One line: the GUI shows only the last.
                    let why = if saved.cut_short {
                        format!(", {CUT_SHORT}")
                    } else {
                        String::new()
                    };
                    log_line(
                        &self.store,
                        &format!("{name}: recording saved ({} events){why}", saved.count),
                    );
                }
                Err(e) => log_line(&self.store, &format!("{name}: {e:#}")),
            }
        }
    }

    fn on_event(&mut self, captured: &CapturedEvent) {
        self.note_held(&captured.event);
        if let Some(listener) = &mut self.combo_listener {
            listener.on_event(&captured.event);
            // The left and right buttons are for clicking Cancel.
            let heard = match Trigger::of(&captured.event) {
                Some((Trigger::Button(MouseButton::Left | MouseButton::Right), _)) => None,
                Some((trigger, true)) => Some(Combo {
                    mods: listener.mods(),
                    trigger,
                }),
                _ => None,
            };
            if heard.is_some() {
                self.heard_combo = heard;
                self.combo_listener = None;
                self.tell_hub();
            }
            return;
        }
        if let Some(id) = captured.hub {
            if matches!(
                captured.event,
                InputEvent::Key { down: true, .. } | InputEvent::Button { down: true, .. }
            ) {
                self.hub_pressed(id);
            }
            return;
        }
        if self.listening {
            if let InputEvent::Key { key, down: true } = captured.event {
                self.listening = false;
                self.heard = Some(key);
                self.tell_hub();
            }
            return;
        }
        let action = self.hotkeys.action(&captured.event);
        if action == Some(HotkeyAction::Panic) {
            if let Some(wait) = self.hub_wait.take() {
                log_line(&self.store, &format!("hub: {} cancelled", wait.preset));
            }
        }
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
                _ => session.feed(captured),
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

    fn watch_recording(&mut self) {
        let Some((_, session)) = &mut self.recording else {
            return;
        };
        match session.poll() {
            Ok(false) => {}
            Ok(true) => self.finish_recording(),
            Err(e) => {
                log_line(&self.store, &format!("recording failed: {e:#}"));
                self.cancel_recording();
            }
        }
    }

    fn reap_run(&mut self) {
        if let Some(run) = self.run.take_if(|r| r.handle.is_finished()) {
            log_report(&self.store, &run.name, run.handle.finish());
        }
    }

    fn tick_schedules(&mut self) {
        if self.last_tick.elapsed() < SCHEDULE_TICK {
            return;
        }
        // Background mode has them, as it has the hub.
        if self.hub_wanted && !self.hub_owner {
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
            let _ = follow_core::templates::replace_file(
                &self.store.root().join(STATE_FILE),
                now.to_rfc3339().as_bytes(),
            );
        }
    }

    /// Handles input and timers, waiting up to `wait` for something to happen.
    /// Call in a loop, on a thread that nothing else can hold up: the panic
    /// stop depends on it.
    pub fn poll(&mut self, wait: Duration) {
        match self.rx.recv_timeout(wait) {
            Ok(event) => {
                self.on_event(&event);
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
        self.tick_hub_wait();
        self.watch_recording();
        if let Some((name, _)) = self.pending_record.take_if(|(_, at)| Instant::now() >= *at) {
            self.begin_recording(&name);
        }
        self.tick_schedules();
        if self.hub_wanted {
            self.sync_hub();
        }
        self.tell_capture();
    }

    pub fn shutdown(&mut self) {
        self.cancel_recording();
        if let Some(run) = self.run.take() {
            run.handle.stop(StopSignal::Interrupted);
            log_report(&self.store, &run.name, run.handle.finish());
        }
    }
}

#[cfg(test)]
// Tests set up files directly; only saves need to be atomic.
#[allow(clippy::disallowed_methods)]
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
                .send(CapturedEvent::new(
                    mono_us(),
                    InputEvent::Key { key: k(key), down },
                ))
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
    fn one_bad_preset_doesnt_stop_the_other_schedules() {
        let mut r = rig();
        let scheduled = Preset {
            schedule: Some(follow_core::preset::ScheduleConfig {
                cron: "0 9 * * *".into(),
                on_missed: Default::default(),
                on_locked: Default::default(),
            }),
            ..Preset::default()
        };
        r.c.store().save("good", &scheduled).unwrap();
        r.c.store().save("bad", &Preset::default()).unwrap();
        let bad = r.c.store().dir("bad").unwrap().join("preset.toml");
        fs::write(bad, "nonsense = [").unwrap();
        let summary = r.c.enable_schedules().unwrap();
        assert_eq!(summary.len(), 1, "{summary:?}");
        assert!(summary[0].starts_with("good: next at"), "{summary:?}");
    }

    #[test]
    fn typing_is_only_seen_while_recording_or_choosing_a_key() {
        use follow_backend::CaptureMode;
        let mut r = rig();
        let told = |r: &Rig| r.c.told.map(|(mode, _)| mode);
        r.c.poll(Duration::from_millis(1));
        assert_eq!(told(&r), Some(CaptureMode::Idle));
        r.c.listen_for_key();
        r.c.poll(Duration::from_millis(1));
        assert_eq!(told(&r), Some(CaptureMode::ChooseKey));
        r.c.stop_listening();
        r.tap("F9");
        assert_eq!(told(&r), Some(CaptureMode::Record));
        r.tap("F12");
        assert_eq!(told(&r), Some(CaptureMode::Idle));
        r.c.store()
            .save(
                "hold",
                &Preset {
                    start_delay_secs: 0,
                    steps: vec![follow_core::math::Step::Hold {
                        keys: vec![k("KeyW")],
                        buttons: Vec::new(),
                        duration: "600s".into(),
                    }],
                    ..Preset::default()
                },
            )
            .unwrap();
        assert!(r.c.start_run("hold", false));
        r.c.poll(Duration::from_millis(1));
        assert_eq!(told(&r), Some(CaptureMode::Play));
        r.c.shutdown();
    }

    #[test]
    fn recording_wont_start_while_locked() {
        let mut r = rig();
        r.c.lock_state = || LockState::Locked;
        r.tap("F9");
        assert_eq!(r.c.activity(), Activity::Idle);
    }

    #[test]
    fn locking_stops_a_recording_without_what_was_typed_after() {
        static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        fn state() -> LockState {
            if LOCKED.load(std::sync::atomic::Ordering::SeqCst) {
                LockState::Locked
            } else {
                LockState::Unlocked
            }
        }
        let mut r = rig();
        r.c.lock_state = state;
        r.tap("F9");
        r.tap("KeyA");
        let wait = |r: &mut Rig, how_long: Duration| {
            let until = Instant::now() + how_long;
            while Instant::now() < until {
                r.c.poll(Duration::from_millis(10));
            }
        };
        wait(&mut r, Duration::from_millis(2200));
        LOCKED.store(true, std::sync::atomic::Ordering::SeqCst);
        r.tap("KeyH");
        wait(&mut r, Duration::from_millis(1200));
        assert_eq!(r.c.activity(), Activity::Idle, "still recording");
        let p = r.c.store().load("p").unwrap();
        let saved = r.c.store().load_recording("p", &p).unwrap().events;
        let keys: Vec<InputEvent> = saved.iter().map(|e| e.event).collect();
        let a = |down| InputEvent::Key {
            key: k("KeyA"),
            down,
        };
        assert_eq!(keys, [a(true), a(false)]);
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

    /// What the logging injector below was sent, by every run in this test.
    static SENT: std::sync::Mutex<Vec<InputEvent>> = std::sync::Mutex::new(Vec::new());

    struct Logging;
    impl Injector for Logging {
        fn inject(&mut self, event: &InputEvent) -> Result<()> {
            SENT.lock().unwrap().push(*event);
            Ok(())
        }
        fn home(&mut self) -> Result<()> {
            Ok(())
        }
        fn supports_absolute(&self) -> bool {
            false
        }
    }

    #[test]
    fn every_way_a_run_ends_lets_go_of_what_it_holds() {
        let w = |down| InputEvent::Key {
            key: k("KeyW"),
            down,
        };
        type Exit = fn(&mut Rig);
        let exits: [(&str, Exit); 3] = [
            ("the panic key", |r| r.tap("F12")),
            ("shutting down", |r| r.c.shutdown()),
            ("losing capture", |r| {
                let (tx, _) = std::sync::mpsc::channel();
                drop(std::mem::replace(&mut r.tx, tx));
                r.c.poll(Duration::from_millis(1));
            }),
        ];
        for (how, exit) in exits {
            let mut r = rig();
            r.c.make_injector = || Ok(Box::new(Logging));
            r.c.store()
                .save(
                    "hold",
                    &Preset {
                        start_delay_secs: 0,
                        steps: vec![follow_core::math::Step::Hold {
                            keys: vec![k("KeyW")],
                            buttons: Vec::new(),
                            duration: "600s".into(),
                        }],
                        ..Preset::default()
                    },
                )
                .unwrap();
            SENT.lock().unwrap().clear();
            assert!(r.c.start_run("hold", false), "{how}");
            let begin = Instant::now();
            while !SENT.lock().unwrap().contains(&w(true)) {
                assert!(
                    begin.elapsed() < Duration::from_secs(5),
                    "{how}: never pressed"
                );
                r.c.poll(Duration::from_millis(2));
            }
            exit(&mut r);
            r.wait_idle();
            assert_eq!(SENT.lock().unwrap().last(), Some(&w(false)), "{how}");
        }
    }

    /// Presets that wait, with a 30 s countdown the hub skips, and a hub.
    fn hub_rig(names: [&str; 2], extra: &str) -> Rig {
        let r = rig();
        for name in names {
            r.c.store()
                .save(
                    name,
                    &Preset {
                        start_delay_secs: 30,
                        steps: vec![follow_core::math::Step::Wait {
                            duration: "3s".into(),
                        }],
                        ..Preset::default()
                    },
                )
                .unwrap();
        }
        let text = format!(
            "on = true\n[[mapping]]\ncombo = \"Ctrl+Alt+Digit1\"\npreset = \"{}\"\n[[mapping]]\ncombo = \"F13\"\npreset = \"{}\"\n{extra}",
            names[0], names[1]
        );
        fs::write(r.c.store().hub_path(), text).unwrap();
        let mut r = r;
        r.c.enable_hub();
        r
    }

    impl Rig {
        fn hub(&mut self, key: &str, down: bool, id: u16) {
            let mut e = CapturedEvent::new(mono_us(), InputEvent::Key { key: k(key), down });
            e.hub = Some(id);
            self.tx.send(e).unwrap();
            self.c.poll(Duration::from_millis(1));
        }
        fn running(&self) -> Option<(String, RunStatus)> {
            match self.c.activity() {
                Activity::Running { name, status } => Some((name, status)),
                _ => None,
            }
        }
        fn settle(&mut self) {
            for _ in 0..20 {
                self.c.poll(Duration::from_millis(5));
            }
        }
    }

    fn logged(text: &str) -> bool {
        crate::recent_log().iter().any(|l| l.contains(text))
    }

    #[test]
    fn hub_waits_for_the_combination_to_be_let_go_and_skips_the_countdown() {
        let mut r = hub_rig(["hubwait-a", "hubwait-b"], "");
        r.press("ControlLeft", true);
        r.press("AltLeft", true);
        r.hub("Digit1", true, 0);
        r.hub("Digit1", false, 0);
        r.settle();
        assert!(r.running().is_none(), "started with Ctrl and Alt held");
        assert!(r.c.is_busy());
        r.press("ControlLeft", false);
        r.settle();
        assert!(r.running().is_none());
        r.press("AltLeft", false);
        r.settle();
        let (name, status) = r.running().expect("started once let go");
        assert_eq!(name, "hubwait-a");
        assert_eq!(status.countdown, 0);
        // The same combination again stops it.
        r.hub("Digit1", true, 0);
        r.hub("Digit1", false, 0);
        r.wait_idle();
        assert!(logged("hub: hubwait-a stopped"));
    }

    #[test]
    fn hub_ignores_or_replaces_another_run_and_never_counts_as_input() {
        let mut r = hub_rig(["hubrep-a", "hubrep-b"], "");
        r.hub("F13", true, 1);
        r.hub("F13", false, 1);
        r.settle();
        assert_eq!(r.running().unwrap().0, "hubrep-b");
        r.hub("Digit1", true, 0);
        r.hub("Digit1", false, 0);
        r.settle();
        let (name, status) = r.running().unwrap();
        assert_eq!(name, "hubrep-b");
        assert!(!status.paused, "a hub press counted as the user's input");
        assert!(logged("hub: hubrep-a not started, hubrep-b is running"));

        let mut hub = r.c.store().hub().unwrap().0;
        hub.mappings[0].during_run = DuringRun::Replace;
        r.c.store().save_hub(&hub).unwrap();
        r.c.reload_hub();
        r.hub("Digit1", true, 0);
        r.hub("Digit1", false, 0);
        let begin = Instant::now();
        while r.running().is_none_or(|(n, _)| n != "hubrep-a") {
            assert!(begin.elapsed() < Duration::from_secs(5), "never replaced");
            r.c.poll(Duration::from_millis(5));
        }
        r.c.shutdown();
    }

    #[test]
    fn hub_does_nothing_while_locked_and_panic_cancels_a_wait() {
        let mut r = hub_rig(["hublock-a", "hublock-b"], "");
        r.c.lock_state = || LockState::Locked;
        r.hub("F13", true, 1);
        r.hub("F13", false, 1);
        r.settle();
        assert!(!r.c.is_busy());
        assert!(logged("hub: hublock-b not started, screen locked"));

        r.c.lock_state = unlocked;
        r.hub("F13", true, 1);
        r.tap("F12");
        r.hub("F13", false, 1);
        r.settle();
        assert!(!r.c.is_busy());
        assert!(logged("hub: hublock-b cancelled"));
    }

    #[test]
    fn hub_presses_arent_recorded() {
        let mut r = hub_rig(["hubrec-a", "hubrec-b"], "");
        r.c.active_preset = Some("hubrec-a".into());
        r.tap("F9");
        r.tap("KeyA");
        r.hub("F13", true, 1);
        r.hub("F13", false, 1);
        assert_eq!(
            r.c.activity(),
            Activity::Recording {
                name: "hubrec-a".into(),
                events: 2
            }
        );
        assert!(logged("hub: hubrec-b not started, recording"));
        r.c.cancel_recording();
    }

    #[test]
    fn listening_takes_a_combination_and_fires_nothing() {
        let mut r = hub_rig(["hublisten-a", "hublisten-b"], "");
        r.c.listen_for_combo();
        r.press("ControlLeft", true);
        // A click on Cancel isn't a combination.
        r.tx.send(CapturedEvent::new(
            mono_us(),
            InputEvent::Button {
                button: MouseButton::Left,
                down: true,
            },
        ))
        .unwrap();
        r.press("KeyK", true);
        assert!(!r.c.is_listening_for_combo());
        assert_eq!(r.c.take_heard_combo(), Some("Ctrl+K".parse().unwrap()));
        assert!(!r.c.is_busy());
        assert_eq!(r.c.hub_skipped(), &[] as &[String]);
    }
}
