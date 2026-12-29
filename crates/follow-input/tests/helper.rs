//! The helper binary itself, in its test mode: no root, no devices. What it
//! would write to the virtual device comes back as `FakeSent`.
#![cfg(target_os = "linux")]

use follow_input::{Hotkeys, Mode, Physical, Reply, Request, BTN_LEFT, FRAME, VERSION};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::Duration;

struct Helper {
    socket: UnixStream,
    child: std::process::Child,
}

impl Helper {
    fn start() -> Helper {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_follow-me-input"))
            .env("FOLLOW_ME_INPUT_FAKE", "1")
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(
                theirs.try_clone().unwrap(),
            )))
            .stdout(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
            .spawn()
            .unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut h = Helper {
            socket: ours,
            child,
        };
        h.send(Request::Hello { version: VERSION });
        assert_eq!(h.next(), Some(Reply::Ready { version: VERSION }));
        h.send(Request::SetHotkeys(Hotkeys {
            record: 67,
            play: 68,
            panic: 88,
            overlay: 66,
        }));
        h
    }

    fn send(&mut self, r: Request) {
        self.socket.write_all(&r.encode()).unwrap();
    }

    fn next(&mut self) -> Option<Reply> {
        let mut bytes = [0u8; FRAME];
        self.socket.read_exact(&mut bytes).ok()?;
        Reply::decode(&bytes)
    }
}

#[test]
fn a_run_sends_what_follow_me_asks_and_says_only_that_a_key_moved() {
    let mut h = Helper::start();
    h.send(Request::SetMode(Mode::Play));
    h.send(Request::Key {
        code: 30,
        down: true,
    });
    assert_eq!(
        h.next(),
        Some(Reply::FakeSent(Physical::Key {
            code: 30,
            down: true
        }))
    );
    h.send(Request::FakePhysical(Physical::Key {
        code: 44,
        down: true,
    }));
    assert_eq!(
        h.next(),
        Some(Reply::Key {
            code: BTN_LEFT,
            down: true
        }),
        "not which key"
    );
    // The panic key lets go of what's held, and nothing more is sent.
    h.send(Request::FakePhysical(Physical::Key {
        code: 88,
        down: true,
    }));
    assert_eq!(
        h.next(),
        Some(Reply::FakeSent(Physical::Key {
            code: 30,
            down: false
        }))
    );
    assert_eq!(h.next(), Some(Reply::Halted));
    assert_eq!(
        h.next(),
        Some(Reply::Key {
            code: 88,
            down: true
        })
    );
    h.send(Request::Motion { dx: 5, dy: 5 });
    h.send(Request::SetMode(Mode::Idle));
    h.send(Request::FakePhysical(Physical::Key {
        code: 68,
        down: true,
    }));
    assert_eq!(
        h.next(),
        Some(Reply::Key {
            code: 68,
            down: true
        }),
        "the motion was never sent"
    );
}

#[test]
fn closing_the_connection_lets_go_and_ends_it() {
    let mut h = Helper::start();
    h.send(Request::SetMode(Mode::Play));
    h.send(Request::Key {
        code: 29,
        down: true,
    });
    assert_eq!(
        h.next(),
        Some(Reply::FakeSent(Physical::Key {
            code: 29,
            down: true
        }))
    );
    h.socket.shutdown(std::net::Shutdown::Write).unwrap();
    assert_eq!(
        h.next(),
        Some(Reply::FakeSent(Physical::Key {
            code: 29,
            down: false
        }))
    );
    assert!(h.child.wait().unwrap().success());
}

#[test]
fn a_bad_frame_ends_it() {
    let mut h = Helper::start();
    h.socket.write_all(&[0xff; FRAME]).unwrap();
    assert_eq!(h.next(), None);
    h.child.wait().unwrap();
}

#[test]
fn it_wont_run_without_pkexec() {
    let out = Command::new(env!("CARGO_BIN_EXE_follow-me-input"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("pkexec"));
}
