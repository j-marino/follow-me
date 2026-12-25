//! Owns the controller on its own thread. The panic stop and input-pause logic
//! must keep working while the window is minimised, busy or not being redrawn.

use eframe::egui;
use follow_app::controller::{Activity, Controller};
use follow_core::event::CapturedEvent;
use follow_core::hotkey::Hotkeys;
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
    /// The next key pressed is wanted as a new hotkey.
    ListenForKey,
    StopListening,
    Quit,
}

#[derive(Clone)]
pub struct Shared {
    pub activity: Activity,
    /// Why nothing can run, if so.
    pub capture_error: Option<String>,
    pub schedule_summary: Vec<String>,
    pub overlay_presses: u64,
    /// The key chosen after `ListenForKey`, until it's taken.
    pub heard_key: Option<Key>,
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
        let (capture_tx, capture_rx) = mpsc::channel::<CapturedEvent>();
        let capture_error = follow_backend::start_capture(capture_tx)
            .err()
            .map(|e| format!("{e:#}"));
        let shared = Arc::new(Mutex::new(Shared {
            activity: Activity::Idle,
            capture_error: capture_error.clone(),
            schedule_summary: Vec::new(),
            overlay_presses: 0,
            heard_key: None,
        }));
        let join = capture_error.is_none().then(|| {
            let shared = shared.clone();
            std::thread::spawn(move || {
                run(
                    PresetStore::new(root),
                    hotkeys,
                    record_countdown,
                    capture_rx,
                    rx,
                    shared,
                    ctx,
                )
            })
        });
        Worker { tx, shared, join }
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
    loop {
        while let Ok(command) = commands.try_recv() {
            match command {
                Command::SetActive(name) => controller.active_preset = name,
                Command::Play(name) => {
                    controller.start_run(&name, false);
                }
                Command::Record(name) => {
                    // Never straight away from the button, or the click would be
                    // part of what's recorded.
                    let delay = controller.record_countdown().max(Duration::from_secs(1));
                    controller.record_after(&name, delay);
                }
                Command::SetHotkeys(hotkeys) => controller.set_hotkeys(hotkeys),
                Command::SetRecordCountdown(delay) => controller.set_record_countdown(delay),
                Command::ListenForKey => controller.listen_for_key(),
                Command::StopListening => controller.stop_listening(),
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
            state.activity = activity;
            ctx.request_repaint();
        }
        if let Some(key) = controller.take_heard_key() {
            state.heard_key = Some(key);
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
