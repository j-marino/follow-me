//! Input through follow-me-input, the helper that's approved when follow-me
//! starts, so that your account needn't be in the `input` group. See
//! LINUX_INPUT_PLAN.md.

use anyhow::{bail, Context, Result};
use follow_core::event::{mono_us, CapturedEvent, InputEvent, MouseButton};
use follow_core::hotkey::Hotkeys;
use follow_core::keys::Key;
use follow_core::player::Injector;
use follow_input::{Mode, Reply, Request, FRAME, VERSION};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Where the install script puts it.
const INSTALLED: [&str; 2] = [
    "/usr/local/libexec/follow-me-input",
    "/usr/libexec/follow-me-input",
];
/// Long enough to read the prompt and type a password.
const APPROVAL: Duration = Duration::from_secs(120);

const BUTTONS: [(u16, MouseButton); 5] = [
    (0x110, MouseButton::Left),
    (0x111, MouseButton::Right),
    (0x112, MouseButton::Middle),
    (0x113, MouseButton::Back),
    (0x114, MouseButton::Forward),
];

/// The helper's path, if it's installed. `FOLLOW_ME_INPUT_HELPER` names one to
/// start directly instead of through pkexec, for tests.
pub fn installed() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FOLLOW_ME_INPUT_HELPER") {
        return Some(PathBuf::from(path));
    }
    INSTALLED.iter().map(PathBuf::from).find(|p| p.exists())
}

struct Client {
    writer: Mutex<UnixStream>,
    listeners: Mutex<Vec<Sender<CapturedEvent>>>,
    alive: AtomicBool,
    /// What it was last told, so a change is only sent once.
    mode: Mutex<(Mode, Option<follow_input::Hotkeys>)>,
    _child: Mutex<Child>,
}

static CLIENT: Mutex<Option<Arc<Client>>> = Mutex::new(None);

impl Client {
    fn send(&self, request: Request) -> Result<()> {
        self.writer
            .lock()
            .unwrap()
            .write_all(&request.encode())
            .context("the input helper has stopped")
    }

    fn set_mode(&self, mode: Mode, hotkeys: Option<follow_input::Hotkeys>) -> Result<()> {
        let mut now = self.mode.lock().unwrap();
        if let Some(h) = hotkeys.filter(|h| Some(*h) != now.1) {
            self.send(Request::SetHotkeys(h))?;
            now.1 = Some(h);
        }
        if mode != now.0 {
            self.send(Request::SetMode(mode))?;
            now.0 = mode;
        }
        Ok(())
    }
}

/// The helper, started and approved the first time it's needed.
fn client() -> Result<Arc<Client>> {
    let mut slot = CLIENT.lock().unwrap();
    if let Some(c) = slot.as_ref().filter(|c| c.alive.load(Ordering::SeqCst)) {
        return Ok(Arc::clone(c));
    }
    let path = installed()
        .context("the input helper isn't installed; run `follow-me doctor` for how to set it up")?;
    let (ours, theirs) = UnixStream::pair()?;
    let direct = std::env::var_os("FOLLOW_ME_INPUT_HELPER").is_some();
    let mut command = if direct {
        Command::new(&path)
    } else {
        let mut c = Command::new("pkexec");
        c.arg(&path);
        c
    };
    let child = command
        .stdin(Stdio::from(OwnedFd::from(theirs.try_clone()?)))
        .stdout(Stdio::from(OwnedFd::from(theirs)))
        .spawn()
        .context("can't start pkexec, which asks for approval; is polkit installed?")?;
    let mut reader = ours.try_clone()?;
    let writer = ours;
    writer.set_write_timeout(Some(Duration::from_secs(2)))?;
    reader.set_read_timeout(Some(APPROVAL))?;
    let client = Arc::new(Client {
        writer: Mutex::new(writer),
        listeners: Mutex::default(),
        alive: AtomicBool::new(true),
        mode: Mutex::new((Mode::Idle, None)),
        _child: Mutex::new(child),
    });
    client.send(Request::Hello { version: VERSION })?;
    let mut bytes = [0u8; FRAME];
    match reader.read_exact(&mut bytes).ok().and_then(|()| Reply::decode(&bytes)) {
        Some(Reply::Ready { version }) if version == VERSION => {}
        _ => bail!(
            "input wasn't approved, or the helper didn't start: keyboard and mouse input needs your password once each time follow-me starts"
        ),
    }
    reader.set_read_timeout(None)?;
    let listening = Arc::clone(&client);
    thread::spawn(move || {
        let mut bytes = [0u8; FRAME];
        while reader.read_exact(&mut bytes).is_ok() {
            let Some(reply) = Reply::decode(&bytes) else {
                break;
            };
            let event = match reply {
                Reply::Key { code, down } => match BUTTONS.iter().find(|(c, _)| *c == code) {
                    Some((_, button)) => Some(InputEvent::Button {
                        button: *button,
                        down,
                    }),
                    None => Key::from_evdev(code).map(|key| InputEvent::Key { key, down }),
                },
                Reply::Motion { dx, dy } => Some(InputEvent::MoveRel { dx, dy }),
                Reply::Wheel { dx, dy } => Some(InputEvent::Wheel { dx, dy }),
                _ => None,
            };
            if let Some(event) = event {
                let captured = CapturedEvent::new(mono_us(), event);
                listening
                    .listeners
                    .lock()
                    .unwrap()
                    .retain(|tx| tx.send(captured).is_ok());
            }
        }
        // Gone: whoever was listening sees capture stop, so nothing can run.
        listening.alive.store(false, Ordering::SeqCst);
        listening.listeners.lock().unwrap().clear();
    });
    *slot = Some(Arc::clone(&client));
    Ok(client)
}

pub fn start_capture(tx: Sender<CapturedEvent>) -> Result<()> {
    let c = client()?;
    c.listeners.lock().unwrap().push(tx);
    Ok(())
}

fn codes(hotkeys: &Hotkeys) -> follow_input::Hotkeys {
    let code = |k: Key| k.info().map_or(0, |i| i.evdev);
    follow_input::Hotkeys {
        record: code(hotkeys.record),
        play: code(hotkeys.play_pause),
        panic: code(hotkeys.panic),
        overlay: code(hotkeys.overlay),
    }
}

/// Tells a running helper what follow-me needs to see. Nothing if there's none.
pub fn set_mode(mode: crate::CaptureMode, hotkeys: &Hotkeys) {
    let running = CLIENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|c| c.alive.load(Ordering::SeqCst))
        .cloned();
    if let Some(c) = running {
        let mode = match mode {
            crate::CaptureMode::Idle => Mode::Idle,
            crate::CaptureMode::ChooseKey => Mode::ChooseKey,
            crate::CaptureMode::Record => Mode::Record,
            crate::CaptureMode::Play => Mode::Play,
        };
        let _ = c.set_mode(mode, Some(codes(hotkeys)));
    }
}

pub fn is_running() -> bool {
    CLIENT
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|c| c.alive.load(Ordering::SeqCst))
}

struct HelperInjector {
    client: Arc<Client>,
}

pub fn new_injector() -> Result<Box<dyn Injector>> {
    let client = client()?;
    // An injector exists to play; the helper only sends while playing. The
    // device is already there, so unlike uinput there's nothing to wait for.
    let hotkeys = client.mode.lock().unwrap().1;
    client.set_mode(Mode::Play, hotkeys)?;
    Ok(Box::new(HelperInjector { client }))
}

impl Injector for HelperInjector {
    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        let request = match *event {
            InputEvent::Key { key, down } => {
                let info = key
                    .info()
                    .with_context(|| format!("key {key:?} has no Linux code"))?;
                Request::Key {
                    code: info.evdev,
                    down,
                }
            }
            InputEvent::Button { button, down } => {
                let (code, _) = BUTTONS
                    .iter()
                    .find(|(_, b)| *b == button)
                    .expect("all buttons are mapped");
                Request::Key { code: *code, down }
            }
            InputEvent::MoveRel { dx, dy } => Request::Motion { dx, dy },
            InputEvent::Wheel { dx: 0, dy: 0 } => return Ok(()),
            InputEvent::Wheel { dx, dy } => Request::Wheel { dx, dy },
            InputEvent::MoveAbs { .. } => return Ok(()),
        };
        self.client.send(request)
    }

    fn home(&mut self) -> Result<()> {
        for _ in 0..60 {
            self.inject(&InputEvent::MoveRel { dx: -400, dy: -400 })?;
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_millis(50));
        Ok(())
    }

    fn supports_absolute(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    /// Everything here shares one helper, so it's one test.
    #[test]
    fn capture_and_playback_go_through_the_helper() {
        let helper = std::env::var_os("CARGO_BIN_EXE_follow-me-input")
            .map(PathBuf::from)
            .or_else(|| {
                // Built next to the test binary by `cargo test --workspace`.
                let mut p = std::env::current_exe().ok()?;
                p.pop();
                p.pop();
                p.push("follow-me-input");
                p.exists().then_some(p)
            });
        let Some(helper) = helper else {
            eprintln!("follow-me-input isn't built; skipping");
            return;
        };
        // SAFETY: only this test reads these, before anything starts threads
        // that read the environment.
        unsafe {
            std::env::set_var("FOLLOW_ME_INPUT_HELPER", &helper);
            std::env::set_var("FOLLOW_ME_INPUT_FAKE", "1");
        }
        let (tx, rx) = channel();
        start_capture(tx).unwrap();
        let hotkeys = Hotkeys::default();
        set_mode(crate::CaptureMode::Idle, &hotkeys);
        let mut injector = new_injector().unwrap();
        injector
            .inject(&InputEvent::Key {
                key: Key::from_name("KeyW").unwrap(),
                down: true,
            })
            .unwrap();
        // In test mode what would be written comes back, and isn't capture.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        let c = client().unwrap();
        c.send(Request::FakePhysical(follow_input::Physical::Key {
            code: hotkeys.panic.info().unwrap().evdev,
            down: true,
        }))
        .unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            got.event,
            InputEvent::Key {
                key: hotkeys.panic,
                down: true
            }
        );
    }
}
