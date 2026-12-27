mod templates;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use follow_app::controller::Controller;
use follow_app::runner::RunHandle;
use follow_app::session::{RecordSession, CUT_SHORT, LOCK_UNKNOWN};
use follow_app::{log_report, request_for};
use follow_backend::CheckStatus;
use follow_core::duration::parse_us;
use follow_core::event::mono_us;
use follow_core::event::{CapturedEvent, InputEvent, MouseButton};
use follow_core::hotkey::HotkeyAction;
use follow_core::player::{play, Clock, Controls, Injector, Repeat, StopSignal, VirtualClock};
use follow_core::preset::{create_private, ChainItem, MouseMode, Preset, PresetStore};
use follow_core::timeops::{self, Join};
use follow_core::trace::{Placement, TraceOptions};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "follow-me",
    version,
    about = "Record keyboard and mouse input, then replay it"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum)]
enum MouseArg {
    Relative,
    Absolute,
}

#[derive(Clone, Copy, ValueEnum)]
enum HoldArg {
    Left,
    Right,
}

fn parse_position(text: &str) -> std::result::Result<(i32, i32), String> {
    let (x, y) = text
        .split_once(',')
        .ok_or("use x,y, such as 0,0 or -1920,0")?;
    Ok((
        x.trim()
            .parse()
            .map_err(|_| format!("{x:?} isn't a whole number"))?,
        y.trim()
            .parse()
            .map_err(|_| format!("{y:?} isn't a whole number"))?,
    ))
}

#[derive(Subcommand)]
enum Command {
    /// Check permissions and devices, and explain any fixes
    Doctor,
    /// Record input into a preset, creating it if needed
    Record {
        preset: String,
        /// `relative` for games, `absolute` for clicking fixed screen positions
        #[arg(long, value_enum)]
        mouse: Option<MouseArg>,
    },
    /// Play a preset
    Play {
        preset: String,
        #[arg(long)]
        speed: Option<f64>,
        /// Number of loops
        #[arg(long, conflicts_with = "duration")]
        count: Option<u64>,
        /// Loop for this long, e.g. "30m"
        #[arg(long)]
        duration: Option<String>,
        /// Loop until you stop it, with no runtime limit
        #[arg(long, conflicts_with_all = ["count", "duration"])]
        endless: bool,
        /// Print one loop's events without sending anything
        #[arg(long)]
        dry_run: bool,
    },
    /// List presets
    List,
    /// Show a preset's settings and recording summary
    Show { preset: String },
    /// Open a preset's settings in your editor
    Edit { preset: String },
    /// Delete a preset and its recording
    Rm {
        preset: String,
        /// Don't ask for confirmation
        #[arg(long)]
        yes: bool,
    },
    /// Write a preset to one file. It contains everything that was typed while
    /// recording, so check it before sharing
    Export {
        preset: String,
        /// Output file; prints to the terminal if omitted
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Add a preset from an exported file
    Import {
        file: PathBuf,
        /// Save under this name instead of the original
        #[arg(long)]
        name: Option<String>,
    },
    /// Cut a recording down to a time range, e.g. --start 2s --end 1m
    Trim {
        preset: String,
        #[arg(long)]
        start: Option<String>,
        #[arg(long)]
        end: Option<String>,
    },
    /// Make a preset that plays other presets in order, e.g. `chain both tab circle:3`
    Chain {
        preset: String,
        /// Presets to play, each optionally followed by `:count`
        #[arg(required = true)]
        parts: Vec<String>,
    },
    /// Make a preset from the lines on a PNG with a transparent background
    Image {
        preset: String,
        file: PathBuf,
        /// Pointer speed in pixels per second
        #[arg(long, default_value_t = 500.0)]
        speed: f64,
        /// Hold a mouse button while following each line
        #[arg(long, value_enum)]
        hold: Option<HoldArg>,
        /// Treat image pixels as screen pixels, with the image's top-left corner
        /// here, e.g. `--at 0,0`. Otherwise it starts wherever the mouse is
        #[arg(long, value_parser = parse_position)]
        at: Option<(i32, i32)>,
    },
    /// Write, check and manage templates: ready-made math steps, kept as files
    Templates {
        #[command(subcommand)]
        command: templates::TemplatesCommand,
    },
    /// The hub: combinations that play presets from any window
    Hub {
        #[command(subcommand)]
        command: HubCommand,
    },
    /// Run global hotkeys, the hub and schedules in the background
    Daemon {
        /// The preset the record and play hotkeys act on
        #[arg(long)]
        preset: Option<String>,
        /// Start the daemon at every login
        #[arg(long, conflicts_with = "uninstall")]
        install: bool,
        /// Stop starting the daemon at login
        #[arg(long)]
        uninstall: bool,
    },
}

#[derive(Subcommand)]
enum HubCommand {
    /// List the combinations and what they play
    List,
    /// Make a combination play a preset, e.g. `hub add Ctrl+Alt+1 farm`
    Add {
        combo: String,
        preset: String,
        /// Use the preset's countdown, rather than starting once it's let go
        #[arg(long)]
        countdown: bool,
        /// Stop another preset that's playing, rather than doing nothing
        #[arg(long)]
        replace: bool,
        /// Let the focused window see the key or button too
        #[arg(long)]
        pass_through: bool,
    },
    /// Remove a combination
    Rm { combo: String },
    /// Check every combination; exits 1 if any can't be used
    Check,
    /// Turn the hub on
    On,
    /// Turn the hub off
    Off,
}

fn cmd_hub(store: &PresetStore, command: HubCommand) -> Result<bool> {
    use follow_core::hub::{check, Combo, Countdown, DuringRun, Mapping, Verdict};
    let (mut hub, problems) = store.hub()?;
    for p in &problems {
        eprintln!("hub.toml: {p}");
    }
    let hotkeys = store.hotkeys()?;
    let parse = |s: &str| {
        s.parse::<Combo>()
            .map_err(|e| anyhow::anyhow!("{s:?}: {e}"))
    };
    match command {
        HubCommand::List => {
            println!("hub {}", if hub.on { "on" } else { "off" });
            for m in &hub.mappings {
                let shown = m.combo().map_or(m.combo.clone(), |c| c.friendly());
                let off = if m.enabled { "" } else { " (disabled)" };
                println!("{shown} -> {}{off}", m.preset);
            }
        }
        HubCommand::Add {
            combo,
            preset,
            countdown,
            replace,
            pass_through,
        } => {
            let combo = parse(&combo)?;
            if !store.exists(&preset)? {
                bail!("no preset named {preset:?}");
            }
            let others: Vec<(Combo, String)> = hub
                .mappings
                .iter()
                .filter(|m| m.enabled)
                .filter_map(|m| Some((m.combo().ok()?, m.preset.clone())))
                .collect();
            match check(&combo, &hotkeys, &others) {
                Verdict::Refused(why) => bail!("{} can't be used: {why}", combo.friendly()),
                Verdict::Warn(why) => eprintln!("note: {why}"),
                Verdict::Ok => {}
            }
            let mut m = Mapping::new(&combo.to_string(), &preset);
            if countdown {
                m.countdown = Countdown::Preset;
            }
            if replace {
                m.during_run = DuringRun::Replace;
            }
            m.pass_through = pass_through;
            hub.mappings.push(m);
            store.save_hub(&hub)?;
            println!("{} plays {preset}", combo.friendly());
            if !hub.on {
                println!("the hub is off: `follow-me hub on` turns it on");
            }
        }
        HubCommand::Rm { combo } => {
            let combo = parse(&combo)?;
            let before = hub.mappings.len();
            hub.mappings.retain(|m| m.combo() != Ok(combo));
            if hub.mappings.len() == before {
                bail!("no mapping uses {}", combo.friendly());
            }
            store.save_hub(&hub)?;
        }
        HubCommand::Check => {
            let (_, skipped) = hub.table(&hotkeys, |p| store.exists(p).unwrap_or(false));
            for s in &skipped {
                println!("can't be used: {s}");
            }
            return Ok(skipped.is_empty() && problems.is_empty());
        }
        HubCommand::On | HubCommand::Off => {
            hub.on = matches!(command, HubCommand::On);
            store.save_hub(&hub)?;
        }
    }
    Ok(true)
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

fn start_capture_channel() -> Result<Receiver<CapturedEvent>> {
    let (tx, rx) = mpsc::channel();
    follow_backend::start_capture(tx)
        .context("input capture is needed for hotkeys and the panic stop")?;
    Ok(rx)
}

/// Prints events instead of sending them, with the timing they would have.
struct PrintInjector<'a> {
    clock: &'a VirtualClock,
}

impl Injector for PrintInjector<'_> {
    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        println!(
            "{:>12}us  {}",
            self.clock.now_us(),
            serde_json::to_string(event)?
        );
        Ok(())
    }
    fn home(&mut self) -> Result<()> {
        println!(
            "{:>12}us  move pointer to top-left corner",
            self.clock.now_us()
        );
        Ok(())
    }
    fn supports_absolute(&self) -> bool {
        follow_backend::supports_absolute()
    }
}

fn cmd_play(
    store: &PresetStore,
    name: &str,
    speed: Option<f64>,
    count: Option<u64>,
    duration: Option<String>,
    endless: bool,
    dry_run: bool,
) -> Result<bool> {
    let mut request = request_for(store, name, false)?;
    if let Some(speed) = speed {
        request.plan.speed = speed;
    }
    if count == Some(0) {
        bail!("--count must be at least 1");
    }
    if let Some(count) = count {
        request.plan.repeat = Repeat::Count(count);
    }
    if let Some(d) = duration {
        request.plan.repeat = Repeat::Duration(parse_us(&d).context("--duration")?);
    }

    if endless {
        request.plan.repeat = Repeat::Forever;
        request.plan.max_runtime_us = None;
    }

    if dry_run {
        request.plan.repeat = Repeat::Count(1);
        let clock = VirtualClock::default();
        let report = play(
            &request.recording,
            &request.plan,
            &mut PrintInjector { clock: &clock },
            &clock,
            &Controls::default(),
        )?;
        println!(
            "dry run: {} events over {:.3}s; nothing was sent",
            report.events_sent,
            report.elapsed_us as f64 / 1e6
        );
        return Ok(true);
    }

    // Without capture there's no panic stop (`play_refuses_to_run_without_input_capture`).
    let hotkeys = store.hotkeys()?;
    let rx = start_capture_channel()?;
    println!(
        "playing {name}. Panic stop: {}, pause: {}",
        hotkeys.panic, hotkeys.play_pause
    );
    if let Some(limit) = request.plan.max_runtime_us {
        println!(
            "will stop after {:.0}s at most (safety.max_runtime)",
            limit as f64 / 1e6
        );
    }
    follow_backend::set_capture_mode(follow_backend::CaptureMode::Play, &hotkeys);
    let mut handle = RunHandle::spawn(
        request,
        follow_backend::new_injector,
        follow_backend::lock_state,
    );
    while !handle.is_finished() {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(captured) => {
                if let Some(paused) = handle.on_event(&captured.event, captured.at_us, &hotkeys) {
                    println!("{}", if paused { "paused" } else { "resumed" });
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => handle.stop(StopSignal::Panic),
        }
        if handle.tick(mono_us()) {
            println!("resumed after you stopped");
        }
        if interrupted() {
            handle.stop(StopSignal::Interrupted);
        }
    }
    Ok(log_report(store, name, handle.finish()))
}

fn cmd_record(store: &PresetStore, name: &str, mouse: Option<MouseArg>) -> Result<()> {
    let mut preset = if store.exists(name)? {
        store.load(name)?
    } else {
        Preset::default()
    };
    if let Some(mouse) = mouse {
        preset.mouse_mode = match mouse {
            MouseArg::Relative => MouseMode::Relative,
            MouseArg::Absolute => MouseMode::Absolute,
        };
    }
    let hotkeys = store.hotkeys()?;
    let rx = start_capture_channel()?;
    store.save(name, &preset)?;
    if store.first_record()? {
        println!(
            "WARNING: recordings store every key you press in plain text, including passwords.\n\
             Don't type anything secret while recording, and don't share recordings you haven't checked.\n"
        );
    }
    println!(
        "press {} to start recording {name}, {} to cancel",
        hotkeys.record, hotkeys.panic
    );
    loop {
        if interrupted() {
            println!("cancelled");
            return Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(c) => match hotkeys.action(&c.event) {
                Some(HotkeyAction::Record) => break,
                Some(HotkeyAction::Panic) => {
                    println!("cancelled");
                    return Ok(());
                }
                _ => {}
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("input capture stopped"),
        }
    }
    let mut session =
        RecordSession::start(store, name, &preset, hotkeys, follow_backend::lock_state)?;
    follow_backend::set_capture_mode(follow_backend::CaptureMode::Record, &hotkeys);
    if !session.can_tell_when_locked() {
        println!("{LOCK_UNKNOWN}");
    }
    println!(
        "● REC  press {} to save, {} to cancel",
        hotkeys.record, hotkeys.panic
    );
    loop {
        if interrupted() {
            session.cancel();
            println!("cancelled; any existing recording was kept");
            return Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(c) => match hotkeys.action(&c.event) {
                Some(HotkeyAction::Record) => break,
                Some(HotkeyAction::Panic) => {
                    session.cancel();
                    println!("cancelled; any existing recording was kept");
                    return Ok(());
                }
                _ => session.feed(&c),
            },
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                session.cancel();
                bail!("input capture stopped");
            }
        }
        match session.poll() {
            Ok(false) => {}
            Ok(true) => break,
            Err(e) => {
                session.cancel();
                return Err(e);
            }
        }
    }
    let saved = session.finish()?;
    if saved.cut_short {
        println!("recording {CUT_SHORT}");
    }
    println!("saved {} events to preset {name}", saved.count);
    Ok(())
}

fn cmd_show(store: &PresetStore, name: &str) -> Result<()> {
    let preset = store.load(name)?;
    print!("{}", preset.to_toml()?);
    match store.load_playable(name, &preset) {
        Ok(r) => {
            let count =
                |f: fn(&InputEvent) -> bool| r.events.iter().filter(|e| f(&e.event)).count();
            println!(
                "\n# plays {}: {:.3}s, {} events ({} key, {} button, {} move, {} wheel), made on {}{}",
                if preset.uses_chain() {
                    "a chain"
                } else if preset.uses_script() {
                    "math steps"
                } else {
                    "recording"
                },
                r.duration_us() as f64 / 1e6,
                r.events.len(),
                count(|e| matches!(e, InputEvent::Key { .. })),
                count(|e| matches!(e, InputEvent::Button { .. })),
                count(|e| matches!(e, InputEvent::MoveRel { .. } | InputEvent::MoveAbs { .. })),
                count(|e| matches!(e, InputEvent::Wheel { .. }) && !e.is_end_marker()),
                r.header.os,
                if r.header.homed { ", homed" } else { "" },
            );
        }
        Err(e) => println!("\n# {e:#}"),
    }
    Ok(())
}

fn cmd_edit(store: &PresetStore, name: &str) -> Result<()> {
    store.load(name)?;
    let path = store.dir(name)?.join("preset.toml");
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| {
            if cfg!(windows) {
                "notepad".into()
            } else {
                "nano".into()
            }
        });
    let status = std::process::Command::new(&editor)
        .arg(&path)
        .status()
        .with_context(|| format!("starting {editor}"))?;
    if !status.success() {
        bail!("{editor} exited with {status}");
    }
    store
        .load(name)
        .context("the preset now has an error; run `follow-me edit` again to fix it")?;
    println!("saved");
    Ok(())
}

fn cmd_rm(store: &PresetStore, name: &str, yes: bool) -> Result<()> {
    if !store.exists(name)? {
        bail!("no preset named {name:?}");
    }
    if !yes {
        print!("delete preset {name} and its recording? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !answer.trim().eq_ignore_ascii_case("y") {
            println!("kept");
            return Ok(());
        }
    }
    store.remove(name)?;
    println!("deleted {name}");
    Ok(())
}

fn cmd_trim(
    store: &PresetStore,
    name: &str,
    start: Option<String>,
    end: Option<String>,
) -> Result<()> {
    if start.is_none() && end.is_none() {
        bail!("give --start, --end, or both");
    }
    let preset = store.load(name)?;
    if preset.uses_chain() {
        bail!("{name:?} is a chain, so it doesn't play a recording of its own; trim its parts instead");
    }
    if preset.uses_script() {
        bail!("{name:?} plays math steps rather than its recording, so there's nothing to trim; edit the steps instead");
    }
    let recording = store.load_recording(name, &preset)?;
    let start_us = start.map_or(Ok(0), |s| parse_us(&s)).context("--start")?;
    let end_us = end.map(|s| parse_us(&s)).transpose().context("--end")?;
    if end_us.is_some_and(|e| e <= start_us) {
        bail!("--end must be after --start");
    }
    let duration = recording.duration_us();
    let kept = start_us..end_us.map_or(duration, |end| end.min(duration));
    let join = Join::for_trim(&recording, preset.mouse_mode, preset.speed);
    let edit =
        timeops::trim(&recording, &kept, join).context("the recording was left unchanged")?;
    let trimmed = edit.recording;
    if trimmed == recording {
        println!("nothing to trim: that's the whole recording, so it and its backup were left as they were");
        return Ok(());
    }
    let path = store.recording_path(name, &preset)?;
    std::fs::copy(&path, path.with_extension("jsonl.bak"))?;
    store.save_recording(name, &preset, &trimmed)?;
    if edit.map.lead() > 0 {
        println!(
            "it now begins with {:.3}s of travel from the corner to where it starts",
            edit.map.lead() as f64 / 1e6
        );
    }
    println!(
        "trimmed from {:.3}s to {:.3}s; the previous version is saved as {}",
        recording.duration_us() as f64 / 1e6,
        trimmed.duration_us() as f64 / 1e6,
        path.with_extension("jsonl.bak").display()
    );
    Ok(())
}

fn cmd_chain(store: &PresetStore, name: &str, parts: &[String]) -> Result<()> {
    let mut preset = if store.exists(name)? {
        store.load(name)?
    } else {
        Preset::default()
    };
    preset.chain = parts
        .iter()
        .map(|part| {
            let (preset, count) = match part.split_once(':') {
                Some((preset, count)) => (
                    preset,
                    count
                        .parse()
                        .with_context(|| format!("count in {part:?}"))?,
                ),
                None => (part.as_str(), 1),
            };
            Ok(ChainItem {
                preset: preset.to_string(),
                count,
                gap_ms: 0,
            })
        })
        .collect::<Result<_>>()?;
    preset.validate()?;
    let recording = store.load_playable(name, &preset)?;
    store.save(name, &preset)?;
    println!(
        "{name} plays {} parts, {:.3}s per loop",
        preset.chain.len(),
        recording.duration_us() as f64 / 1e6
    );
    Ok(())
}

fn run_daemon(store: PresetStore, active_preset: Option<String>) -> Result<()> {
    if let Some(name) = &active_preset {
        store.dir(name)?;
    }
    let hotkeys = store.hotkeys()?;
    let rx = start_capture_channel()?;
    let countdown = Duration::from_secs(store.config()?.timers.record_countdown_secs);
    let mut controller = Controller::new(store, hotkeys, rx);
    controller.set_record_countdown(countdown);
    controller.active_preset = active_preset;
    let scheduled = controller.enable_schedules()?;
    for line in &scheduled {
        println!("scheduled: {line}");
    }
    let hub_on = follow_backend::HUB_SUPPORTED
        && controller
            .store()
            .hub()
            .is_ok_and(|(h, _)| h.on && !h.mappings.is_empty());
    if hub_on {
        controller.enable_hub();
        println!("hub on");
    }
    if scheduled.is_empty() && controller.active_preset.is_none() && !hub_on {
        bail!(
            "nothing to do: no preset has a [schedule], the hub is off and no --preset was given"
        );
    }
    println!(
        "daemon running. Panic stop: {}. Restart the daemon to pick up changed schedules.",
        hotkeys.panic
    );
    while !interrupted() {
        controller.poll(Duration::from_millis(100));
        if controller.capture_lost() && !controller.is_busy() {
            bail!("input capture stopped");
        }
    }
    controller.shutdown();
    Ok(())
}

fn cmd_doctor() -> bool {
    let mut ok = true;
    for check in follow_backend::doctor() {
        let tag = match check.status {
            CheckStatus::Ok => "ok  ",
            CheckStatus::Warn => "warn",
            CheckStatus::Fail => {
                ok = false;
                "FAIL"
            }
        };
        println!("[{tag}] {}: {}", check.name, check.detail);
    }
    ok
}

fn run(command: Command) -> Result<bool> {
    follow_backend::init();
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::SeqCst))
        .context("installing the Ctrl-C handler")?;
    let store = follow_app::default_store()?;
    match command {
        Command::Doctor => return Ok(cmd_doctor()),
        Command::Record { preset, mouse } => cmd_record(&store, &preset, mouse)?,
        Command::Play {
            preset,
            speed,
            count,
            duration,
            endless,
            dry_run,
        } => {
            return cmd_play(&store, &preset, speed, count, duration, endless, dry_run);
        }
        Command::List => {
            for name in store.list()? {
                println!("{name}");
            }
        }
        Command::Show { preset } => cmd_show(&store, &preset)?,
        Command::Edit { preset } => cmd_edit(&store, &preset)?,
        Command::Rm { preset, yes } => cmd_rm(&store, &preset, yes)?,
        Command::Export { preset, output } => {
            let data = store.export(&preset)?;
            match output {
                Some(path) => {
                    create_private(&path)?.write_all(data.as_bytes())?;
                    println!("wrote {}", path.display());
                }
                None => println!("{data}"),
            }
        }
        Command::Import { file, name } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("reading {}", file.display()))?;
            println!("imported {}", store.import(&text, name.as_deref())?);
        }
        Command::Trim { preset, start, end } => cmd_trim(&store, &preset, start, end)?,
        Command::Chain { preset, parts } => cmd_chain(&store, &preset, &parts)?,
        Command::Image {
            preset,
            file,
            speed,
            hold,
            at,
        } => {
            let png =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let options = TraceOptions {
                speed,
                press: hold.map(|h| match h {
                    HoldArg::Left => MouseButton::Left,
                    HoldArg::Right => MouseButton::Right,
                }),
                placement: match at {
                    Some((x, y)) => Placement::Screen { x, y },
                    None => Placement::FromCursor,
                },
            };
            let made =
                store.import_image(&preset, &png, &options, follow_backend::supports_absolute())?;
            let recording = store.load_playable(&preset, &made)?;
            println!(
                "{preset} follows the image's lines in {:.2}s",
                recording.duration_us() as f64 / 1e6
            );
        }
        Command::Templates { .. } => unreachable!("handled in main"),
        Command::Hub { command } => return cmd_hub(&store, command),
        Command::Daemon {
            preset,
            install,
            uninstall,
        } => {
            if install {
                if let Some(name) = &preset {
                    store.dir(name)?;
                }
                let exe = std::env::current_exe()?;
                let args: Vec<String> = preset
                    .into_iter()
                    .flat_map(|p| ["--preset".to_string(), p])
                    .collect();
                println!("{}", follow_backend::install_autostart(&exe, &args)?);
            } else if uninstall {
                println!("{}", follow_backend::uninstall_autostart()?);
            } else {
                run_daemon(store, preset)?;
            }
        }
    }
    Ok(true)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // These send and capture nothing, and have exit codes of their own. Without
    // the Ctrl-C handler, Ctrl-C also stops one that's waiting on stdin.
    if let Command::Templates { command } = cli.command {
        return templates::run(command);
    }
    match run(cli.command) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
