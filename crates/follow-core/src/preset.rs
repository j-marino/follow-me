//! Preset files, the on-disk store, and the hotkey config.

use crate::duration::parse_us;
use crate::event::{InputEvent, TimedEvent};
use crate::hotkey::Hotkeys;
use crate::math::{self, MouseCorrection, Step};
use crate::mathify;
use crate::player::{PlayPlan, Repeat};
use crate::recording::{released, track, Header, Recording};
use crate::screens::ViewSettings;
use crate::trace::{self, Placement, TraceOptions};
use crate::vary::VaryConfig;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseMode {
    #[default]
    Relative,
    Absolute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Count,
    Duration,
    /// Loops until `max_runtime`.
    Forever,
    /// Loops until you stop it, ignoring `max_runtime`.
    Endless,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RepeatConfig {
    pub mode: RepeatMode,
    pub count: u64,
    /// Used when `mode = "duration"`, e.g. "30m".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<String>,
    pub gap_ms: u64,
}

impl Default for RepeatConfig {
    fn default() -> Self {
        RepeatConfig {
            mode: RepeatMode::Count,
            count: 1,
            duration: None,
            gap_ms: 0,
        }
    }
}

/// What happens when you touch your own keyboard or mouse during a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnUserInput {
    #[default]
    Abort,
    /// Let go of everything and stay at the current position.
    Pause,
    Ignore,
}

/// How a run paused by your input gets going again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resume {
    /// Stay paused until the pause hotkey is pressed.
    #[default]
    Rest,
    /// Carry on from the same position once you've been idle for `resume_after`.
    Continue,
}

/// One part of a chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainItem {
    pub preset: String,
    #[serde(default = "default_count")]
    pub count: u64,
    #[serde(default)]
    pub gap_ms: u64,
}

fn default_count() -> u64 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SafetyConfig {
    pub on_user_input: OnUserInput,
    pub resume: Resume,
    pub resume_after: String,
    /// When a run resumes, undo any mouse movement made while it was paused.
    pub reverse_input: bool,
    /// A duration, or "off" for no limit.
    pub max_runtime: String,
    /// The older spelling of `on_user_input`, still read from existing presets.
    #[serde(skip_serializing)]
    pub abort_on_user_input: Option<bool>,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        SafetyConfig {
            on_user_input: OnUserInput::Abort,
            resume: Resume::Rest,
            resume_after: "3s".into(),
            reverse_input: false,
            max_runtime: "2h".into(),
            abort_on_user_input: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnMissed {
    #[default]
    Skip,
    RunOnce,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnLocked {
    #[default]
    Skip,
    /// Run as soon as the screen is unlocked.
    Wait,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleConfig {
    pub cron: String,
    #[serde(default)]
    pub on_missed: OnMissed,
    #[serde(default)]
    pub on_locked: OnLocked,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Preset {
    pub recording: String,
    pub mouse_mode: MouseMode,
    pub speed: f64,
    pub start_delay_secs: u64,
    /// Mouse fix applied to a recording as it plays.
    pub mouse_correction: MouseCorrection,
    /// Mouse counts per degree, for `turn` steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units_per_degree: Option<f64>,
    pub repeat: RepeatConfig,
    pub safety: SafetyConfig,
    pub vary: VaryConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule: Option<ScheduleConfig>,
    /// Math mode: when present, these play instead of the recording.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// When present, these presets play in order, instead of steps or a recording.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub chain: Vec<ChainItem>,
}

impl Default for Preset {
    fn default() -> Self {
        Preset {
            recording: "recording.jsonl".into(),
            mouse_mode: MouseMode::Relative,
            speed: 1.0,
            start_delay_secs: 5,
            mouse_correction: MouseCorrection::None,
            units_per_degree: None,
            repeat: RepeatConfig::default(),
            safety: SafetyConfig::default(),
            vary: VaryConfig::default(),
            schedule: None,
            steps: Vec::new(),
            chain: Vec::new(),
        }
    }
}

impl Preset {
    pub fn parse(text: &str) -> Result<Preset> {
        crate::toml_guard::check(text)?;
        let mut preset: Preset = toml::from_str(text)?;
        if preset.safety.abort_on_user_input == Some(false) {
            preset.safety.on_user_input = OnUserInput::Ignore;
        }
        preset.safety.abort_on_user_input = None;
        preset.validate()?;
        Ok(preset)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn validate(&self) -> Result<()> {
        validate_file_name(&self.recording).context("`recording`")?;
        if ["preset.toml", "preset.toml.bak"]
            .iter()
            .any(|own| self.recording.eq_ignore_ascii_case(own))
        {
            bail!("`recording` can't be the file that holds the preset's settings");
        }
        if !(self.speed.is_finite() && self.speed > 0.0) {
            bail!("`speed` must be greater than 0");
        }
        self.plan()?;
        parse_resume_after(self)?;
        for item in &self.chain {
            validate_file_name(&item.preset).context("chain")?;
            if item.count == 0 {
                bail!("chain: {:?} must play at least once", item.preset);
            }
        }
        if self.uses_script() {
            self.compile_steps()?;
        }
        if let Some(s) = &self.schedule {
            crate::scheduler::parse_cron(&s.cron)?;
        }
        Ok(())
    }

    pub fn compile_steps(&self) -> Result<Recording> {
        math::compile_with(
            &self.steps,
            self.units_per_degree,
            self.mouse_mode == MouseMode::Absolute,
        )
    }

    pub fn uses_script(&self) -> bool {
        !self.steps.is_empty()
    }

    pub fn uses_chain(&self) -> bool {
        !self.chain.is_empty()
    }

    pub fn plan(&self) -> Result<PlayPlan> {
        let repeat = match self.repeat.mode {
            RepeatMode::Count if self.repeat.count == 0 => {
                bail!("`repeat.count` must be at least 1")
            }
            RepeatMode::Count => Repeat::Count(self.repeat.count),
            RepeatMode::Forever | RepeatMode::Endless => Repeat::Forever,
            RepeatMode::Duration => {
                let d = self
                    .repeat
                    .duration
                    .as_deref()
                    .context("`repeat.duration` is required when mode = \"duration\"")?;
                Repeat::Duration(parse_us(d).context("`repeat.duration`")?)
            }
        };
        let max_runtime_us = match self.safety.max_runtime.as_str() {
            _ if self.repeat.mode == RepeatMode::Endless => None,
            "off" => None,
            s => Some(parse_us(s).context("`safety.max_runtime`")?),
        };
        Ok(PlayPlan {
            speed: self.speed,
            repeat,
            gap_us: self.repeat.gap_ms.saturating_mul(1000),
            max_runtime_us,
            mouse: self.mouse_mode,
            vary: self.vary.clone(),
            mouse_resolved: self.uses_chain(),
        })
    }
}

/// Countdowns before things start, to get to the right window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Timers {
    /// Before recording starts, from the button or the hotkey.
    pub record_countdown_secs: u64,
    /// Given to new presets. Each preset can then have its own.
    pub play_countdown_secs: u64,
}

impl Default for Timers {
    fn default() -> Self {
        Timers {
            record_countdown_secs: 3,
            play_countdown_secs: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follows the system's light or dark setting.
    #[default]
    System,
    Light,
    Dark,
}

fn is_true(value: &bool) -> bool {
    *value
}

/// Program-wide settings, from `config.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    hotkeys: Hotkeys,
    pub timers: Timers,
    pub theme: Theme,
    pub overlay_opacity: f32,
    /// Only written when off: `arrows_are_on_and_only_written_when_off`.
    #[serde(skip_serializing_if = "is_true")]
    pub show_arrows: bool,
    /// Speed of lines drawn with the pen, in counts per second.
    pub pen_speed: f64,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hotkeys: Hotkeys::default(),
            timers: Timers::default(),
            theme: Theme::System,
            overlay_opacity: 0.6,
            show_arrows: true,
            pen_speed: 500.0,
        }
    }
}

impl Config {
    pub fn hotkeys(&self) -> Hotkeys {
        self.hotkeys
    }

    pub fn set_hotkeys(&mut self, h: Hotkeys) -> Result<()> {
        check_distinct(&h)?;
        self.hotkeys = h;
        Ok(())
    }
}

fn check_distinct(h: &Hotkeys) -> Result<()> {
    let keys = [h.record, h.play_pause, h.panic, h.overlay];
    if (1..keys.len()).any(|i| keys[..i].contains(&keys[i])) {
        bail!("each hotkey must be a different key");
    }
    Ok(())
}

/// For a name being given to a preset or template.
pub fn validate_new_name(name: &str) -> Result<()> {
    validate_file_name(name)?;
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            n.chars().count() == 1 && n.chars().all(|c| "0123456789¹²³".contains(c))
        })
    };
    if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        bail!("{name:?} can't be used as a name, as Windows reserves it");
    }
    Ok(())
}

/// The longest name, in bytes, so paths stay short enough on Windows.
pub const MAX_NAME: usize = 100;

fn validate_file_name(name: &str) -> Result<()> {
    if name.len() > MAX_NAME {
        bail!("that name is too long: at most {MAX_NAME} letters");
    }
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name.trim() == name
        && !name.ends_with('.')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '));
    if !ok {
        bail!("{name:?} can't be used as a name: use letters, digits, spaces, '.', '-' and '_'");
    }
    Ok(())
}

const MAX_CHAIN_EVENTS: usize = 2_000_000;

fn chain_part(part: &Recording, preset: &Preset) -> Result<Vec<TimedEvent>> {
    let has_abs = part
        .events
        .iter()
        .any(|e| matches!(e.event, InputEvent::MoveAbs { .. }));
    let has_rel = part
        .events
        .iter()
        .any(|e| matches!(e.event, InputEvent::MoveRel { .. }));
    let nested = preset.uses_chain();
    let absolute = preset.mouse_mode == MouseMode::Absolute && !nested;
    if absolute && !has_abs && has_rel {
        bail!("absolute mode needs screen positions, which this recording doesn't have, so it can't be chained");
    }
    let mut out = Vec::with_capacity(part.events.len());
    let mut held = Vec::new();
    for e in &part.events {
        match e.event {
            InputEvent::MoveAbs { .. } if !absolute && !nested => continue,
            InputEvent::MoveRel { .. } if absolute => continue,
            event => track(&mut held, event),
        }
        out.push(TimedEvent {
            t: (e.t as f64 / preset.speed) as u64,
            event: e.event,
        });
    }
    let end = out.last().map_or(0, |e| e.t);
    out.extend(held.into_iter().rev().map(|down| TimedEvent {
        t: end,
        event: released(down),
    }));
    Ok(out)
}

/// A preset's idle time before resuming, in microseconds.
pub fn parse_resume_after(preset: &Preset) -> Result<u64> {
    parse_us(&preset.safety.resume_after).context("`safety.resume_after`")
}

/// A single file holding a whole preset, for moving it between machines.
#[derive(Serialize, Deserialize)]
struct ExportFile {
    format: u32,
    name: String,
    preset: String,
    /// Empty for a math-mode preset with no recording.
    #[serde(default)]
    recording: String,
}

pub struct PresetStore {
    root: PathBuf,
}

impl PresetStore {
    pub fn new(root: PathBuf) -> Self {
        PresetStore { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn ensure_private_dir(path: &Path) -> Result<()> {
        fs::create_dir_all(path).with_context(|| format!("creating {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    pub fn dir(&self, name: &str) -> Result<PathBuf> {
        validate_file_name(name)?;
        Ok(self.root.join("presets").join(name))
    }

    pub fn exists(&self, name: &str) -> Result<bool> {
        Ok(self.dir(name)?.join("preset.toml").is_file())
    }

    pub fn list(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        let Ok(entries) = fs::read_dir(self.root.join("presets")) else {
            return Ok(names);
        };
        for entry in entries {
            let entry = entry?;
            if entry.path().join("preset.toml").is_file() {
                if let Some(name) = entry.file_name().to_str() {
                    names.push(name.to_string());
                }
            }
        }
        names.sort_by_key(|n| n.to_lowercase());
        Ok(names)
    }

    pub fn load(&self, name: &str) -> Result<Preset> {
        let path = self.dir(name)?.join("preset.toml");
        let text =
            fs::read_to_string(&path).with_context(|| format!("no preset named {name:?}"))?;
        Preset::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    pub fn save(&self, name: &str, preset: &Preset) -> Result<()> {
        preset.validate()?;
        if !self.exists(name)? {
            validate_new_name(name)?;
            validate_new_name(&preset.recording).context("`recording`")?;
        }
        let text = preset.to_toml()?;
        crate::toml_guard::check(&text).context("these steps are nested too deeply to save")?;
        let dir = self.dir(name)?;
        Self::ensure_private_dir(&self.root)?;
        Self::ensure_private_dir(&self.root.join("presets"))?;
        Self::ensure_private_dir(&dir)?;
        write_private(&dir.join("preset.toml"), text.as_bytes())
    }

    pub fn recording_path(&self, name: &str, preset: &Preset) -> Result<PathBuf> {
        Ok(self.dir(name)?.join(&preset.recording))
    }

    pub fn load_recording(&self, name: &str, preset: &Preset) -> Result<Recording> {
        let path = self.recording_path(name, preset)?;
        let text = fs::read_to_string(&path).with_context(|| {
            format!("preset {name:?} has no recording yet ({})", path.display())
        })?;
        Recording::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    /// What a preset will actually play: its script, or its recording with any
    /// mouse correction applied.
    pub fn load_playable(&self, name: &str, preset: &Preset) -> Result<Recording> {
        self.playable_inner(name, preset, &mut vec![name.to_string()])
    }

    fn playable_inner(
        &self,
        name: &str,
        preset: &Preset,
        stack: &mut Vec<String>,
    ) -> Result<Recording> {
        if preset.uses_chain() {
            let chained = self.build_chain(preset, stack)?;
            return Ok(math::correct(&chained, preset.mouse_correction));
        }
        if preset.uses_script() {
            return preset.compile_steps();
        }
        let recording = self.load_recording(name, preset)?;
        Ok(math::correct(&recording, preset.mouse_correction))
    }

    fn build_chain(&self, preset: &Preset, stack: &mut Vec<String>) -> Result<Recording> {
        let mut events: Vec<TimedEvent> = Vec::new();
        let mut start = 0u64;
        for item in &preset.chain {
            if stack.contains(&item.preset) {
                bail!(
                    "chain loop: {} leads back to {:?}",
                    stack.join(" > "),
                    item.preset
                );
            }
            let sub = self
                .load(&item.preset)
                .with_context(|| format!("chain part {:?}", item.preset))?;
            stack.push(item.preset.clone());
            let part = self
                .playable_inner(&item.preset, &sub, stack)
                .with_context(|| format!("chain part {:?}", item.preset))?;
            stack.pop();
            let part =
                chain_part(&part, &sub).with_context(|| format!("chain part {:?}", item.preset))?;
            let length = part.last().map_or(0, |e| e.t);
            for _ in 0..item.count {
                if events.len() + part.len() > MAX_CHAIN_EVENTS {
                    bail!("this chain is too large for one loop; use lower counts, or loop it with [repeat]");
                }
                events.extend(part.iter().map(|e| TimedEvent {
                    t: e.t.saturating_add(start),
                    event: e.event,
                }));
                start = start.saturating_add(length);
            }
            start = start.saturating_add(item.gap_ms.saturating_mul(1000));
        }
        if events.last().is_none_or(|e| e.t < start) {
            events.push(TimedEvent {
                t: start,
                event: InputEvent::END_MARKER,
            });
        }
        Ok(Recording {
            header: Header::new(false),
            events,
        })
    }

    /// Makes a new preset from a PNG's lines. The image is kept beside it.
    pub fn import_image(
        &self,
        name: &str,
        png: &[u8],
        options: &TraceOptions,
        supports_absolute: bool,
    ) -> Result<Preset> {
        if self.exists(name)? {
            bail!("a preset named {name:?} already exists");
        }
        let strokes = trace::trace(trace::decode_png(png)?);
        let recording = trace::to_recording(&strokes, options, supports_absolute)?;
        let preset = Preset {
            mouse_mode: match options.placement {
                Placement::FromCursor => MouseMode::Relative,
                Placement::Screen { .. } => MouseMode::Absolute,
            },
            ..Preset::default()
        };
        self.save(name, &preset)?;
        self.save_recording(name, &preset, &recording)?;
        write_private(&self.dir(name)?.join("source.png"), png)?;
        Ok(preset)
    }

    /// Saves an edited recording, keeping the previous version as a backup.
    pub fn amend_recording(
        &self,
        name: &str,
        preset: &Preset,
        recording: &Recording,
    ) -> Result<()> {
        let path = self.recording_path(name, preset)?;
        let text = recording.to_jsonl()?;
        if path.exists() {
            fs::copy(&path, path.with_extension("jsonl.bak"))?;
        }
        crate::templates::files::replace_file(&path, text.as_bytes())
    }

    /// Turns math steps into a recording that can be amended point by point.
    /// The steps are kept in `preset.toml.bak`.
    pub fn convert_steps(&self, name: &str, preset: &Preset) -> Result<Preset> {
        let recording = preset.compile_steps()?;
        let dir = self.dir(name)?;
        fs::copy(dir.join("preset.toml"), dir.join("preset.toml.bak"))?;
        let converted = Preset {
            steps: Vec::new(),
            mouse_correction: MouseCorrection::None,
            ..preset.clone()
        };
        self.amend_recording(name, &converted, &recording)?;
        self.save(name, &converted)?;
        Ok(converted)
    }

    pub fn save_recording(&self, name: &str, preset: &Preset, recording: &Recording) -> Result<()> {
        write_private(
            &self.recording_path(name, preset)?,
            recording.to_jsonl()?.as_bytes(),
        )
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        if !self.exists(name)? {
            bail!("no preset named {name:?}");
        }
        fs::remove_dir_all(self.dir(name)?)?;
        Ok(())
    }

    pub fn export(&self, name: &str) -> Result<String> {
        let preset = self.load(name)?;
        let recording = match self.load_recording(name, &preset) {
            Ok(r) => r.to_jsonl()?,
            Err(_) if preset.uses_script() || preset.uses_chain() => String::new(),
            Err(e) => return Err(e),
        };
        let file = ExportFile {
            format: 1,
            name: name.into(),
            preset: preset.to_toml()?,
            recording,
        };
        Ok(serde_json::to_string_pretty(&file)?)
    }

    /// Returns the name it was imported as.
    pub fn import(&self, text: &str, rename: Option<&str>) -> Result<String> {
        let file: ExportFile = serde_json::from_str(text).context("not a follow-me export file")?;
        if file.format != 1 {
            bail!("unsupported export format {}", file.format);
        }
        let name = rename.unwrap_or(&file.name).to_string();
        if self.exists(&name)? {
            bail!("a preset named {name:?} already exists; pass a different name");
        }
        let preset = Preset::parse(&file.preset)?;
        let recording = if file.recording.is_empty() {
            if !preset.uses_script() && !preset.uses_chain() {
                bail!("this export has no recording, math steps or chain");
            }
            None
        } else {
            Some(Recording::parse(&file.recording)?)
        };
        self.save(&name, &preset)?;
        if let Some(recording) = recording {
            self.save_recording(&name, &preset, &recording)?;
        }
        Ok(name)
    }

    pub fn config(&self) -> Result<Config> {
        let path = self.root.join("config.toml");
        let config: Config = match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("in {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(e.into()),
        };
        check_distinct(&config.hotkeys).with_context(|| path.display().to_string())?;
        Ok(config)
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        Self::ensure_private_dir(&self.root)?;
        write_private(
            &self.root.join("config.toml"),
            toml::to_string_pretty(config)?.as_bytes(),
        )
    }

    pub fn hotkeys(&self) -> Result<Hotkeys> {
        Ok(self.config()?.hotkeys())
    }

    /// The macro hub, from `hub.toml`, and any mappings that couldn't be read.
    pub fn hub(&self) -> Result<(crate::hub::Hub, Vec<String>)> {
        let path = self.hub_path();
        match fs::read_to_string(&path) {
            Ok(text) => crate::hub::Hub::from_toml(&text).map_err(anyhow::Error::msg),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn hub_path(&self) -> PathBuf {
        self.root.join("hub.toml")
    }

    pub fn save_hub(&self, hub: &crate::hub::Hub) -> Result<()> {
        Self::ensure_private_dir(&self.root)?;
        crate::templates::files::replace_file(&self.hub_path(), hub.to_toml().as_bytes())
    }

    /// How the editor and overlay show things, from `view.toml`.
    pub fn view_settings(&self) -> Result<ViewSettings> {
        let path = self.root.join("view.toml");
        let settings: ViewSettings = match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("in {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ViewSettings::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        settings
            .monitor
            .validate()
            .with_context(|| path.display().to_string())?;
        Ok(settings)
    }

    pub fn save_view_settings(&self, settings: &ViewSettings) -> Result<()> {
        settings.monitor.validate()?;
        Self::ensure_private_dir(&self.root)?;
        write_private(
            &self.root.join("view.toml"),
            toml::to_string_pretty(settings)?.as_bytes(),
        )
    }

    /// The first free name built from `base`: `base`, `base-2`, `base-3`...
    pub fn unique_name(&self, base: &str) -> Result<String> {
        let shorten = |room: usize| {
            let mut cut = base.len().min(room);
            while !base.is_char_boundary(cut) {
                cut -= 1;
            }
            base[..cut].trim_end().to_string()
        };
        let first = shorten(MAX_NAME);
        if !self.exists(&first)? {
            return Ok(first);
        }
        for n in 2.. {
            let name = format!("{}-{n}", shorten(MAX_NAME - format!("-{n}").len()));
            if !self.exists(&name)? {
                return Ok(name);
            }
        }
        unreachable!("there's always a free number")
    }

    /// Renames a preset, and updates chains that use it.
    pub fn rename(&self, old: &str, new: &str) -> Result<()> {
        if old == new {
            return Ok(());
        }
        if !self.exists(old)? {
            bail!("no preset named {old:?}");
        }
        // Only the case changing: on Windows the new name is the same folder.
        let case_only =
            old.to_lowercase() == new.to_lowercase() && !self.list()?.iter().any(|n| n == new);
        if self.exists(new)? && !case_only {
            bail!("a preset named {new:?} already exists");
        }
        validate_new_name(new)?;
        if case_only {
            // Through another name, as a folder may not rename to itself.
            let step = self.root.join("presets").join(format!("{old}.renaming"));
            fs::rename(self.dir(old)?, &step)?;
            fs::rename(&step, self.dir(new)?)?;
        } else {
            fs::rename(self.dir(old)?, self.dir(new)?)?;
        }
        for name in self.list()? {
            let Ok(mut preset) = self.load(&name) else {
                continue;
            };
            let mut changed = false;
            for item in &mut preset.chain {
                if item.preset == old {
                    item.preset = new.to_string();
                    changed = true;
                }
            }
            if changed {
                self.save(&name, &preset)?;
            }
        }
        if let Ok((mut hub, problems)) = self.hub() {
            let mut changed = false;
            for m in &mut hub.mappings {
                if m.preset == old {
                    m.preset = new.to_string();
                    changed = true;
                }
            }
            if changed && problems.is_empty() {
                self.save_hub(&hub)?;
            }
        }
        Ok(())
    }

    /// Copies a preset, with its recording and any source image.
    pub fn duplicate(&self, name: &str, new: &str) -> Result<()> {
        if !self.exists(name)? {
            bail!("no preset named {name:?}");
        }
        if self.exists(new)? {
            bail!("a preset named {new:?} already exists");
        }
        validate_new_name(new)?;
        let (from, to) = (self.dir(name)?, self.dir(new)?);
        Self::ensure_private_dir(&to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                let data = fs::read(entry.path())?;
                write_private(&to.join(entry.file_name()), &data)?;
            }
        }
        Ok(())
    }

    /// Unlike a chain, the result stands alone.
    pub fn merge(&self, new: &str, parts: &[String]) -> Result<Preset> {
        if parts.len() < 2 {
            bail!("choose at least two presets to merge");
        }
        if self.exists(new)? {
            bail!("a preset named {new:?} already exists");
        }
        let chain = Preset {
            chain: parts
                .iter()
                .map(|p| ChainItem {
                    preset: p.clone(),
                    count: 1,
                    gap_ms: 0,
                })
                .collect(),
            ..Preset::default()
        };
        let recording = self.playable_inner(new, &chain, &mut vec![new.to_string()])?;
        let has = |f: fn(&InputEvent) -> bool| recording.events.iter().any(|e| f(&e.event));
        let absolute = has(|e| matches!(e, InputEvent::MoveAbs { .. }));
        let moves =
            |e: &InputEvent| matches!(e, InputEvent::MoveRel { dx, dy } if *dx != 0 || *dy != 0);
        if absolute && has(moves) {
            bail!("these presets mix absolute and relative mouse movement, so they can't merge into one recording; chain them instead");
        }
        let preset = Preset {
            mouse_mode: if absolute {
                MouseMode::Absolute
            } else {
                MouseMode::Relative
            },
            ..Preset::default()
        };
        self.save(new, &preset)?;
        self.save_recording(new, &preset, &recording)?;
        Ok(preset)
    }

    /// The old settings are kept in `preset.toml.bak`.
    pub fn convert_to_math(
        &self,
        name: &str,
        preset: &Preset,
        style: mathify::Style,
    ) -> Result<(Preset, f64)> {
        let recording = self.load_recording(name, preset)?;
        let absolute = crate::amend::uses_absolute(&recording, preset.mouse_mode);
        if recording.header.homed && preset.mouse_mode == MouseMode::Absolute && !absolute {
            bail!("this recording starts from the screen's corner, which math steps can't do, so it can't be converted");
        }
        let result = mathify::to_math(&recording, absolute, style);
        if result.steps.is_empty() {
            bail!("this recording is empty, so there's nothing to convert");
        }
        let dir = self.dir(name)?;
        fs::copy(dir.join("preset.toml"), dir.join("preset.toml.bak"))?;
        let converted = Preset {
            steps: result.steps,
            mouse_mode: if absolute {
                MouseMode::Absolute
            } else {
                MouseMode::Relative
            },
            mouse_correction: MouseCorrection::None,
            ..preset.clone()
        };
        self.save(name, &converted)?;
        Ok((converted, result.max_deviation))
    }

    /// Whether the warning about recording passwords is due: true once only.
    pub fn first_record(&self) -> Result<bool> {
        Self::ensure_private_dir(&self.root)?;
        let marker = self.root.join("record-warning-shown");
        if marker.exists() {
            return Ok(false);
        }
        // Empty, so there's nothing a failed write could lose.
        #[allow(clippy::disallowed_methods)]
        fs::write(marker, b"")?;
        Ok(true)
    }
}

/// Opens a new or replaced file readable only by this user. Windows gets the
/// same effect from the per-user profile directory's default permissions.
pub fn create_private(path: &Path) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    create_private(path)?.write_all(data)?;
    Ok(())
}

#[cfg(test)]
// Tests set up files directly; only saves need to be atomic.
#[allow(clippy::disallowed_methods)]
mod tests {
    #[test]
    fn arrows_are_on_and_only_written_when_off() {
        let mut config = super::Config::default();
        assert!(config.show_arrows);
        assert!(!toml::to_string(&config).unwrap().contains("show_arrows"));
        config.show_arrows = false;
        let text = toml::to_string(&config).unwrap();
        let read: super::Config = toml::from_str(&text).unwrap();
        assert!(!read.show_arrows);
    }

    use super::*;
    use crate::keys::Key;

    const PLAN_EXAMPLE: &str = r#"
recording = "recording.jsonl"
mouse_mode = "relative"
speed = 1.0
start_delay_secs = 5

[repeat]
mode = "count"
count = 50
gap_ms = 250

[safety]
abort_on_user_input = true
max_runtime = "2h"

[schedule]
cron = "0 9 * * 1-5"
on_missed = "skip"
on_locked = "skip"
"#;

    fn recording() -> Recording {
        Recording {
            header: Header::new(false),
            events: vec![TimedEvent {
                t: 0,
                event: InputEvent::Wheel { dx: 0, dy: 1 },
            }],
        }
    }

    #[test]
    fn documented_example_parses_and_round_trips() {
        let p = Preset::parse(PLAN_EXAMPLE).unwrap();
        let plan = p.plan().unwrap();
        assert_eq!(plan.repeat, Repeat::Count(50));
        assert_eq!(plan.gap_us, 250_000);
        assert_eq!(plan.max_runtime_us, Some(7_200_000_000));
        assert_eq!(Preset::parse(&p.to_toml().unwrap()).unwrap(), p);
    }

    #[test]
    fn rejects_bad_values_and_typos() {
        for bad in [
            "speed = 0.0",
            "speeed = 1.0",
            "recording = \"../../evil\"",
            "recording = \"/etc/passwd\"",
            "[repeat]\ncount = 0",
            "[repeat]\nmode = \"duration\"",
            "[safety]\nmax_runtime = \"soon\"",
            "[schedule]\ncron = \"nonsense\"",
        ] {
            assert!(Preset::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_table_in_a_preset_refuses_unknown_keys() {
        for bad in [
            "[repeat]\ncuont = 3",
            "[safety]\nsoon = true",
            "[vary]\nmice = 2",
            "[schedule]\ncron = \"0 9 * * *\"\nlater = 1",
            "[[chain]]\npreset = \"a\"\ntimes = 2",
            "[[steps]]\naction = \"wait\"\nduration = \"1s\"\nfor = \"1s\"",
        ] {
            let err = format!("{:#}", Preset::parse(bad).unwrap_err());
            assert!(err.contains("unknown field"), "{bad}: {err}");
        }
    }

    #[test]
    fn config_refuses_unknown_keys() {
        let (_t, store) = store_with(&[]);
        for bad in [
            "colour = \"red\"",
            "[hotkeys]\npause = \"F7\"",
            "[timers]\nstop_countdown_secs = 1",
        ] {
            fs::write(store.root().join("config.toml"), bad).unwrap();
            let err = format!("{:#}", store.config().unwrap_err());
            assert!(err.contains("unknown field"), "{bad}: {err}");
        }
    }

    /// Older builds refuse keys they don't know, so anything new in these files
    /// must either be left out at its default or go in a file of its own.
    #[test]
    fn defaults_write_only_the_keys_older_builds_know() {
        fn keys(prefix: &str, table: &toml::Table, out: &mut Vec<String>) {
            for (name, value) in table {
                let name = format!("{prefix}{name}");
                match value {
                    toml::Value::Table(inner) => keys(&format!("{name}."), inner, out),
                    _ => out.push(name),
                }
            }
        }
        let written = |text: String| {
            let mut out = Vec::new();
            keys("", &toml::from_str(&text).unwrap(), &mut out);
            out.sort();
            out
        };
        assert_eq!(
            written(toml::to_string(&Config::default()).unwrap()),
            [
                "hotkeys.overlay",
                "hotkeys.panic",
                "hotkeys.play_pause",
                "hotkeys.record",
                "overlay_opacity",
                "pen_speed",
                "theme",
                "timers.play_countdown_secs",
                "timers.record_countdown_secs",
            ]
        );
        assert_eq!(
            written(Preset::default().to_toml().unwrap()),
            [
                "mouse_correction",
                "mouse_mode",
                "recording",
                "repeat.count",
                "repeat.gap_ms",
                "repeat.mode",
                "safety.max_runtime",
                "safety.on_user_input",
                "safety.resume",
                "safety.resume_after",
                "safety.reverse_input",
                "speed",
                "start_delay_secs",
                "vary.mouse",
                "vary.timing_ms",
            ]
        );
    }

    #[test]
    fn max_runtime_off_and_default_limit() {
        assert_eq!(
            Preset::default().plan().unwrap().max_runtime_us,
            Some(7_200_000_000)
        );
        let p = Preset::parse("[safety]\nmax_runtime = \"off\"").unwrap();
        assert_eq!(p.plan().unwrap().max_runtime_us, None);
    }

    #[test]
    fn store_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        assert!(store.list().unwrap().is_empty());
        store.save("sample", &Preset::default()).unwrap();
        store
            .save_recording("sample", &Preset::default(), &recording())
            .unwrap();
        assert_eq!(store.list().unwrap(), ["sample"]);
        assert_eq!(
            store.load_recording("sample", &Preset::default()).unwrap(),
            recording()
        );
        store.remove("sample").unwrap();
        assert!(store.load("sample").is_err());
        assert!(store.remove("sample").is_err());
    }

    #[test]
    fn names_cannot_escape_the_store() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        for bad in [
            "../up", "a/b", "a\\b", "..", ".hidden", "", " spaced ", "end.",
        ] {
            assert!(store.dir(bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().join("cfg"));
        store.save("sample", &Preset::default()).unwrap();
        store
            .save_recording("sample", &Preset::default(), &recording())
            .unwrap();
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = store.dir("sample").unwrap();
        assert_eq!(mode(dir.join("recording.jsonl")), 0o600);
        assert_eq!(mode(dir.clone()), 0o700);
    }

    #[test]
    fn export_import_round_trip_and_no_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        store.save("a", &Preset::default()).unwrap();
        store
            .save_recording("a", &Preset::default(), &recording())
            .unwrap();
        let data = store.export("a").unwrap();
        assert!(store.import(&data, None).is_err(), "must not overwrite");
        assert_eq!(store.import(&data, Some("b")).unwrap(), "b");
        assert_eq!(
            store.load_recording("b", &Preset::default()).unwrap(),
            recording()
        );
    }

    #[test]
    fn import_rejects_path_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        let evil_name = r#"{"format":1,"name":"../../x","preset":"","recording":"{\"format\":1,\"os\":\"x\"}\n"}"#;
        assert!(store.import(evil_name, None).is_err());
        let evil_file = r#"{"format":1,"name":"ok","preset":"recording = \"../x\"","recording":"{\"format\":1,\"os\":\"x\"}\n"}"#;
        assert!(store.import(evil_file, None).is_err());
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn hotkey_config_defaults_and_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        assert_eq!(
            store.hotkeys().unwrap().panic,
            Key::from_name("F12").unwrap()
        );
        fs::write(
            tmp.path().join("config.toml"),
            "[hotkeys]\npanic = \"ScrollLock\"\n",
        )
        .unwrap();
        let h = store.hotkeys().unwrap();
        assert_eq!(h.panic, Key::from_name("ScrollLock").unwrap());
        assert_eq!(h.record, Key::from_name("F9").unwrap());
        fs::write(
            tmp.path().join("config.toml"),
            "[hotkeys]\npanic = \"F9\"\n",
        )
        .unwrap();
        assert!(store.hotkeys().is_err());
    }

    #[test]
    fn older_presets_keep_working() {
        let off =
            Preset::parse("[safety]\nabort_on_user_input = false\nmax_runtime = \"2h\"").unwrap();
        assert_eq!(off.safety.on_user_input, OnUserInput::Ignore);
        let on = Preset::parse("[safety]\nabort_on_user_input = true").unwrap();
        assert_eq!(on.safety.on_user_input, OnUserInput::Abort);
        assert!(!on.to_toml().unwrap().contains("abort_on_user_input"));
    }

    #[test]
    fn endless_ignores_max_runtime_but_forever_respects_it() {
        let endless = Preset::parse("[repeat]\nmode = \"endless\"")
            .unwrap()
            .plan()
            .unwrap();
        assert_eq!(endless.repeat, Repeat::Forever);
        assert_eq!(endless.max_runtime_us, None);
        let forever = Preset::parse("[repeat]\nmode = \"forever\"")
            .unwrap()
            .plan()
            .unwrap();
        assert_eq!(forever.max_runtime_us, Some(7_200_000_000));
    }

    const MATH_PRESET: &str = r#"
start_delay_secs = 5
units_per_degree = 6.667

[repeat]
mode = "endless"

[safety]
on_user_input = "pause"
resume = "continue"
resume_after = "3s"

[vary]
timing_ms = 3

[[steps]]
action = "hold"
keys = ["KeyW"]
buttons = ["left"]
duration = "30s"

[[steps]]
action = "turn"
yaw = 90.0
duration = "500ms"

[[steps]]
action = "circle"
radius = 100.0
duration = "2s"
"#;

    #[test]
    fn math_preset_parses_round_trips_and_plays_without_a_recording() {
        let p = Preset::parse(MATH_PRESET).unwrap();
        assert!(p.uses_script());
        assert_eq!(p.steps.len(), 3);
        assert_eq!(Preset::parse(&p.to_toml().unwrap()).unwrap(), p);

        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        store.save("sample", &p).unwrap();
        let playable = store.load_playable("sample", &p).unwrap();
        assert_eq!(playable.duration_us(), 32_500_000);

        let data = store.export("sample").unwrap();
        assert_eq!(store.import(&data, Some("copy")).unwrap(), "copy");
        assert_eq!(store.load("copy").unwrap(), p);
    }

    #[test]
    fn invalid_math_presets_are_rejected() {
        for bad in [
            "[[steps]]\naction = \"turn\"\nyaw = 9.0\nduration = \"1s\"",
            "[[steps]]\naction = \"fly\"",
            "mouse_mode = \"absolute\"\n[[steps]]\naction = \"line\"\ndx = 1.0\ndy = 1.0\nduration = \"1s\"",
            "[safety]\nresume_after = \"whenever\"",
        ] {
            assert!(Preset::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn correction_applies_when_playing_and_leaves_the_file_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        let p = Preset {
            mouse_correction: MouseCorrection::CloseLoop,
            ..Preset::default()
        };
        let r = Recording {
            header: Header::new(false),
            events: vec![
                TimedEvent {
                    t: 0,
                    event: InputEvent::MoveRel { dx: 9, dy: 1 },
                },
                TimedEvent {
                    t: 10,
                    event: InputEvent::MoveRel { dx: 1, dy: 1 },
                },
            ],
        };
        store.save("r", &p).unwrap();
        store.save_recording("r", &p, &r).unwrap();
        assert_eq!(store.load_recording("r", &p).unwrap(), r);
        let played = store.load_playable("r", &p).unwrap();
        let net = played.events.iter().fold((0, 0), |a, e| match e.event {
            InputEvent::MoveRel { dx, dy } => (a.0 + dx, a.1 + dy),
            _ => a,
        });
        assert_eq!(net, (0, 0));
    }

    fn tap(key: &str, hold: &str) -> Step {
        Step::Tap {
            keys: vec![Key::from_name(key).unwrap()],
            buttons: vec![],
            hold: hold.into(),
        }
    }

    fn store_with(presets: &[(&str, Preset)]) -> (tempfile::TempDir, PresetStore) {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        for (name, preset) in presets {
            store.save(name, preset).unwrap();
        }
        (tmp, store)
    }

    fn script(steps: Vec<Step>) -> Preset {
        Preset {
            steps,
            ..Preset::default()
        }
    }

    fn chained(items: &[(&str, u64, u64)]) -> Preset {
        Preset {
            chain: items
                .iter()
                .map(|(preset, count, gap_ms)| ChainItem {
                    preset: preset.to_string(),
                    count: *count,
                    gap_ms: *gap_ms,
                })
                .collect(),
            ..Preset::default()
        }
    }

    #[test]
    fn chain_plays_parts_in_order_with_counts_and_gaps() {
        let (_t, store) = store_with(&[
            ("a", script(vec![tap("KeyA", "100ms")])),
            ("b", script(vec![tap("KeyB", "200ms")])),
        ]);
        let chain = chained(&[("a", 2, 50), ("b", 1, 0)]);
        let r = store.load_playable("c", &chain).unwrap();
        let a = |down| InputEvent::Key {
            key: Key::from_name("KeyA").unwrap(),
            down,
        };
        let b = |down| InputEvent::Key {
            key: Key::from_name("KeyB").unwrap(),
            down,
        };
        let timed: Vec<(u64, InputEvent)> = r.events.iter().map(|e| (e.t, e.event)).collect();
        assert_eq!(
            timed,
            vec![
                (0, a(true)),
                (100_000, a(false)),
                (100_000, a(true)),
                (200_000, a(false)),
                (250_000, b(true)),
                (450_000, b(false)),
            ]
        );
        assert!(chain.plan().unwrap().mouse_resolved);
    }

    #[test]
    fn chain_order_matters_and_respects_each_parts_speed() {
        let slow = Preset {
            speed: 0.5,
            ..script(vec![tap("KeyA", "100ms")])
        };
        let (_t, store) = store_with(&[("slow", slow), ("b", script(vec![tap("KeyB", "100ms")]))]);
        let r = store
            .load_playable("c", &chained(&[("b", 1, 0), ("slow", 1, 0)]))
            .unwrap();
        assert_eq!(r.events[2].t, 100_000);
        assert_eq!(
            r.duration_us(),
            300_000,
            "half speed makes that part twice as long"
        );
    }

    #[test]
    fn chain_releases_what_a_part_leaves_held() {
        let p = Preset::default();
        let (_t, store) = store_with(&[
            ("held", p.clone()),
            ("b", script(vec![tap("KeyB", "10ms")])),
        ]);
        let w = Key::from_name("KeyW").unwrap();
        let r = Recording {
            header: Header::new(false),
            events: vec![
                TimedEvent {
                    t: 0,
                    event: InputEvent::Key { key: w, down: true },
                },
                TimedEvent {
                    t: 500,
                    event: InputEvent::Wheel { dx: 0, dy: 1 },
                },
            ],
        };
        store.save_recording("held", &p, &r).unwrap();
        let out = store
            .load_playable("c", &chained(&[("held", 1, 0), ("b", 1, 0)]))
            .unwrap();
        assert_eq!(
            out.events[2],
            TimedEvent {
                t: 500,
                event: InputEvent::Key {
                    key: w,
                    down: false
                }
            }
        );
    }

    #[test]
    fn chain_picks_each_parts_mouse_mode() {
        let abs = Preset {
            mouse_mode: MouseMode::Absolute,
            ..Preset::default()
        };
        let rel = Preset::default();
        let (_t, store) = store_with(&[("abs", abs.clone()), ("rel", rel.clone())]);
        let both = Recording {
            header: Header::new(false),
            events: vec![
                TimedEvent {
                    t: 0,
                    event: InputEvent::MoveRel { dx: 1, dy: 1 },
                },
                TimedEvent {
                    t: 0,
                    event: InputEvent::MoveAbs { x: 5, y: 5 },
                },
            ],
        };
        store.save_recording("abs", &abs, &both).unwrap();
        store.save_recording("rel", &rel, &both).unwrap();
        let r = store
            .load_playable("c", &chained(&[("abs", 1, 0), ("rel", 1, 0)]))
            .unwrap();
        assert_eq!(
            r.events.iter().map(|e| e.event).collect::<Vec<_>>(),
            vec![
                InputEvent::MoveAbs { x: 5, y: 5 },
                InputEvent::MoveRel { dx: 1, dy: 1 }
            ]
        );
    }

    #[test]
    fn chain_errors_are_clear_and_loops_are_refused() {
        let (_t, store) = store_with(&[
            ("self", chained(&[("self", 1, 0)])),
            ("x", chained(&[("y", 1, 0)])),
            ("y", chained(&[("x", 1, 0)])),
            ("nested", chained(&[("leaf", 2, 0)])),
            ("leaf", script(vec![tap("KeyA", "10ms")])),
        ]);
        for name in ["self", "x"] {
            let p = store.load(name).unwrap();
            let err = format!("{:#}", store.load_playable(name, &p).unwrap_err());
            assert!(err.contains("chain loop"), "{err}");
        }
        let missing = chained(&[("gone", 1, 0)]);
        let err = format!("{:#}", store.load_playable("c", &missing).unwrap_err());
        assert!(err.contains("\"gone\""), "{err}");
        // A chain may use another chain, and the same part twice is no loop.
        let twice = chained(&[("nested", 1, 0), ("nested", 1, 0)]);
        assert_eq!(store.load_playable("c", &twice).unwrap().events.len(), 8);
        assert!(Preset {
            chain: vec![ChainItem {
                preset: "a".into(),
                count: 0,
                gap_ms: 0
            }],
            ..Preset::default()
        }
        .validate()
        .is_err());
        assert!(Preset::parse("[[chain]]\npreset = \"../evil\"").is_err());
    }

    #[test]
    fn chain_preset_round_trips_and_exports_without_a_recording() {
        let p = Preset::parse("[repeat]\nmode = \"endless\"\n\n[[chain]]\npreset = \"a\"\n\n[[chain]]\npreset = \"b\"\ncount = 3\ngap_ms = 5\n").unwrap();
        assert_eq!(p.chain[0].count, 1);
        assert_eq!(Preset::parse(&p.to_toml().unwrap()).unwrap(), p);
        let (_t, store) = store_with(&[("c", p.clone())]);
        let data = store.export("c").unwrap();
        assert_eq!(store.import(&data, Some("d")).unwrap(), "d");
        assert_eq!(store.load("d").unwrap(), p);
    }

    #[test]
    fn converting_steps_keeps_the_motion_and_a_backup() {
        let p = script(vec![Step::Line {
            dx: 100.0,
            dy: 0.0,
            duration: "100ms".into(),
        }]);
        let (_t, store) = store_with(&[("m", p.clone())]);
        let before = store.load_playable("m", &p).unwrap();
        let converted = store.convert_steps("m", &p).unwrap();
        assert!(!converted.uses_script());
        assert_eq!(store.load("m").unwrap(), converted);
        assert_eq!(
            store.load_playable("m", &converted).unwrap().events,
            before.events
        );
        let backup = fs::read_to_string(store.dir("m").unwrap().join("preset.toml.bak")).unwrap();
        assert!(Preset::parse(&backup).unwrap().uses_script());
    }

    #[test]
    fn amending_keeps_a_backup_and_a_chain_sees_the_change() {
        let p = Preset::default();
        let (_t, store) = store_with(&[("a", p.clone()), ("c", chained(&[("a", 1, 0)]))]);
        let first = Recording {
            header: Header::new(false),
            events: vec![TimedEvent {
                t: 0,
                event: InputEvent::Wheel { dx: 0, dy: 1 },
            }],
        };
        let second = Recording {
            header: Header::new(false),
            events: vec![TimedEvent {
                t: 0,
                event: InputEvent::Wheel { dx: 0, dy: 9 },
            }],
        };
        store.amend_recording("a", &p, &first).unwrap();
        store.amend_recording("a", &p, &second).unwrap();
        let backup =
            fs::read_to_string(store.dir("a").unwrap().join("recording.jsonl.bak")).unwrap();
        assert_eq!(Recording::parse(&backup).unwrap(), first);
        let chain = store.load("c").unwrap();
        assert_eq!(
            store.load_playable("c", &chain).unwrap().events[0].event,
            InputEvent::Wheel { dx: 0, dy: 9 }
        );
    }

    #[test]
    fn a_save_that_fails_leaves_the_recording_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let store = PresetStore::new(dir.path().to_path_buf());
        let p = Preset::default();
        store.save("a", &p).unwrap();
        let one = |dy| Recording {
            header: Header::new(false),
            events: vec![TimedEvent {
                t: 0,
                event: InputEvent::Wheel { dx: 0, dy },
            }],
        };
        store.amend_recording("a", &p, &one(1)).unwrap();
        crate::templates::files::interrupt::rename_after(0);
        assert!(store.amend_recording("a", &p, &one(2)).is_err());
        let path = store.dir("a").unwrap().join("recording.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(Recording::parse(&text).unwrap(), one(1));
        let names: Vec<String> = fs::read_dir(store.dir("a").unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
        store.amend_recording("a", &p, &one(3)).unwrap();
        assert_eq!(store.load_recording("a", &p).unwrap(), one(3));
    }

    fn line_png() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, 100, 20);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            let mut data = vec![0u8; 100 * 20 * 4];
            for x in 10..90 {
                data[(10 * 100 + x) * 4 + 3] = 255;
            }
            writer.write_image_data(&data).unwrap();
        }
        out
    }

    #[test]
    fn image_import_makes_a_playable_preset_and_keeps_the_image() {
        let (_t, store) = store_with(&[]);
        let png = line_png();
        let p = store
            .import_image("pic", &png, &TraceOptions::default(), true)
            .unwrap();
        assert_eq!(p.mouse_mode, MouseMode::Relative);
        let r = store.load_playable("pic", &p).unwrap();
        let net = r.events.iter().fold(0, |a, e| match e.event {
            InputEvent::MoveRel { dx, .. } => a + dx,
            _ => a,
        });
        assert_eq!(net, 79);
        assert_eq!(
            fs::read(store.dir("pic").unwrap().join("source.png")).unwrap(),
            png
        );
        assert!(
            store
                .import_image("pic", &png, &TraceOptions::default(), true)
                .is_err(),
            "no overwriting"
        );

        let screen = TraceOptions {
            placement: Placement::Screen { x: 0, y: 0 },
            ..Default::default()
        };
        let p = store.import_image("scr", &png, &screen, true).unwrap();
        assert_eq!(p.mouse_mode, MouseMode::Absolute);
        assert!(store
            .load_playable("scr", &p)
            .unwrap()
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveAbs { .. })));
    }

    #[test]
    fn a_failed_image_import_leaves_nothing_behind() {
        let (_t, store) = store_with(&[]);
        assert!(store
            .import_image("bad", b"nope", &TraceOptions::default(), true)
            .is_err());
        assert!(store.list().unwrap().is_empty());
    }

    #[test]
    fn overlay_hotkey_is_configurable_and_must_be_distinct() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        assert_eq!(
            store.hotkeys().unwrap().overlay,
            Key::from_name("F8").unwrap()
        );
        fs::write(
            tmp.path().join("config.toml"),
            "[hotkeys]\noverlay = \"F7\"\n",
        )
        .unwrap();
        assert_eq!(
            store.hotkeys().unwrap().overlay,
            Key::from_name("F7").unwrap()
        );
        fs::write(
            tmp.path().join("config.toml"),
            "[hotkeys]\noverlay = \"F12\"\n",
        )
        .unwrap();
        assert!(store.hotkeys().is_err());
    }

    fn rec_of(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header::new(false),
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }

    #[test]
    fn long_names_are_refused_as_long_and_copies_are_shortened() {
        let (_t, store) = store_with(&[]);
        let long = "a".repeat(MAX_NAME);
        store.save(&long, &Preset::default()).unwrap();
        let err = store
            .rename(&long, &"b".repeat(240))
            .unwrap_err()
            .to_string();
        assert!(err.contains("too long"), "{err}");
        // Shortened, it's the original's name, so it's numbered.
        let copy = store.unique_name(&format!("{long} copy")).unwrap();
        assert!(copy.ends_with("-2") && copy.len() == MAX_NAME, "{copy}");
        store.save(&copy, &Preset::default()).unwrap();
        let again = store.unique_name(&long).unwrap();
        assert!(again.ends_with("-3") && again.len() == MAX_NAME, "{again}");
    }

    #[test]
    fn renaming_moves_everything_and_updates_chains() {
        let (_t, store) = store_with(&[
            ("a", script(vec![tap("KeyA", "10ms")])),
            ("c", chained(&[("a", 1, 0)])),
        ]);
        let mut hub = crate::hub::Hub::default();
        hub.mappings.push(crate::hub::Mapping::new("F13", "a"));
        hub.mappings.push(crate::hub::Mapping::new("F14", "c"));
        store.save_hub(&hub).unwrap();
        store.rename("a", "b").unwrap();
        let (hub, _) = store.hub().unwrap();
        assert_eq!(hub.mappings[0].preset, "b");
        assert_eq!(hub.mappings[1].preset, "c");
        assert_eq!(store.list().unwrap(), ["b", "c"]);
        assert_eq!(store.load("c").unwrap().chain[0].preset, "b");
        let c = store.load("c").unwrap();
        assert!(store.load_playable("c", &c).is_ok());
        assert!(store.rename("b", "c").is_err(), "no overwriting");
        store.rename("c", "C").unwrap();
        assert_eq!(store.list().unwrap(), ["b", "C"]);
        assert_eq!(store.load("C").unwrap().chain[0].preset, "b");
        store.rename("C", "c").unwrap();
        assert!(store.rename("nope", "x").is_err());
        assert!(store.rename("b", "../escape").is_err());
        store.rename("b", "b").unwrap();
    }

    #[test]
    fn duplicating_copies_the_recording_and_unique_names_count_up() {
        let p = Preset::default();
        let (_t, store) = store_with(&[("a", p.clone())]);
        store
            .save_recording(
                "a",
                &p,
                &rec_of(vec![(0, InputEvent::Wheel { dx: 0, dy: 1 })]),
            )
            .unwrap();
        assert_eq!(store.unique_name("a").unwrap(), "a-2");
        assert_eq!(store.unique_name("free").unwrap(), "free");
        store.duplicate("a", "a-2").unwrap();
        assert_eq!(store.unique_name("a").unwrap(), "a-3");
        assert_eq!(store.load_recording("a-2", &p).unwrap().events.len(), 1);
        assert!(store.duplicate("a", "a-2").is_err());
    }

    #[test]
    fn merging_makes_a_standalone_recording() {
        let (_t, store) = store_with(&[
            ("a", script(vec![tap("KeyA", "100ms")])),
            ("b", script(vec![tap("KeyB", "100ms")])),
        ]);
        let m = store
            .merge("ab", &["a".to_string(), "b".to_string()])
            .unwrap();
        assert!(!m.uses_chain() && !m.uses_script());
        assert_eq!(store.load_recording("ab", &m).unwrap().events.len(), 4);
        store.remove("a").unwrap();
        assert!(
            store.load_playable("ab", &m).is_ok(),
            "doesn't need its parts any more"
        );
        assert!(store.merge("one", &["b".to_string()]).is_err());
        assert!(store
            .merge("gone", &["b".to_string(), "a".to_string()])
            .is_err());
        assert!(
            !store.exists("gone").unwrap(),
            "a failed merge leaves nothing"
        );
    }

    #[test]
    fn merging_refuses_mixed_mouse_types() {
        let abs = Preset {
            mouse_mode: MouseMode::Absolute,
            ..Preset::default()
        };
        let rel = Preset::default();
        let (_t, store) = store_with(&[("abs", abs.clone()), ("rel", rel.clone())]);
        store
            .save_recording(
                "abs",
                &abs,
                &rec_of(vec![(0, InputEvent::MoveAbs { x: 1, y: 1 })]),
            )
            .unwrap();
        store
            .save_recording(
                "rel",
                &rel,
                &rec_of(vec![(0, InputEvent::MoveRel { dx: 1, dy: 1 })]),
            )
            .unwrap();
        let err = store
            .merge("m", &["abs".to_string(), "rel".to_string()])
            .unwrap_err();
        assert!(err.to_string().contains("chain them"), "{err}");
    }

    #[test]
    fn converting_to_math_plays_steps_and_clearing_goes_back() {
        let p = Preset::default();
        let (_t, store) = store_with(&[("r", p.clone())]);
        let original = rec_of(vec![
            (8_000, InputEvent::MoveRel { dx: 4, dy: 1 }),
            (16_000, InputEvent::MoveRel { dx: 4, dy: -1 }),
            (24_000, InputEvent::MoveRel { dx: 4, dy: 0 }),
        ]);
        store.save_recording("r", &p, &original).unwrap();
        let (m, deviation) = store
            .convert_to_math("r", &p, mathify::Style::Lines)
            .unwrap();
        assert!(m.uses_script());
        assert!(deviation <= 1.5, "{deviation}");
        assert!(store.dir("r").unwrap().join("preset.toml.bak").exists());
        assert_eq!(store.load("r").unwrap(), m);
        let cleared = Preset { steps: vec![], ..m };
        assert_eq!(
            store.load_playable("r", &cleared).unwrap(),
            original,
            "the recording was kept"
        );
    }

    #[test]
    fn config_round_trips_and_refuses_duplicate_hotkeys() {
        let (_t, store) = store_with(&[]);
        let mut c = store.config().unwrap();
        assert_eq!(c.timers.record_countdown_secs, 3);
        c.timers.record_countdown_secs = 9;
        c.theme = Theme::Dark;
        let mut h = c.hotkeys();
        h.panic = Key::from_name("ScrollLock").unwrap();
        c.set_hotkeys(h).unwrap();
        store.save_config(&c).unwrap();
        assert_eq!(store.config().unwrap(), c);
        assert_eq!(
            store.hotkeys().unwrap().panic,
            Key::from_name("ScrollLock").unwrap()
        );
        h.panic = h.record;
        assert!(c.set_hotkeys(h).is_err());
    }

    #[test]
    fn monitor_settings_stay_out_of_the_config() {
        use crate::screens::{Source, ViewSettings};
        let (_t, store) = store_with(&[]);
        let mut view = ViewSettings::default();
        view.monitor.source = Source::Custom;
        view.monitor.width = 3000;
        store.save_view_settings(&view).unwrap();
        assert_eq!(store.view_settings().unwrap(), view);
        assert!(!store.root().join("config.toml").exists());

        view.monitor.width = 10;
        assert!(store.save_view_settings(&view).is_err());
        assert_eq!(
            store.view_settings().unwrap().monitor.width,
            3000,
            "not saved"
        );

        fs::write(store.root().join("view.toml"), "[monitor\n").unwrap();
        assert!(store.view_settings().is_err(), "a damaged one is reported");
    }

    #[test]
    fn names_can_have_spaces() {
        let (_t, store) = store_with(&[("New preset", Preset::default())]);
        assert_eq!(store.list().unwrap(), ["New preset"]);
        assert_eq!(store.unique_name("New preset").unwrap(), "New preset-2");
    }

    fn exported(name: &str, preset: &str) -> String {
        let recording = Recording {
            header: Header::new(false),
            events: vec![TimedEvent {
                t: 1,
                event: InputEvent::Wheel { dx: 0, dy: 1 },
            }],
        };
        serde_json::to_string(&ExportFile {
            format: 1,
            name: name.into(),
            preset: preset.into(),
            recording: recording.to_jsonl().unwrap(),
        })
        .unwrap()
    }

    #[test]
    fn an_import_cant_write_over_its_own_settings() {
        for file in ["preset.toml", "Preset.TOML", "preset.toml.bak"] {
            let tmp = tempfile::tempdir().unwrap();
            let store = PresetStore::new(tmp.path().to_path_buf());
            let text = exported("x", &format!("recording = \"{file}\"\n"));
            assert!(store.import(&text, None).is_err(), "{file}");
        }
    }

    #[test]
    fn names_windows_reserves_are_refused_for_new_presets_only() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        for name in ["CON", "nul", "Aux.backup", "COM1", "lpt9"] {
            assert!(store.save(name, &Preset::default()).is_err(), "{name}");
            assert!(store.import(&exported(name, ""), None).is_err(), "{name}");
        }
        store.save("console", &Preset::default()).unwrap();
        assert!(store.rename("console", "PRN").is_err());
        assert!(store.duplicate("console", "COM2").is_err());
        // One made by an older version on Linux still works. Windows can't
        // make such a folder at all.
        if cfg!(not(windows)) {
            let old = tmp.path().join("presets").join("aux");
            std::fs::create_dir_all(&old).unwrap();
            std::fs::write(old.join("preset.toml"), "").unwrap();
            let preset = store.load("aux").unwrap();
            store.save("aux", &preset).unwrap();
        }
    }

    #[test]
    fn converting_a_homed_script_to_math_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        let preset = Preset {
            mouse_mode: MouseMode::Absolute,
            ..Preset::default()
        };
        let recording = Recording {
            header: Header::new(true),
            events: vec![TimedEvent {
                t: 8000,
                event: InputEvent::MoveRel { dx: 100, dy: 100 },
            }],
        };
        store.save("h", &preset).unwrap();
        store.save_recording("h", &preset, &recording).unwrap();
        assert!(store
            .convert_to_math("h", &preset, mathify::Style::Lines)
            .is_err());
    }

    #[test]
    fn saving_never_writes_what_cant_be_loaded() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        for depth in [10, 30, 39, 40, 41, 45, 60] {
            let mut step = Step::Wait {
                duration: "1ms".into(),
            };
            for _ in 0..depth {
                step = Step::Repeat {
                    count: 1,
                    steps: vec![step],
                };
            }
            let preset = Preset {
                steps: vec![step],
                ..Preset::default()
            };
            let name = format!("deep{depth}");
            if store.save(&name, &preset).is_ok() {
                store.load(&name).unwrap();
            } else {
                assert!(depth >= 39, "{depth}");
            }
        }
    }

    #[test]
    fn a_chain_keeps_the_gap_after_its_last_part() {
        let (_t, store) = store_with(&[("a", script(vec![tap("KeyA", "100ms")]))]);
        let r = store.load_playable("c", &chained(&[("a", 1, 50)])).unwrap();
        assert_eq!(r.duration_us(), 150_000);
        assert!(r.events.last().unwrap().event.is_end_marker());
    }

    #[test]
    fn unique_names_are_shortened_at_a_character_boundary() {
        let (_t, store) = store_with(&[]);
        let base = "é".repeat(MAX_NAME);
        let first = store.unique_name(&base).unwrap();
        assert_eq!(first, "é".repeat(MAX_NAME / 2));
        store.save(&first, &Preset::default()).unwrap();
        let next = store.unique_name(&base).unwrap();
        assert!(next.len() <= MAX_NAME && next.ends_with("-2"), "{next}");
    }

    #[test]
    fn renaming_skips_presets_it_cant_read_and_leaves_a_damaged_hub_alone() {
        let (_t, store) = store_with(&[("a", script(vec![tap("KeyA", "10ms")]))]);
        let broken = store.root().join("presets").join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("preset.toml"), "speed = \"fast\"").unwrap();
        let hub = "[[mapping]]\ncombo = \"F13\"\npreset = \"a\"\n\n[[mapping]]\ncombo = 5\n";
        fs::write(store.hub_path(), hub).unwrap();
        store.rename("a", "b").unwrap();
        assert!(store.exists("b").unwrap());
        assert_eq!(
            fs::read_to_string(broken.join("preset.toml")).unwrap(),
            "speed = \"fast\""
        );
        assert_eq!(fs::read_to_string(store.hub_path()).unwrap(), hub);
    }

    #[test]
    fn the_record_warning_is_due_the_first_time_only() {
        let (_t, store) = store_with(&[]);
        assert!(store.first_record().unwrap());
        assert!(!store.first_record().unwrap());
    }

    #[test]
    fn an_import_cant_record_to_a_name_windows_reserves() {
        let tmp = tempfile::tempdir().unwrap();
        let store = PresetStore::new(tmp.path().to_path_buf());
        let text = exported("x", "recording = \"NUL\"\n");
        assert!(store.import(&text, None).is_err());
    }
}
