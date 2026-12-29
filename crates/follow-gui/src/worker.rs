//! Owns the controller on its own thread, so the panic key and input pauses
//! don't wait for the window to be redrawn.

use eframe::egui;
use follow_app::controller::{Activity, Controller, HubState};
use follow_core::event::CapturedEvent;
use follow_core::hotkey::Hotkeys;
use follow_core::hub::Combo;
use follow_core::keys::Key;
use follow_core::player::StopSignal;
use follow_core::preset::PresetStore;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub enum Command {
    SetActive(Option<String>),
    Play(String),
    Record(String),
    SetPaused(bool),
    Stop,
    CancelRecording,
    SetSchedules(bool),
    SetHotkeys(Hotkeys),
    SetRecordCountdown(Duration),
    ListenForKey,
    StopListening,
    ListenForCombo,
    StopListeningForCombo,
    ReloadHub,
    /// Asks a background hub to stop, so this window takes it over.
    StopBackground,
    RetryCapture,
    Quit,
}

#[derive(Clone)]
pub struct Shared {
    pub activity: Activity,
    pub capture_error: Option<String>,
    pub capture_waiting: bool,
    pub schedule_summary: Vec<String>,
    pub overlay_presses: u64,
    /// The key chosen after `ListenForKey`, until it's taken.
    pub heard_key: Option<Key>,
    /// The combination chosen after `ListenForCombo`, until it's taken.
    pub heard_combo: Option<Combo>,
    pub hub_state: HubState,
    /// Mappings left out, and why.
    pub hub_skipped: Vec<String>,
}

impl Shared {
    fn new(capture_waiting: bool) -> Self {
        Shared {
            activity: Activity::Idle,
            capture_error: None,
            capture_waiting,
            schedule_summary: Vec::new(),
            overlay_presses: 0,
            heard_key: None,
            heard_combo: None,
            hub_state: HubState::Off,
            hub_skipped: Vec::new(),
        }
    }
}

pub struct Worker {
    tx: Sender<Command>,
    pub shared: Arc<Mutex<Shared>>,
    join: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        root: PathBuf,
        hotkeys: Hotkeys,
        record_countdown: Duration,
        ctx: egui::Context,
    ) -> Worker {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::new(true)));
        // Off the window's thread, as on Linux capture can wait for a password.
        let join = {
            let shared = shared.clone();
            Some(std::thread::spawn(move || {
                let mut hotkeys = hotkeys;
                let capture_rx = loop {
                    let (capture_tx, capture_rx) = mpsc::channel::<CapturedEvent>();
                    let started = follow_backend::start_capture(capture_tx);
                    {
                        let mut s = shared.lock().unwrap();
                        s.capture_waiting = false;
                        s.capture_error = started.as_ref().err().map(|e| format!("{e:#}"));
                    }
                    ctx.request_repaint();
                    if started.is_ok() {
                        break capture_rx;
                    }
                    loop {
                        match rx.recv() {
                            Ok(Command::RetryCapture) => break,
                            Ok(Command::SetHotkeys(h)) => hotkeys = h,
                            Ok(Command::Quit) | Err(_) => return,
                            Ok(_) => {}
                        }
                    }
                    shared.lock().unwrap().capture_waiting = true;
                    ctx.request_repaint();
                };
                run(
                    PresetStore::new(root),
                    hotkeys,
                    record_countdown,
                    capture_rx,
                    rx,
                    shared,
                    ctx,
                )
            }))
        };
        Worker { tx, shared, join }
    }

    #[cfg(test)]
    pub fn idle() -> Worker {
        let shared = Shared::new(false);
        Worker {
            tx: mpsc::channel().0,
            shared: Arc::new(Mutex::new(shared)),
            join: None,
        }
    }

    pub fn take_heard_combo(&self) -> Option<Combo> {
        self.shared.lock().unwrap().heard_combo.take()
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }

    pub fn shutdown(&mut self) {
        self.send(Command::Quit);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn run(
    store: PresetStore,
    hotkeys: Hotkeys,
    record_countdown: Duration,
    capture: Receiver<CapturedEvent>,
    commands: Receiver<Command>,
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
) {
    let mut controller = Controller::new(store, hotkeys, capture);
    controller.set_record_countdown(record_countdown);
    controller.enable_hub();
    loop {
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::SetActive(name) => controller.active_preset = name,
                Command::Play(name) => {
                    controller.start_run(&name, false);
                }
                Command::Record(name) => {
                    controller.record_after(&name, record_delay(controller.record_countdown()))
                }
                Command::SetHotkeys(hotkeys) => controller.set_hotkeys(hotkeys),
                Command::SetRecordCountdown(delay) => controller.set_record_countdown(delay),
                Command::ListenForKey => controller.listen_for_key(),
                Command::StopListening => controller.stop_listening(),
                Command::ListenForCombo => controller.listen_for_combo(),
                Command::StopListeningForCombo => controller.stop_listening_for_combo(),
                Command::ReloadHub => controller.reload_hub(),
                Command::StopBackground => follow_backend::request_background_quit(),
                Command::RetryCapture => {}
                Command::SetPaused(paused) => controller.set_paused(paused),
                Command::Stop => controller.stop(StopSignal::Interrupted),
                Command::CancelRecording => controller.cancel_recording(),
                Command::SetSchedules(on) => {
                    let summary = if on {
                        controller
                            .enable_schedules()
                            .unwrap_or_else(|e| vec![format!("{e:#}")])
                    } else {
                        controller.disable_schedules();
                        Vec::new()
                    };
                    shared.lock().unwrap().schedule_summary = summary;
                    ctx.request_repaint();
                }
                Command::Quit => {
                    controller.shutdown();
                    return;
                }
            }
        }
        controller.poll(Duration::from_millis(20));

        let activity = controller.activity();
        let mut state = shared.lock().unwrap();
        if state.activity != activity {
            if needs_repaint(&state.activity, &activity) {
                ctx.request_repaint();
            }
            state.activity = activity;
        }
        if let Some(key) = controller.take_heard_key() {
            state.heard_key = Some(key);
            ctx.request_repaint();
        }
        if let Some(combo) = controller.take_heard_combo() {
            state.heard_combo = Some(combo);
            ctx.request_repaint();
        }
        let hub_state = controller.hub_state();
        if state.hub_state != hub_state || state.hub_skipped != controller.hub_skipped() {
            state.hub_state = hub_state;
            state.hub_skipped = controller.hub_skipped().to_vec();
            ctx.request_repaint();
        }
        if state.overlay_presses != controller.overlay_presses() {
            state.overlay_presses = controller.overlay_presses();
            ctx.request_repaint();
        }
        if controller.capture_lost() && state.capture_error.is_none() {
            state.capture_error = Some("input capture stopped; restart follow-me".into());
            ctx.request_repaint();
        }
    }
}

fn record_delay(countdown: Duration) -> Duration {
    countdown.max(Duration::from_secs(1))
}

/// A new event count alone waits for the window's repaint every 200 ms while
/// busy, rather than a frame for every few events recorded.
fn needs_repaint(before: &Activity, now: &Activity) -> bool {
    !matches!(
        (before, now),
        (Activity::Recording { name: a, .. }, Activity::Recording { name: b, .. }) if a == b
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_never_starts_on_the_click_that_asked_for_it() {
        assert_eq!(record_delay(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(record_delay(Duration::from_secs(3)), Duration::from_secs(3));
    }

    #[test]
    fn a_new_event_count_alone_doesnt_repaint() {
        let recording = |name: &str, events| Activity::Recording {
            name: name.into(),
            events,
        };
        assert!(!needs_repaint(&recording("a", 1), &recording("a", 2)));
        assert!(needs_repaint(&recording("a", 1), &recording("b", 1)));
        assert!(needs_repaint(&Activity::Idle, &recording("a", 0)));
        assert!(needs_repaint(&recording("a", 9), &Activity::Idle));
    }
}
