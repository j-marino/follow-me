//! Input through follow-me-input, the helper approved through pkexec when
//! follow-me starts, so your account needn't be in the `input` group.

use anyhow::{bail, Context, Result};
use follow_core::event::{mono_us, CapturedEvent, InputEvent};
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

const INSTALLED: [&str; 2] = [
    "/usr/local/libexec/follow-me-input",
    "/usr/libexec/follow-me-input",
];
pub const POLICY: &str = "/usr/share/polkit-1/actions/org.followme.input.policy";
/// Long enough to read the prompt and type a password.
const APPROVAL: Duration = Duration::from_secs(120);

/// `FOLLOW_ME_INPUT_HELPER` names one to start without pkexec, for tests.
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
    /// What it was last told, so only changes are sent.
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

/// Started and approved the first time it's needed.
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
                Reply::Key { code, down } => crate::linux::key_event(code, down),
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

/// Nothing if the helper isn't running.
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
    // The helper only writes while playing.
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
            InputEvent::Button { button, down } => Request::Key {
                code: crate::linux::button_code(button),
                down,
            },
            InputEvent::MoveRel { dx, dy } => Request::Motion { dx, dy },
            InputEvent::Wheel { dx: 0, dy: 0 } => return Ok(()),
            InputEvent::Wheel { dx, dy } => Request::Wheel { dx, dy },
            InputEvent::MoveAbs { .. } => return Ok(()),
        };
        self.client.send(request)
    }

    fn home(&mut self) -> Result<()> {
        crate::linux::home_relative(self)
    }

    fn supports_absolute(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn tool(name: &str) -> String {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/linux/");
        std::fs::read_to_string(format!("{path}{name}")).unwrap()
    }

    #[test]
    fn the_install_scripts_put_things_where_follow_me_looks() {
        let install = tool("install-input-helper.sh");
        let uninstall = tool("uninstall-input-helper.sh");
        let policy = tool("org.followme.input.policy");
        let helper = INSTALLED[0];
        assert!(
            install.contains(&format!("\"$helper\" {helper}\n")),
            "{helper}"
        );
        assert!(policy.contains(&format!(
            "<annotate key=\"org.freedesktop.policykit.exec.path\">{helper}</annotate>"
        )));
        for path in [helper, POLICY, "/etc/modules-load.d/follow-me-input.conf"] {
            assert!(install.contains(path), "installed: {path}");
            assert!(uninstall.contains(path), "uninstalled: {path}");
        }
        assert!(install.contains("useradd") && uninstall.contains("userdel follow-me-input"));
    }

    /// Never another session's, SSH's or a background service's password.
    #[test]
    fn approval_is_only_at_the_active_desktop_with_your_own_password() {
        let policy = tool("org.followme.input.policy");
        for rule in [
            "<allow_any>no</allow_any>",
            "<allow_inactive>no</allow_inactive>",
            "<allow_active>auth_self</allow_active>",
        ] {
            assert!(policy.contains(rule), "{rule}");
        }
    }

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

        c._child.lock().unwrap().kill().unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).err(),
            Some(std::sync::mpsc::RecvTimeoutError::Disconnected),
            "when the helper goes, capture stops, so nothing can run"
        );
        assert!(!is_running());
    }
}
