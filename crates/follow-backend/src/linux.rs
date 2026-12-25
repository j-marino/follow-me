//! Linux backend using evdev for capture and uinput for injection. Both work
//! below the display server, so the same code serves Wayland and X11.

use crate::{Check, CheckStatus, LockState};
use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventSummary, EventType, KeyCode, RelativeAxisCode};
use follow_core::event::{mono_us, CapturedEvent, InputEvent, MouseButton};
use follow_core::keys::{Key, KEYS};
use follow_core::player::Injector;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Capture skips this device, so playback is never mistaken for the user.
const VIRTUAL_DEVICE_NAME: &str = "follow-me virtual input";
const RESCAN_INTERVAL: Duration = Duration::from_secs(2);
/// Compositors need a moment to adopt a new device; earlier events are lost.
const DEVICE_SETTLE: Duration = Duration::from_millis(800);

pub const SUPPORTS_ABSOLUTE: bool = false;

const BUTTONS: [(KeyCode, MouseButton); 5] = [
    (KeyCode::BTN_LEFT, MouseButton::Left),
    (KeyCode::BTN_RIGHT, MouseButton::Right),
    (KeyCode::BTN_MIDDLE, MouseButton::Middle),
    (KeyCode::BTN_SIDE, MouseButton::Back),
    (KeyCode::BTN_EXTRA, MouseButton::Forward),
];

pub fn init() {}

/// Keyboards and relative pointers. Excludes our own device and things like
/// power buttons, which have keys but none we track.
fn is_input_device(device: &Device) -> bool {
    if device.name() == Some(VIRTUAL_DEVICE_NAME) {
        return false;
    }
    let keys = device.supported_keys();
    let keyboard = keys.is_some_and(|k| k.contains(KeyCode::KEY_A) || k.contains(KeyCode::KEY_F12));
    let mouse = keys.is_some_and(|k| k.contains(KeyCode::BTN_LEFT))
        || device
            .supported_relative_axes()
            .is_some_and(|a| a.contains(RelativeAxisCode::REL_X));
    keyboard || mouse
}

/// Reads one device until it disappears, combining the parts of each hardware
/// report so one motion isn't split into separate X and Y events.
fn read_device(mut device: Device, tx: Sender<CapturedEvent>) {
    let send = |event| {
        tx.send(CapturedEvent {
            at_us: mono_us(),
            event,
        })
        .is_ok()
    };
    let (mut dx, mut dy, mut wheel_x, mut wheel_y) = (0, 0, 0, 0);
    loop {
        let Ok(events) = device.fetch_events() else {
            return;
        };
        for event in events {
            let out = match event.destructure() {
                EventSummary::Key(_, code, value) if value != 2 => {
                    let down = value == 1;
                    if let Some((_, button)) = BUTTONS.iter().find(|(c, _)| *c == code) {
                        Some(InputEvent::Button {
                            button: *button,
                            down,
                        })
                    } else {
                        Key::from_evdev(code.code()).map(|key| InputEvent::Key { key, down })
                    }
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X, v) => {
                    dx += v;
                    None
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_Y, v) => {
                    dy += v;
                    None
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_WHEEL, v) => {
                    wheel_y += v;
                    None
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_HWHEEL, v) => {
                    wheel_x += v;
                    None
                }
                EventSummary::Synchronization(..) => {
                    if (dx, dy) != (0, 0) && !send(InputEvent::MoveRel { dx, dy }) {
                        return;
                    }
                    if (wheel_x, wheel_y) != (0, 0)
                        && !send(InputEvent::Wheel {
                            dx: wheel_x,
                            dy: wheel_y,
                        })
                    {
                        return;
                    }
                    (dx, dy, wheel_x, wheel_y) = (0, 0, 0, 0);
                    None
                }
                _ => None,
            };
            if let Some(event) = out {
                if !send(event) {
                    return;
                }
            }
        }
    }
}

pub fn start_capture(tx: Sender<CapturedEvent>) -> Result<()> {
    let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
    let found = scan(&tx, &open);
    if found == 0 {
        anyhow::bail!(
            "no readable keyboards or mice under /dev/input; run `follow-me doctor` for how to fix this"
        );
    }
    // Rescan so devices plugged in later are picked up.
    thread::spawn(move || loop {
        thread::sleep(RESCAN_INTERVAL);
        scan(&tx, &open);
    });
    Ok(())
}

fn scan(tx: &Sender<CapturedEvent>, open: &Arc<Mutex<HashSet<PathBuf>>>) -> usize {
    let mut started = 0;
    for (path, device) in evdev::enumerate() {
        if !is_input_device(&device) {
            continue;
        }
        if !open.lock().unwrap().insert(path.clone()) {
            continue;
        }
        started += 1;
        let tx = tx.clone();
        let open = Arc::clone(open);
        thread::spawn(move || {
            read_device(device, tx);
            open.lock().unwrap().remove(&path);
        });
    }
    started
}

struct UinputInjector {
    device: VirtualDevice,
}

fn raw(event_type: EventType, code: u16, value: i32) -> evdev::InputEvent {
    evdev::InputEvent::new(event_type.0, code, value)
}

pub fn new_injector() -> Result<Box<dyn Injector>> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for k in KEYS {
        keys.insert(KeyCode::new(k.evdev));
    }
    for (code, _) in BUTTONS {
        keys.insert(code);
    }
    let mut axes = AttributeSet::<RelativeAxisCode>::new();
    for axis in [
        RelativeAxisCode::REL_X,
        RelativeAxisCode::REL_Y,
        RelativeAxisCode::REL_WHEEL,
        RelativeAxisCode::REL_HWHEEL,
    ] {
        axes.insert(axis);
    }
    let device = VirtualDevice::builder()
        .and_then(|b| b.name(VIRTUAL_DEVICE_NAME).with_keys(&keys))
        .and_then(|b| b.with_relative_axes(&axes))
        .and_then(|b| b.build())
        .context(
            "cannot create a virtual input device; run `follow-me doctor` for how to fix this",
        )?;
    thread::sleep(DEVICE_SETTLE);
    Ok(Box::new(UinputInjector { device }))
}

impl Injector for UinputInjector {
    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        let rel = |axis: RelativeAxisCode, v| raw(EventType::RELATIVE, axis.0, v);
        // `emit` appends the sync marker that ends the report.
        let events: Vec<evdev::InputEvent> = match *event {
            InputEvent::Key { key, down } => {
                let info = key
                    .info()
                    .with_context(|| format!("key {key:?} has no Linux code"))?;
                vec![raw(EventType::KEY, info.evdev, down as i32)]
            }
            InputEvent::Button { button, down } => {
                let (code, _) = BUTTONS
                    .iter()
                    .find(|(_, b)| *b == button)
                    .expect("all buttons are mapped");
                vec![raw(EventType::KEY, code.code(), down as i32)]
            }
            InputEvent::MoveRel { dx, dy } => {
                vec![
                    rel(RelativeAxisCode::REL_X, dx),
                    rel(RelativeAxisCode::REL_Y, dy),
                ]
            }
            InputEvent::Wheel { dx, dy } => {
                vec![
                    rel(RelativeAxisCode::REL_HWHEEL, dx),
                    rel(RelativeAxisCode::REL_WHEEL, dy),
                ]
            }
            // Screen positions can't be set through a relative device. The
            // player never sends this here because SUPPORTS_ABSOLUTE is false.
            InputEvent::MoveAbs { .. } => return Ok(()),
        };
        self.device
            .emit(&events)
            .context("writing to the virtual input device")
    }

    fn home(&mut self) -> Result<()> {
        // Far enough to cross any desktop. Sent in steps, since compositors
        // may clamp or drop very large single jumps.
        for _ in 0..60 {
            self.inject(&InputEvent::MoveRel { dx: -400, dy: -400 })?;
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn supports_absolute(&self) -> bool {
        SUPPORTS_ABSOLUTE
    }
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Not every screen locker sets logind's hint (swaylock doesn't by default), so
/// `Unlocked` is only as reliable as the desktop. See the README.
pub fn open_overlay(
    _: (i32, i32),
    _: (i32, i32),
    _: std::sync::Arc<dyn Fn() + Send + Sync>,
) -> Option<Result<Box<dyn crate::NativeOverlay>>> {
    None
}

pub fn virtual_screen() -> Option<(i32, i32, i32, i32)> {
    None
}

pub fn lock_state() -> LockState {
    let session = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            // A systemd user service has no session of its own.
            let uid = command_output("id", &["-u"])?;
            command_output("loginctl", &["show-user", &uid, "-p", "Display", "--value"])
                .filter(|s| !s.is_empty())
        });
    let Some(session) = session else {
        return LockState::Unknown;
    };
    match command_output(
        "loginctl",
        &["show-session", &session, "-p", "LockedHint", "--value"],
    )
    .as_deref()
    {
        Some("yes") => LockState::Locked,
        Some("no") => LockState::Unlocked,
        _ => LockState::Unknown,
    }
}

fn is_wsl(kernel_version: &str) -> bool {
    kernel_version.to_ascii_lowercase().contains("microsoft")
}

pub fn doctor() -> Vec<Check> {
    let mut checks = Vec::new();
    let mut add = |name: &str, status, detail: String| {
        checks.push(Check {
            name: name.into(),
            status,
            detail,
        })
    };

    // WSL has no access to the real keyboard and mouse, so the Linux setup
    // steps below can't help there.
    let kernel = std::fs::read_to_string("/proc/version").unwrap_or_default();
    if is_wsl(&kernel) {
        add(
            "WSL",
            CheckStatus::Fail,
            "WSL can't see your keyboard and mouse, so the other failures here are expected. Build the Windows .exe instead; see \"Using WSL\" in the README".into(),
        );
    }

    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
    add(
        "session",
        CheckStatus::Ok,
        format!("{session}: follow-me works below the display server"),
    );

    const SETUP: &str = "\n    sudo usermod -aG input $USER\n    echo 'KERNEL==\"uinput\", MODE=\"0660\", GROUP=\"input\", OPTIONS+=\"static_node=uinput\"' | sudo tee /etc/udev/rules.d/99-follow-me.rules\n    echo uinput | sudo tee /etc/modules-load.d/follow-me.conf\n    sudo modprobe uinput && sudo udevadm control --reload && sudo udevadm trigger\n  then log out and back in.\n  Note: the input group lets ANY program you run read every keystroke, including passwords.";

    let devices: Vec<(PathBuf, Device)> = evdev::enumerate()
        .filter(|(_, d)| is_input_device(d))
        .collect();
    if devices.is_empty() {
        add(
            "capture",
            CheckStatus::Fail,
            format!("no readable keyboards or mice in /dev/input. To fix:{SETUP}"),
        );
    } else {
        let names: Vec<&str> = devices
            .iter()
            .map(|(_, d)| d.name().unwrap_or("unnamed"))
            .collect();
        add(
            "capture",
            CheckStatus::Ok,
            format!("reading {} devices: {}", names.len(), names.join(", ")),
        );
    }

    match std::fs::OpenOptions::new()
        .write(true)
        .open(Path::new("/dev/uinput"))
    {
        Ok(_) => add("inject", CheckStatus::Ok, "/dev/uinput is writable".into()),
        Err(e) => add(
            "inject",
            CheckStatus::Fail,
            format!("cannot open /dev/uinput ({e}). To fix:{SETUP}"),
        ),
    }

    // Touchpads report absolute positions that the desktop turns into pointer
    // motion, which can't be captured here.
    let touchpads: Vec<String> = evdev::enumerate()
        .filter(|(_, d)| {
            d.supported_keys()
                .is_some_and(|k| k.contains(KeyCode::BTN_TOOL_FINGER))
                && d.supported_absolute_axes().is_some()
        })
        .filter_map(|(_, d)| d.name().map(str::to_string))
        .collect();
    if !touchpads.is_empty() {
        add(
            "touchpad",
            CheckStatus::Warn,
            format!(
                "movement on {} is not recorded; use a mouse when recording pointer motion",
                touchpads.join(", ")
            ),
        );
    }

    match lock_state() {
        LockState::Unknown => add(
            "lock detection",
            CheckStatus::Warn,
            "cannot read the lock state from logind, so scheduled runs will be skipped".into(),
        ),
        state => add(
            "lock detection",
            CheckStatus::Ok,
            format!("{state:?}. Confirm this changes to Locked with your screen locker; not all of them report it"),
        ),
    }
    checks
}

fn unit_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("neither XDG_CONFIG_HOME nor HOME is set")?;
    Ok(base.join("systemd/user/follow-me.service"))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .context("running systemctl")?;
    anyhow::ensure!(
        status.success(),
        "systemctl --user {} failed",
        args.join(" ")
    );
    Ok(())
}

pub fn install_autostart(exe: &Path, args: &[String]) -> Result<String> {
    let path = unit_path()?;
    let mut exec = format!("\"{}\" daemon", exe.display());
    for a in args {
        exec.push_str(&format!(" \"{a}\""));
    }
    let unit = format!(
        "[Unit]\nDescription=follow-me input automation daemon\n\n[Service]\nExecStart={exec}\nRestart=on-failure\n\n[Install]\nWantedBy=default.target\n"
    );
    std::fs::create_dir_all(path.parent().context("unit path has a parent")?)?;
    std::fs::write(&path, unit)?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", "follow-me.service"])?;
    Ok(format!("installed and started {}", path.display()))
}

pub fn uninstall_autostart() -> Result<String> {
    let path = unit_path()?;
    if !path.exists() {
        return Ok("autostart was not installed".into());
    }
    systemctl(&["disable", "--now", "follow-me.service"])?;
    std::fs::remove_file(&path)?;
    systemctl(&["daemon-reload"])?;
    Ok(format!("removed {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_wsl_from_the_kernel_version() {
        assert!(is_wsl(
            "Linux version 5.15.167.4-microsoft-standard-WSL2 (root@x)"
        ));
        assert!(!is_wsl("Linux version 6.18.44-fc-v5701 (gcc)"));
    }

    /// Checks the hand-written key table against the evdev crate's own names.
    #[test]
    fn key_table_matches_evdev_names() {
        let special = [
            ("Enter", "KEY_ENTER"),
            ("Escape", "KEY_ESC"),
            ("Backspace", "KEY_BACKSPACE"),
            ("Tab", "KEY_TAB"),
            ("Space", "KEY_SPACE"),
            ("Minus", "KEY_MINUS"),
            ("Equal", "KEY_EQUAL"),
            ("BracketLeft", "KEY_LEFTBRACE"),
            ("BracketRight", "KEY_RIGHTBRACE"),
            ("Backslash", "KEY_BACKSLASH"),
            ("Semicolon", "KEY_SEMICOLON"),
            ("Quote", "KEY_APOSTROPHE"),
            ("Backquote", "KEY_GRAVE"),
            ("Comma", "KEY_COMMA"),
            ("Period", "KEY_DOT"),
            ("Slash", "KEY_SLASH"),
            ("CapsLock", "KEY_CAPSLOCK"),
            ("PrintScreen", "KEY_SYSRQ"),
            ("ScrollLock", "KEY_SCROLLLOCK"),
            ("Insert", "KEY_INSERT"),
            ("Home", "KEY_HOME"),
            ("PageUp", "KEY_PAGEUP"),
            ("Delete", "KEY_DELETE"),
            ("End", "KEY_END"),
            ("PageDown", "KEY_PAGEDOWN"),
            ("ArrowRight", "KEY_RIGHT"),
            ("ArrowLeft", "KEY_LEFT"),
            ("ArrowDown", "KEY_DOWN"),
            ("ArrowUp", "KEY_UP"),
            ("NumLock", "KEY_NUMLOCK"),
            ("NumpadDivide", "KEY_KPSLASH"),
            ("NumpadMultiply", "KEY_KPASTERISK"),
            ("NumpadSubtract", "KEY_KPMINUS"),
            ("NumpadAdd", "KEY_KPPLUS"),
            ("NumpadEnter", "KEY_KPENTER"),
            ("NumpadDecimal", "KEY_KPDOT"),
            ("IntlBackslash", "KEY_102ND"),
            ("ContextMenu", "KEY_COMPOSE"),
            ("ControlLeft", "KEY_LEFTCTRL"),
            ("ShiftLeft", "KEY_LEFTSHIFT"),
            ("AltLeft", "KEY_LEFTALT"),
            ("MetaLeft", "KEY_LEFTMETA"),
            ("ControlRight", "KEY_RIGHTCTRL"),
            ("ShiftRight", "KEY_RIGHTSHIFT"),
            ("AltRight", "KEY_RIGHTALT"),
            ("MetaRight", "KEY_RIGHTMETA"),
        ];
        for k in KEYS {
            let expected = if let Some((_, e)) = special.iter().find(|(n, _)| *n == k.name) {
                e.to_string()
            } else if let Some(rest) = k.name.strip_prefix("Key").or(k.name.strip_prefix("Digit")) {
                format!("KEY_{rest}")
            } else if let Some(rest) = k.name.strip_prefix("Numpad") {
                format!("KEY_KP{rest}")
            } else {
                format!("KEY_{}", k.name)
            };
            assert_eq!(
                format!("{:?}", KeyCode::new(k.evdev)),
                expected,
                "{}",
                k.name
            );
        }
    }
}
