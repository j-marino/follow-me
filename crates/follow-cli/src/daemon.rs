//! `follow-me daemon`: global hotkeys and schedules in one long-running process.

use crate::runner::{RunHandle, RunRequest};
use crate::session::RecordSession;
use crate::{interrupted, log_line, log_report, request_for, start_capture_channel};
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Local};
use follow_backend::LockState;
use follow_core::event::CapturedEvent;
use follow_core::hotkey::{HotkeyAction, Hotkeys};
use follow_core::player::StopSignal;
use follow_core::preset::PresetStore;
use follow_core::scheduler::{Decision, Scheduler};
use std::fs;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

const STATE_FILE: &str = "scheduler-last-check";
const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(30);

struct ActiveRun {
    name: String,
    handle: RunHandle,
}

struct Daemon<'a> {
    store: &'a PresetStore,
    hotkeys: Hotkeys,
    active_preset: Option<String>,
    run: Option<ActiveRun>,
    recording: Option<RecordSession>,
}

impl Daemon<'_> {
    fn start_run(&mut self, name: &str, scheduled: bool) {
        let result = request_for(self.store, name, scheduled);
        match result {
            Ok(request) => {
                log_line(
                    self.store,
                    &format!(
                        "{name}: started{}",
                        if scheduled { " (schedule)" } else { "" }
                    ),
                );
                self.run = Some(spawn(request, name));
            }
            Err(e) => log_line(self.store, &format!("{name}: could not start: {e:#}")),
        }
    }

    fn on_record_hotkey(&mut self) {
        if self.run.is_some() {
            return;
        }
        if let Some(session) = self.recording.take() {
            match session.finish() {
                Ok(count) => log_line(self.store, &format!("recording saved ({count} events)")),
                Err(e) => log_line(self.store, &format!("recording: {e:#}")),
            }
            return;
        }
        let Some(name) = self.active_preset.clone() else {
            println!("no active preset: start the daemon with --preset <name> to use this hotkey");
            return;
        };
        let started = (|| {
            let preset = if self.store.exists(&name)? {
                self.store.load(&name)?
            } else {
                let preset = Default::default();
                self.store.save(&name, &preset)?;
                preset
            };
            RecordSession::start(self.store, &name, &preset, self.hotkeys)
        })();
        match started {
            Ok(session) => {
                println!("● REC {name}: press the record hotkey to stop");
                self.recording = Some(session);
            }
            Err(e) => log_line(self.store, &format!("recording: {e:#}")),
        }
    }

    fn on_event(&mut self, captured: &CapturedEvent) {
        let action = self.hotkeys.action(&captured.event);
        if let Some(session) = &mut self.recording {
            if action == Some(HotkeyAction::Panic) {
                if let Some(session) = self.recording.take() {
                    session.cancel();
                }
                println!("recording cancelled");
                return;
            }
            if let Err(e) = session.feed(captured) {
                log_line(self.store, &format!("recording failed: {e:#}"));
                if let Some(session) = self.recording.take() {
                    session.cancel();
                }
                return;
            }
        }
        if let Some(run) = &mut self.run {
            if let Some(paused) = run.handle.on_event(&captured.event, &self.hotkeys) {
                println!("{}", if paused { "paused" } else { "resumed" });
            }
            return;
        }
        match action {
            Some(HotkeyAction::Record) => self.on_record_hotkey(),
            Some(HotkeyAction::PlayPause) if self.recording.is_none() => {
                match self.active_preset.clone() {
                    Some(name) => self.start_run(&name, false),
                    None => println!(
                    "no active preset: start the daemon with --preset <name> to use this hotkey"
                ),
                }
            }
            _ => {}
        }
    }

    fn reap_run(&mut self) {
        if self.run.as_ref().is_some_and(|r| r.handle.is_finished()) {
            if let Some(run) = self.run.take() {
                log_report(self.store, &run.name, run.handle.finish());
            }
        }
    }
}

fn spawn(request: RunRequest, name: &str) -> ActiveRun {
    ActiveRun {
        name: name.to_string(),
        handle: RunHandle::spawn(
            request,
            follow_backend::new_injector,
            follow_backend::lock_state,
        ),
    }
}

fn load_last_check(store: &PresetStore) -> DateTime<Local> {
    fs::read_to_string(store.root().join(STATE_FILE))
        .ok()
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map_or_else(Local::now, |d| d.with_timezone(&Local))
}

pub fn run(store: &PresetStore, active_preset: Option<String>) -> Result<()> {
    if let Some(name) = &active_preset {
        store.dir(name)?;
    }
    let hotkeys = store.hotkeys()?;
    let rx = start_capture_channel()?;

    let mut items = Vec::new();
    for name in store.list()? {
        match store.load(&name) {
            Ok(preset) => {
                if let Some(schedule) = preset.schedule {
                    items.push((name, schedule));
                }
            }
            // One bad preset must not stop every other schedule.
            Err(e) => log_line(store, &format!("{name}: ignored: {e:#}")),
        }
    }
    let mut scheduler =
        Scheduler::new(items, load_last_check(store)).context("loading schedules")?;
    for (name, next) in scheduler.upcoming() {
        match next {
            Some(t) => println!(
                "scheduled: {name}, next at {}",
                t.format("%Y-%m-%d %H:%M:%S")
            ),
            None => println!("scheduled: {name}, never matches again"),
        }
    }
    if scheduler.is_empty() && active_preset.is_none() {
        bail!("nothing to do: no preset has a [schedule] and no --preset was given");
    }
    println!(
        "daemon running. Panic stop: {}. Restart the daemon to pick up changed schedules.",
        hotkeys.panic
    );

    let mut daemon = Daemon {
        store,
        hotkeys,
        active_preset,
        run: None,
        recording: None,
    };
    let mut last_tick = Instant::now();
    let mut last_save = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => daemon.on_event(&event),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // Without capture there is no panic stop, so nothing may run.
                if let Some(run) = &daemon.run {
                    run.handle.stop(StopSignal::Panic);
                }
                daemon.reap_run();
                bail!("input capture stopped");
            }
        }
        daemon.reap_run();

        if interrupted() {
            if let Some(session) = daemon.recording.take() {
                session.cancel();
            }
            if let Some(run) = daemon.run.take() {
                run.handle.stop(StopSignal::Interrupted);
                log_report(store, &run.name, run.handle.finish());
            }
            return Ok(());
        }

        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = Instant::now();
            let busy = daemon.run.is_some() || daemon.recording.is_some();
            let now = Local::now();
            let locked = || follow_backend::lock_state() != LockState::Unlocked;
            let decisions = scheduler.tick(&now, busy, locked);
            // Saved right away after a decision, or restarting the daemon could
            // run the same occurrence twice.
            let save_now = !decisions.is_empty();
            for (name, decision) in decisions {
                match decision {
                    Decision::Run => daemon.start_run(&name, true),
                    Decision::SkippedLocked => log_line(
                        store,
                        &format!("{name}: skipped, screen locked or lock state unknown"),
                    ),
                    Decision::SkippedBusy => log_line(
                        store,
                        &format!("{name}: skipped, another run or recording is active"),
                    ),
                    Decision::SkippedMissed => log_line(
                        store,
                        &format!("{name}: skipped a missed run (on_missed = \"skip\")"),
                    ),
                    Decision::Waiting => {
                        log_line(store, &format!("{name}: waiting for the screen to unlock"))
                    }
                }
            }
            if save_now || last_save.elapsed() >= STATE_SAVE_INTERVAL {
                last_save = Instant::now();
                let _ = fs::write(store.root().join(STATE_FILE), now.to_rfc3339());
            }
        }
    }
}
