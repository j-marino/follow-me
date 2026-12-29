//! Linux backend using evdev for capture and uinput for injection. Both work
//! below the display server, so the same code serves Wayland and X11.

use crate::{Check, CheckStatus, LockState};
use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventSummary, EventType, KeyCode, RelativeAxisCode};
use follow_core::event::{mono_us, CapturedEvent, InputEvent, MouseButton};
use follow_core::keys::{Key, KEYS};
use follow_core::player::Injector;
use follow_core::screens::Area;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use x11rb::connection::Connection as _;
use x11rb::protocol::randr;
use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

/// Capture skips the device playback writes to, so it's never mistaken for the user.
const VIRTUAL_DEVICE_NAME: &str = follow_input::DEVICE_NAME;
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

/// A key or button by its Linux code.
pub(crate) fn key_event(code: u16, down: bool) -> Option<InputEvent> {
    match BUTTONS.iter().find(|(c, _)| c.code() == code) {
        Some(&(_, button)) => Some(InputEvent::Button { button, down }),
        None => Key::from_evdev(code).map(|key| InputEvent::Key { key, down }),
    }
}

pub(crate) fn button_code(button: MouseButton) -> u16 {
    let (code, _) = BUTTONS
        .iter()
        .find(|(_, b)| *b == button)
        .expect("all buttons are mapped");
    code.code()
}

/// To the top-left corner, far enough to cross any desktop, in steps, since
/// compositors may clamp or drop very large single jumps.
pub(crate) fn home_relative(injector: &mut dyn Injector) -> Result<()> {
    for _ in 0..60 {
        injector.inject(&InputEvent::MoveRel { dx: -400, dy: -400 })?;
        thread::sleep(Duration::from_millis(2));
    }
    thread::sleep(Duration::from_millis(50));
    Ok(())
}

/// Keyboards and relative pointers, not power buttons or our own device.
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

/// Each report's X and Y go as one motion.
fn read_device(mut device: Device, tx: Sender<CapturedEvent>) {
    let send = |event| tx.send(CapturedEvent::new(mono_us(), event)).is_ok();
    let (mut dx, mut dy, mut wheel_x, mut wheel_y) = (0, 0, 0, 0);
    loop {
        let Ok(events) = device.fetch_events() else {
            return;
        };
        for event in events {
            let out = match event.destructure() {
                EventSummary::Key(_, code, value) if value != 2 => {
                    key_event(code.code(), value == 1)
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Helper,
    Direct,
}

/// Not direct just because a user can read a device or two, such as a gamepad:
/// that would silently miss the keyboard and mouse, and skip the helper's rules.
fn route(helper_installed: bool, root: bool) -> Route {
    if helper_installed && !root {
        Route::Helper
    } else {
        Route::Direct
    }
}

fn is_root() -> bool {
    // /proc/self belongs to the effective user.
    std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}

fn current_route() -> Route {
    route(crate::linux_helper::installed().is_some(), is_root())
}

pub fn start_capture(tx: Sender<CapturedEvent>) -> Result<()> {
    if current_route() == Route::Helper {
        return crate::linux_helper::start_capture(tx);
    }
    let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
    if scan(&tx, &open) == 0 {
        anyhow::bail!(
            "no readable keyboards or mice under /dev/input; run `follow-me doctor` for how to fix this"
        );
    }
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
    if crate::linux_helper::is_running() || current_route() == Route::Helper {
        return crate::linux_helper::new_injector();
    }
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
                vec![raw(EventType::KEY, button_code(button), down as i32)]
            }
            InputEvent::MoveRel { dx, dy } => {
                vec![
                    rel(RelativeAxisCode::REL_X, dx),
                    rel(RelativeAxisCode::REL_Y, dy),
                ]
            }
            // Only marks where a script ends.
            InputEvent::Wheel { dx: 0, dy: 0 } => return Ok(()),
            InputEvent::Wheel { dx, dy } => {
                vec![
                    rel(RelativeAxisCode::REL_HWHEEL, dx),
                    rel(RelativeAxisCode::REL_WHEEL, dy),
                ]
            }
            // Not sent here: SUPPORTS_ABSOLUTE is false.
            InputEvent::MoveAbs { .. } => return Ok(()),
        };
        self.device
            .emit(&events)
            .context("writing to the virtual input device")
    }

    fn home(&mut self) -> Result<()> {
        home_relative(self)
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

/// From RandR. Not through XWayland, whose positions and sizes aren't the real ones.
pub fn monitors() -> Vec<Area> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if set("WAYLAND_DISPLAY") || !set("DISPLAY") {
        return Vec::new();
    }
    x11_monitors().unwrap_or_default()
}

fn x11_monitors() -> Result<Vec<Area>> {
    let (x11, screen) = x11rb::connect(None)?;
    let root = x11.setup().roots.get(screen).context("no X screen")?.root;
    let mut monitors = randr::get_monitors(&x11, root, true)?.reply()?.monitors;
    monitors.sort_by_key(|m| (!m.primary, m.x, m.y));
    Ok(monitors
        .iter()
        .filter(|m| m.width > 0 && m.height > 0)
        .map(|m| Area::new(m.x.into(), m.y.into(), m.width.into(), m.height.into()))
        .collect())
}

/// Not every screen locker sets logind's hint (swaylock doesn't by default), so
/// `Unlocked` is only as reliable as the desktop. See the README.
pub fn lock_state() -> LockState {
    static LOGIND: Mutex<Option<Logind>> = Mutex::new(None);
    let mut logind = LOGIND.lock().unwrap_or_else(|e| e.into_inner());
    if logind.is_none() {
        *logind = Logind::connect().ok();
    }
    let Some(asked) = logind.as_mut().map(Logind::ask) else {
        return LockState::Unknown;
    };
    asked.unwrap_or_else(|_| {
        // The bus, logind or the session may have gone, so start again next time.
        *logind = None;
        LockState::Unknown
    })
}

const LOGIN1: &str = "org.freedesktop.login1";
const LOGIND_TIMEOUT: Duration = Duration::from_secs(1);

/// A connection that's kept, as the lock is checked 50 times a second.
struct Logind {
    bus: Connection,
    session: OwnedObjectPath,
}

impl Logind {
    fn connect() -> Result<Self> {
        let bus = zbus::blocking::connection::Builder::system()?
            .method_timeout(LOGIND_TIMEOUT)
            .build()?;
        let own = std::env::var("XDG_SESSION_ID")
            .ok()
            .filter(|id| !id.is_empty());
        let session = match own {
            Some(id) => bus
                .call_method(
                    Some(LOGIN1),
                    "/org/freedesktop/login1",
                    Some("org.freedesktop.login1.Manager"),
                    "GetSession",
                    &(id,),
                )?
                .body()
                .deserialize()?,
            // A systemd user service has no session of its own.
            None => desktop_session(&bus)?,
        };
        Ok(Logind { bus, session })
    }

    fn ask(&mut self) -> Result<LockState> {
        let mut state = session_state(&self.bus, &self.session)?;
        // A terminal such as tmux can carry an older session than the desktop's.
        if state.active == Some(false) {
            if let Ok(desktop) = desktop_session(&self.bus) {
                if desktop != self.session {
                    state = session_state(&self.bus, &desktop)?;
                    self.session = desktop;
                }
            }
        }
        Ok(state.lock_state())
    }
}

fn properties(
    bus: &Connection,
    path: &OwnedObjectPath,
    interface: &str,
) -> Result<HashMap<String, OwnedValue>> {
    Ok(bus
        .call_method(
            Some(LOGIN1),
            path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "GetAll",
            &(interface,),
        )?
        .body()
        .deserialize()?)
}

fn desktop_session(bus: &Connection) -> Result<OwnedObjectPath> {
    let uid = std::fs::metadata("/proc/self")?.uid();
    let user: OwnedObjectPath = bus
        .call_method(
            Some(LOGIN1),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetUser",
            &(uid,),
        )?
        .body()
        .deserialize()?;
    let display = properties(bus, &user, "org.freedesktop.login1.User")?
        .remove("Display")
        .context("logind names no desktop session")?;
    let (id, path): (String, OwnedObjectPath) = display.try_into()?;
    anyhow::ensure!(!id.is_empty(), "this user has no desktop session");
    Ok(path)
}

fn session_state(bus: &Connection, session: &OwnedObjectPath) -> Result<SessionState> {
    let all = properties(bus, session, "org.freedesktop.login1.Session")?;
    let flag = |name: &str| all.get(name).and_then(|value| bool::try_from(value).ok());
    Ok(SessionState {
        locked: flag("LockedHint"),
        active: flag("Active"),
    })
}

#[derive(Clone, Copy)]
struct SessionState {
    locked: Option<bool>,
    active: Option<bool>,
}

impl SessionState {
    fn lock_state(self) -> LockState {
        match (self.locked, self.active) {
            (Some(true), _) | (_, Some(false)) => LockState::Locked,
            (Some(false), _) => LockState::Unlocked,
            (None, _) => LockState::Unknown,
        }
    }
}

const HELPER_SETUP: &str = "install the input helper, which asks for your password when follow-me starts:\n  cargo build --release && sudo tools/linux/install-input-helper.sh";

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

    let kernel = std::fs::read_to_string("/proc/version").unwrap_or_default();
    if is_wsl(&kernel) {
        add(
            "WSL",
            CheckStatus::Fail,
            "WSL can't see your keyboard and mouse, so the other failures here are expected. Use the Windows version instead; see \"Install\" in the README, or \"Building for Windows from Linux or WSL\" in DEVELOPMENT.md".into(),
        );
    }

    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into());
    add(
        "session",
        CheckStatus::Ok,
        format!("{session}: follow-me works below the display server"),
    );

    let helper = crate::linux_helper::installed();
    if let Some(path) = &helper {
        add(
            "input helper",
            CheckStatus::Ok,
            format!(
                "{}: follow-me asks for your password once each time it starts",
                path.display()
            ),
        );
        let policy = Path::new(crate::linux_helper::POLICY).exists();
        add(
            "approval",
            if policy {
                CheckStatus::Ok
            } else {
                CheckStatus::Fail
            },
            if policy {
                "the polkit policy is installed".into()
            } else {
                "the polkit policy is missing: run the install script again".into()
            },
        );
        let pkexec = command_output("sh", &["-c", "command -v pkexec"])
            .is_some_and(|o| !o.trim().is_empty());
        if !pkexec {
            add(
                "approval",
                CheckStatus::Fail,
                "pkexec isn't installed: install polkit".into(),
            );
        }
        let agent = command_output("sh", &["-c", "ps -eo args | grep -i 'polkit.*agent\\|polkit-kde\\|polkit-gnome\\|lxpolkit\\|polkit-mate' | grep -v grep"])
            .is_some_and(|o| !o.trim().is_empty());
        add(
            "password prompt",
            if agent {
                CheckStatus::Ok
            } else {
                CheckStatus::Warn
            },
            if agent {
                "a polkit agent is running to ask for it".into()
            } else {
                "no polkit agent seems to be running, so nothing can ask for your password. KDE and GNOME start one; on Sway or Hyprland, start one such as polkit-kde-agent or lxpolkit".into()
            },
        );
    }

    let root = is_root();
    if root {
        add(
            "sudo",
            CheckStatus::Warn,
            if helper.is_some() {
                "running as root, so follow-me reads and writes devices itself, without the input helper's checks. Run it as yourself: it asks for your password instead".into()
            } else {
                "running as root. Install the input helper so follow-me can run as yourself".into()
            },
        );
    }
    let through_helper = route(helper.is_some(), root) == Route::Helper;
    let devices: Vec<(PathBuf, Device)> = if through_helper {
        Vec::new()
    } else {
        evdev::enumerate()
            .filter(|(_, d)| is_input_device(d))
            .collect()
    };
    if through_helper {
        add(
            "capture",
            CheckStatus::Ok,
            if crate::linux_helper::is_running() {
                "through the input helper, from every keyboard and mouse".into()
            } else {
                "through the input helper, from every keyboard and mouse, once approved".into()
            },
        );
    } else if devices.is_empty() {
        add(
            "capture",
            CheckStatus::Fail,
            format!("no readable keyboards or mice in /dev/input. To fix, {HELPER_SETUP}"),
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

    let explained = devices.is_empty();
    if through_helper {
        add(
            "inject",
            CheckStatus::Ok,
            "through the input helper, once approved".into(),
        );
    } else {
        match std::fs::OpenOptions::new().write(true).open("/dev/uinput") {
            Ok(_) => add("inject", CheckStatus::Ok, "/dev/uinput is writable".into()),
            Err(e) => add(
                "inject",
                CheckStatus::Fail,
                if helper.is_some() {
                    format!("cannot open /dev/uinput ({e}). Run follow-me as yourself, without sudo, and the input helper does this")
                } else if explained {
                    format!("cannot open /dev/uinput ({e}). The setup above fixes this too.")
                } else {
                    format!("cannot open /dev/uinput ({e}). To fix, {HELPER_SETUP}")
                },
            ),
        }
    }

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
            "cannot read the lock state from logind, so scheduled runs will be skipped, and recording can't stop when the screen locks".into(),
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

fn systemd_unit(exe: &Path, args: &[String]) -> String {
    let mut exec = systemd_quoted(&exe.display().to_string(), false);
    exec.push_str(" daemon");
    for a in args {
        exec.push(' ');
        exec.push_str(&systemd_quoted(a, true));
    }
    format!(
        "[Unit]\nDescription=follow-me input automation daemon\n\n[Service]\nExecStart={exec}\nRestart=on-failure\n\n[Install]\nWantedBy=default.target\n",
    )
}

/// One `ExecStart` word that systemd reads back as `arg`. systemd doesn't
/// expand `$` in the program's path, hence `dollars`.
fn systemd_quoted(arg: &str, dollars: bool) -> String {
    let mut word = String::with_capacity(arg.len() + 2);
    word.push('"');
    for c in arg.chars() {
        match c {
            '\\' => word.push_str("\\\\"),
            '"' => word.push_str("\\\""),
            '\n' => word.push_str("\\n"),
            '%' => word.push_str("%%"),
            '$' if dollars => word.push_str("$$"),
            c => word.push(c),
        }
    }
    word.push('"');
    word
}

pub fn install_autostart(exe: &Path, args: &[String]) -> Result<String> {
    let path = unit_path()?;
    std::fs::create_dir_all(path.parent().context("unit path has a parent")?)?;
    follow_core::templates::replace_file(&path, systemd_unit(exe, args).as_bytes())?;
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
    fn the_helper_reads_every_device_unless_follow_me_is_root() {
        assert_eq!(route(true, false), Route::Helper);
        // Root can read everything itself, and pkexec from root would leave
        // the helper unsure whose session it's in.
        assert_eq!(route(true, true), Route::Direct);
        assert_eq!(route(false, false), Route::Direct);
        assert_eq!(route(false, true), Route::Direct);
    }

    #[test]
    fn the_service_runs_the_daemon_with_each_argument_quoted() {
        let unit = systemd_unit(
            Path::new("/home/jo/my bin/follow-me"),
            &["--preset".into(), "my game".into()],
        );
        assert!(
            unit.contains(
                "\nExecStart=\"/home/jo/my bin/follow-me\" daemon \"--preset\" \"my game\"\n"
            ),
            "{unit}"
        );
        assert!(unit.contains("\nWantedBy=default.target\n"), "{unit}");
    }

    #[test]
    fn awkward_service_arguments_are_escaped() {
        let unit = systemd_unit(
            Path::new("/home/jo/50% $off/follow-me"),
            &[
                r#"say "hi""#.into(),
                r"C:\dir\".into(),
                "100% $HOME ${X}".into(),
                "two\nlines".into(),
                String::new(),
            ],
        );
        let exec = unit
            .lines()
            .find_map(|l| l.strip_prefix("ExecStart="))
            .unwrap();
        assert_eq!(
            exec,
            r#""/home/jo/50%% $off/follow-me" daemon "say \"hi\"" "C:\\dir\\" "100%% $$HOME $${X}" "two\nlines" """#
        );
    }

    #[test]
    fn buttons_and_keys_come_from_their_linux_codes() {
        for (code, button) in BUTTONS {
            assert_eq!(button_code(button), code.code());
            assert_eq!(
                key_event(code.code(), true),
                Some(InputEvent::Button { button, down: true })
            );
        }
        assert_eq!(
            key_event(KeyCode::KEY_A.code(), false),
            Some(InputEvent::Key {
                key: Key::from_name("KeyA").unwrap(),
                down: false
            })
        );
        assert_eq!(key_event(KeyCode::KEY_POWER.code(), true), None);
    }

    #[test]
    fn detects_wsl_from_the_kernel_version() {
        assert!(is_wsl(
            "Linux version 5.15.167.4-microsoft-standard-WSL2 (root@x)"
        ));
        assert!(!is_wsl("Linux version 6.18.44-fc-v5701 (gcc)"));
    }

    #[test]
    fn switched_away_counts_as_locked() {
        for (locked, active, expected) in [
            (Some(false), Some(true), LockState::Unlocked),
            (Some(true), Some(true), LockState::Locked),
            (Some(false), Some(false), LockState::Locked),
            (Some(false), None, LockState::Unlocked),
            (None, None, LockState::Unknown),
        ] {
            let state = SessionState { locked, active };
            assert_eq!(state.lock_state(), expected, "{locked:?} {active:?}");
        }
    }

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
