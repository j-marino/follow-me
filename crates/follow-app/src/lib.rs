//! What the command line and the GUI share: running presets, recording, hotkeys
//! and schedules.

pub mod controller;
pub mod runner;
pub mod session;

use anyhow::{Context, Result};
use follow_core::player::{RunReport, StopReason};
use follow_core::preset::{parse_resume_after, PresetStore};
use runner::RunRequest;
use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

/// The config folder: `~/.config/follow-me` on Linux, `%APPDATA%\\follow-me` on
/// Windows, or wherever `FOLLOW_ME_HOME` points.
pub fn default_store() -> Result<PresetStore> {
    if let Some(dir) = std::env::var_os("FOLLOW_ME_HOME") {
        return Ok(PresetStore::new(std::path::PathBuf::from(dir)));
    }
    let base = directories::BaseDirs::new().context("cannot find your home directory")?;
    Ok(PresetStore::new(base.config_dir().join("follow-me")))
}

const LOG_TAIL_LINES: usize = 500;
static LOG_TAIL: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Prints a message and adds it to `runs.log`, so unattended runs can be
/// checked afterwards.
pub fn log_line(store: &PresetStore, message: &str) {
    println!("{message}");
    let line = format!(
        "{} {message}",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    let result = std::fs::create_dir_all(store.root()).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(store.root().join("runs.log"))?
            .write_all(format!("{line}\n").as_bytes())
    });
    if let Err(e) = result {
        eprintln!("warning: could not write runs.log: {e}");
    }
    let mut tail = LOG_TAIL.lock().unwrap();
    tail.push_back(line);
    if tail.len() > LOG_TAIL_LINES {
        tail.pop_front();
    }
}

/// The most recent log lines from this session.
pub fn recent_log() -> Vec<String> {
    LOG_TAIL.lock().unwrap().iter().cloned().collect()
}

/// Logs how a run ended. Returns false if it failed.
pub fn log_report(store: &PresetStore, name: &str, report: Result<RunReport>) -> bool {
    match report {
        Ok(r) => {
            log_line(
                store,
                &format!(
                    "{name}: {}; {} loops, {} events, {:.3}s active, last event {:.1}ms behind schedule (worst {:.1}ms)",
                    r.reason,
                    r.loops_completed,
                    r.events_sent,
                    r.elapsed_us as f64 / 1e6,
                    r.final_lag_us as f64 / 1e3,
                    r.max_lag_us as f64 / 1e3,
                ),
            );
            !matches!(r.reason, StopReason::Failed(_))
        }
        Err(e) => {
            log_line(store, &format!("{name}: failed: {e:#}"));
            false
        }
    }
}

/// Loads everything needed to play a preset.
pub fn request_for(store: &PresetStore, name: &str, scheduled: bool) -> Result<RunRequest> {
    let preset = store.load(name)?;
    Ok(RunRequest {
        recording: store.load_playable(name, &preset)?,
        plan: preset.plan()?,
        start_delay_secs: preset.start_delay_secs,
        on_user_input: preset.safety.on_user_input,
        resume: preset.safety.resume,
        resume_after_us: parse_resume_after(&preset)?,
        reverse_input: preset.safety.reverse_input,
        strict_lock: scheduled,
    })
}
