//! The helper itself. As root it only opens /dev/uinput and makes the virtual
//! device, then it becomes the `follow-me-input` user, whose one extra group is
//! `input`, with no capabilities, `no_new_privs` and no core dumps.

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventSummary, EventType, KeyCode, RelativeAxisCode};
use follow_input::{Gate, Outcome, Physical, Reply, Request, FRAME};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The device follow-me plays through. Capture skips it by its path, not its
/// name, as anything can take a name.
const DEVICE_NAME: &str = "follow-me virtual input";
const RUN_AS: &str = "follow-me-input";
const RESCAN: Duration = Duration::from_secs(2);
/// How often the lock and session are checked, as follow-me does.
const SESSION_CHECK: Duration = Duration::from_millis(20);
/// Keys the virtual device has: every ordinary key, and the five buttons.
const LAST_KEY: u16 = 248;
const BUTTONS: [u16; 5] = [0x110, 0x111, 0x112, 0x113, 0x114];

enum Event {
    Request(Request),
    Physical(Physical),
    Paused(bool),
    Closed,
}

fn fail(message: &str) -> ExitCode {
    eprintln!("follow-me-input: {message}");
    ExitCode::from(1)
}

pub fn run() -> ExitCode {
    // SAFETY: reads the process's own ids.
    let root = unsafe { libc::geteuid() } == 0;
    let fake = std::env::var_os("FOLLOW_ME_INPUT_FAKE").is_some();
    if fake && root {
        return fail("the test mode never runs as root");
    }
    if !fake && !root {
        return fail("it's started by follow-me, through pkexec, and can't be run by itself");
    }
    // SAFETY: 0 and 1 are this process's stdin and stdout, which it owns from here.
    let (mut input, output) = unsafe { (File::from_raw_fd(0), File::from_raw_fd(1)) };
    let output = Arc::new(Mutex::new(output));
    let (tx, rx) = channel::<Event>();

    let mut device = None;
    if !fake {
        let requester: Option<u32> = std::env::var("PKEXEC_UID")
            .ok()
            .and_then(|v| v.parse().ok());
        let made = match make_device() {
            Ok(made) => made,
            Err(e) => return fail(&format!("can't make the virtual device: {e}")),
        };
        let own: HashSet<PathBuf> = made.1;
        if let Err(e) = drop_privileges() {
            return fail(&format!("can't give up root: {e}"));
        }
        device = Some(made.0);
        watch_devices(tx.clone(), own);
        watch_session(tx.clone(), requester);
    }

    // Requests from follow-me. Anything that isn't a whole, valid frame ends it.
    let from_app = tx.clone();
    thread::spawn(move || {
        let mut bytes = [0u8; FRAME];
        loop {
            if input.read_exact(&mut bytes).is_err() {
                break;
            }
            match Request::decode(&bytes) {
                Some(r) => {
                    if from_app.send(Event::Request(r)).is_err() {
                        return;
                    }
                }
                None => break,
            }
        }
        let _ = from_app.send(Event::Closed);
    });

    let started = Instant::now();
    let mut gate = Gate::new();
    let send = |replies: &[Reply]| -> bool {
        let mut out = output.lock().unwrap();
        replies.iter().all(|r| out.write_all(&r.encode()).is_ok()) && out.flush().is_ok()
    };
    let apply = |out: Outcome, device: &mut Option<VirtualDevice>| -> bool {
        for p in &out.writes {
            match device {
                Some(d) => {
                    if write(d, *p).is_err() {
                        return false;
                    }
                }
                None => {
                    if !send(&[Reply::FakeSent(*p)]) {
                        return false;
                    }
                }
            }
        }
        send(&out.replies) && !out.close
    };
    for event in rx {
        let now = started.elapsed().as_micros() as u64;
        let out = match event {
            Event::Request(r) => gate.request(r, now, fake),
            Event::Physical(p) => gate.physical(p),
            Event::Paused(p) => gate.set_paused(p),
            Event::Closed => break,
        };
        if !apply(out, &mut device) {
            break;
        }
    }
    // Whatever's held goes up before it exits.
    let out = gate.request(Request::ReleaseAll, 0, fake);
    apply(out, &mut device);
    ExitCode::SUCCESS
}

fn raw(kind: EventType, code: u16, value: i32) -> evdev::InputEvent {
    evdev::InputEvent::new(kind.0, code, value)
}

fn write(device: &mut VirtualDevice, p: Physical) -> std::io::Result<()> {
    let events = match p {
        Physical::Key { code, down } => {
            // Only what the device was made with.
            if !(code <= LAST_KEY || BUTTONS.contains(&code)) {
                return Ok(());
            }
            vec![raw(EventType::KEY, code, i32::from(down))]
        }
        Physical::Motion { dx, dy } => vec![
            raw(EventType::RELATIVE, RelativeAxisCode::REL_X.0, dx),
            raw(EventType::RELATIVE, RelativeAxisCode::REL_Y.0, dy),
        ],
        Physical::Wheel { dx, dy } => vec![
            raw(EventType::RELATIVE, RelativeAxisCode::REL_HWHEEL.0, dx),
            raw(EventType::RELATIVE, RelativeAxisCode::REL_WHEEL.0, dy),
        ],
    };
    device.emit(&events)
}

/// The virtual device, and the device files it appears as.
fn make_device() -> std::io::Result<(VirtualDevice, HashSet<PathBuf>)> {
    let mut keys = AttributeSet::<KeyCode>::new();
    for code in 1..=LAST_KEY {
        keys.insert(KeyCode::new(code));
    }
    for code in BUTTONS {
        keys.insert(KeyCode::new(code));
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
    let mut device = VirtualDevice::builder()?
        .name(DEVICE_NAME)
        .with_keys(&keys)?
        .with_relative_axes(&axes)?
        .build()?;
    let own = device
        .enumerate_dev_nodes_blocking()?
        .filter_map(Result::ok)
        .collect();
    Ok((device, own))
}

fn drop_privileges() -> Result<(), String> {
    let name = CString::new(RUN_AS).expect("no nul");
    // SAFETY: getpwnam and getgrnam return pointers to static storage, read at once.
    let (uid, gid) = unsafe {
        let pw = libc::getpwnam(name.as_ptr());
        if pw.is_null() {
            return Err(format!(
                "there's no {RUN_AS} user: run the install script again"
            ));
        }
        ((*pw).pw_uid, (*pw).pw_gid)
    };
    let group = CString::new("input").expect("no nul");
    // SAFETY: as above.
    let input = unsafe {
        let gr = libc::getgrnam(group.as_ptr());
        if gr.is_null() {
            return Err("there's no input group".into());
        }
        (*gr).gr_gid
    };
    if uid == 0 {
        return Err(format!("{RUN_AS} mustn't be root"));
    }
    // SAFETY: plain system calls on this process; each result is checked.
    unsafe {
        if libc::setgroups(1, &input) != 0
            || libc::setresgid(gid, gid, gid) != 0
            || libc::setresuid(uid, uid, uid) != 0
            || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) != 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // Root can't be had back.
        if libc::setuid(0) == 0 || libc::geteuid() == 0 {
            return Err("still root".into());
        }
    }
    Ok(())
}

/// Keyboards and relative pointers, not our own device.
fn wanted(device: &Device) -> bool {
    let keys = device.supported_keys();
    let keyboard = keys.is_some_and(|k| k.contains(KeyCode::KEY_A) || k.contains(KeyCode::KEY_F12));
    let mouse = keys.is_some_and(|k| k.contains(KeyCode::BTN_LEFT))
        || device
            .supported_relative_axes()
            .is_some_and(|a| a.contains(RelativeAxisCode::REL_X));
    keyboard || mouse
}

fn watch_devices(tx: Sender<Event>, own: HashSet<PathBuf>) {
    let open: Arc<Mutex<HashSet<PathBuf>>> = Arc::default();
    thread::spawn(move || loop {
        for (path, device) in evdev::enumerate() {
            if own.contains(&path) || !wanted(&device) {
                continue;
            }
            if !open.lock().unwrap().insert(path.clone()) {
                continue;
            }
            let (tx, open) = (tx.clone(), Arc::clone(&open));
            thread::spawn(move || {
                read(device, &tx);
                open.lock().unwrap().remove(&path);
            });
        }
        thread::sleep(RESCAN);
    });
}

/// One device until it goes, with each report's motion as one event.
fn read(mut device: Device, tx: &Sender<Event>) {
    let (mut dx, mut dy, mut wx, mut wy) = (0, 0, 0, 0);
    loop {
        let Ok(events) = device.fetch_events() else {
            return;
        };
        for e in events {
            let out = match e.destructure() {
                EventSummary::Key(_, code, value) if value != 2 => Some(Physical::Key {
                    code: code.code(),
                    down: value == 1,
                }),
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_X, v) => {
                    dx += v;
                    None
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_Y, v) => {
                    dy += v;
                    None
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_WHEEL, v) => {
                    wy += v;
                    None
                }
                EventSummary::RelativeAxis(_, RelativeAxisCode::REL_HWHEEL, v) => {
                    wx += v;
                    None
                }
                EventSummary::Synchronization(..) => {
                    let mut sent = true;
                    if (dx, dy) != (0, 0) {
                        sent &= tx
                            .send(Event::Physical(Physical::Motion { dx, dy }))
                            .is_ok();
                    }
                    if (wx, wy) != (0, 0) {
                        sent &= tx
                            .send(Event::Physical(Physical::Wheel { dx: wx, dy: wy }))
                            .is_ok();
                    }
                    if !sent {
                        return;
                    }
                    (dx, dy, wx, wy) = (0, 0, 0, 0);
                    None
                }
                _ => None,
            };
            if let Some(p) = out {
                if tx.send(Event::Physical(p)).is_err() {
                    return;
                }
            }
        }
    }
}

/// Pauses everything while the requester's session is locked or isn't the
/// active one, so one person's helper never reads the next person's typing.
fn watch_session(tx: Sender<Event>, requester: Option<u32>) {
    thread::spawn(move || {
        let Ok(bus) = zbus::blocking::Connection::system() else {
            eprintln!("follow-me-input: no system bus, so the lock can't be watched");
            return;
        };
        let mut paused = None;
        loop {
            let now = session_paused(&bus, requester);
            if now.is_some() && now != paused {
                paused = now;
                if tx.send(Event::Paused(now == Some(true))).is_err() {
                    return;
                }
            }
            thread::sleep(SESSION_CHECK);
        }
    });
}

/// Whether the session follow-me runs in is locked or in the background.
/// `None` where logind can't say.
fn session_paused(bus: &zbus::blocking::Connection, requester: Option<u32>) -> Option<bool> {
    let manager = zbus::blocking::Proxy::new(
        bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .ok()?;
    // pkexec keeps the requester's login session, so the helper's own process
    // is in it.
    let pid = std::process::id();
    let path: zbus::zvariant::OwnedObjectPath = manager.call("GetSessionByPID", &(pid,)).ok()?;
    let session = zbus::blocking::Proxy::new(
        bus,
        "org.freedesktop.login1",
        path,
        "org.freedesktop.login1.Session",
    )
    .ok()?;
    let active: bool = session.get_property("Active").ok()?;
    let locked: bool = session.get_property("LockedHint").ok()?;
    if let Some(uid) = requester {
        let (owner, _): (u32, zbus::zvariant::OwnedObjectPath) =
            session.get_property("User").ok()?;
        if owner != uid {
            return Some(true);
        }
    }
    Some(!active || locked)
}
