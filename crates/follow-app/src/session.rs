//! A recording in progress. Writes to a temporary file, so cancelling or
//! crashing never damages the existing recording.

use anyhow::{bail, Result};
use follow_core::event::{mono_us, CapturedEvent};
use follow_core::hotkey::Hotkeys;
use follow_core::preset::{create_private, MouseMode, Preset, PresetStore};
use follow_core::recorder::Recorder;
use follow_core::recording::{Header, RecordingWriter};
use std::fs::{self, File};
use std::path::PathBuf;

pub struct RecordSession {
    recorder: Recorder<File>,
    tmp: PathBuf,
    target: PathBuf,
}

impl RecordSession {
    pub fn start(
        store: &PresetStore,
        name: &str,
        preset: &Preset,
        hotkeys: Hotkeys,
    ) -> Result<RecordSession> {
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
        Ok(RecordSession {
            recorder: Recorder::new(writer, mono_us(), hotkeys),
            tmp,
            target,
        })
    }

    pub fn feed(&mut self, event: &CapturedEvent) -> Result<()> {
        self.recorder.feed(event)
    }

    pub fn count(&self) -> u64 {
        self.recorder.count
    }

    /// Saves the recording, keeping any previous one as `.bak`.
    pub fn finish(self) -> Result<u64> {
        let count = self.recorder.count;
        if count == 0 {
            let _ = fs::remove_file(&self.tmp);
            bail!("nothing was recorded, so the existing recording was kept");
        }
        if self.target.exists() {
            fs::rename(&self.target, self.target.with_extension("jsonl.bak"))?;
        }
        fs::rename(&self.tmp, &self.target)?;
        Ok(count)
    }

    pub fn cancel(self) {
        let _ = fs::remove_file(&self.tmp);
    }
}
