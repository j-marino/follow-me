//! What follow-me and its input helper say to each other, and the rules the
//! helper keeps whatever follow-me asks. The helper is the only part that can
//! read or write input devices, so these rules hold even if follow-me hangs or
//! has a bug.
//!
//! Messages are fixed-size frames, so there's nothing to parse that could be
//! long, nested or partial. Anything unexpected closes the connection.

use std::collections::BTreeSet;

pub const VERSION: u8 = 1;
pub const FRAME: usize = 16;

/// The Linux code for the left mouse button, which stands in for any key or
/// button while a script plays, so what you type isn't passed on.
pub const BTN_LEFT: u16 = 0x110;

/// What follow-me needs to see, which is all the helper passes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The four hotkeys only.
    Idle,
    /// The next key pressed, for choosing a hotkey, then back to idle.
    ChooseKey,
    /// Everything.
    Record,
    /// The hotkeys, that a key or button went down or up without which, the
    /// wheel, and motion: what stopping on your input and reversal need.
    Play,
}

impl Mode {
    fn code(self) -> i32 {
        match self {
            Mode::Idle => 0,
            Mode::ChooseKey => 1,
            Mode::Record => 2,
            Mode::Play => 3,
        }
    }

    fn from_code(code: i32) -> Option<Mode> {
        Some(match code {
            0 => Mode::Idle,
            1 => Mode::ChooseKey,
            2 => Mode::Record,
            3 => Mode::Play,
            _ => return None,
        })
    }
}

/// The hotkeys, as Linux key codes. The panic key is the one the helper acts
/// on itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hotkeys {
    pub record: u16,
    pub play: u16,
    pub panic: u16,
    pub overlay: u16,
}

impl Hotkeys {
    fn contains(&self, code: u16) -> bool {
        code != 0 && [self.record, self.play, self.panic, self.overlay].contains(&code)
    }
}

/// From follow-me to the helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Hello {
        version: u8,
    },
    SetMode(Mode),
    SetHotkeys(Hotkeys),
    Key {
        code: u16,
        down: bool,
    },
    Motion {
        dx: i32,
        dy: i32,
    },
    Wheel {
        dx: i32,
        dy: i32,
    },
    ReleaseAll,
    /// Only honoured by a helper started for tests, without root: input as if
    /// from a device.
    FakePhysical(Physical),
}

/// From the helper to follow-me.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Ready {
        version: u8,
    },
    Key {
        code: u16,
        down: bool,
    },
    Motion {
        dx: i32,
        dy: i32,
    },
    Wheel {
        dx: i32,
        dy: i32,
    },
    /// The panic key was pressed: nothing is sent until a new run begins.
    Halted,
    /// The screen locked, or the session stopped being the active one.
    Paused(bool),
    /// A helper started for tests says what it would have sent to the device.
    FakeSent(Physical),
}

/// Input as a device gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Physical {
    Key { code: u16, down: bool },
    Motion { dx: i32, dy: i32 },
    Wheel { dx: i32, dy: i32 },
}

fn frame(kind: u8, a: i32, b: i32, c: i32) -> [u8; FRAME] {
    let mut out = [0u8; FRAME];
    out[0] = VERSION;
    out[1] = kind;
    out[4..8].copy_from_slice(&a.to_le_bytes());
    out[8..12].copy_from_slice(&b.to_le_bytes());
    out[12..16].copy_from_slice(&c.to_le_bytes());
    out
}

fn fields(bytes: &[u8; FRAME]) -> Option<(u8, i32, i32, i32)> {
    if bytes[0] != VERSION || bytes[2] != 0 || bytes[3] != 0 {
        return None;
    }
    let int = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
    Some((bytes[1], int(4), int(8), int(12)))
}

fn code(v: i32) -> Option<u16> {
    u16::try_from(v).ok().filter(|c| *c != 0 && *c < 0x300)
}

fn down(v: i32) -> Option<bool> {
    match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// Movement a device could plausibly give, or a script send, in one report.
const MOST_MOTION: i32 = 100_000;

fn motion(dx: i32, dy: i32) -> Option<(i32, i32)> {
    (dx.abs() <= MOST_MOTION && dy.abs() <= MOST_MOTION).then_some((dx, dy))
}

fn physical(kind: u8, a: i32, b: i32) -> Option<Physical> {
    Some(match kind {
        0 => Physical::Key {
            code: code(a)?,
            down: down(b)?,
        },
        1 => {
            let (dx, dy) = motion(a, b)?;
            Physical::Motion { dx, dy }
        }
        2 => {
            let (dx, dy) = motion(a, b)?;
            Physical::Wheel { dx, dy }
        }
        _ => return None,
    })
}

fn physical_fields(p: Physical) -> (u8, i32, i32) {
    match p {
        Physical::Key { code, down } => (0, i32::from(code), i32::from(down)),
        Physical::Motion { dx, dy } => (1, dx, dy),
        Physical::Wheel { dx, dy } => (2, dx, dy),
    }
}

impl Request {
    pub fn encode(self) -> [u8; FRAME] {
        match self {
            Request::Hello { version } => frame(1, i32::from(version), 0, 0),
            Request::SetMode(mode) => frame(2, mode.code(), 0, 0),
            Request::SetHotkeys(h) => frame(
                3,
                i32::from(h.record) | i32::from(h.play) << 16,
                i32::from(h.panic) | i32::from(h.overlay) << 16,
                0,
            ),
            Request::Key { code, down } => frame(4, i32::from(code), i32::from(down), 0),
            Request::Motion { dx, dy } => frame(5, dx, dy, 0),
            Request::Wheel { dx, dy } => frame(6, dx, dy, 0),
            Request::ReleaseAll => frame(7, 0, 0, 0),
            Request::FakePhysical(p) => {
                let (kind, a, b) = physical_fields(p);
                frame(100, a, b, i32::from(kind))
            }
        }
    }

    pub fn decode(bytes: &[u8; FRAME]) -> Option<Request> {
        let (kind, a, b, c) = fields(bytes)?;
        let halves = |v: i32| -> Option<(u16, u16)> {
            let (lo, hi) = ((v & 0xffff) as u16, (v >> 16 & 0xffff) as u16);
            let ok = |c: u16| c == 0 || c < 0x300;
            (ok(lo) && ok(hi)).then_some((lo, hi))
        };
        Some(match kind {
            1 => Request::Hello {
                version: u8::try_from(a).ok()?,
            },
            2 => Request::SetMode(Mode::from_code(a)?),
            3 => {
                let (record, play) = halves(a)?;
                let (panic, overlay) = halves(b)?;
                Request::SetHotkeys(Hotkeys {
                    record,
                    play,
                    panic,
                    overlay,
                })
            }
            4 => Request::Key {
                code: code(a)?,
                down: down(b)?,
            },
            5 => {
                let (dx, dy) = motion(a, b)?;
                Request::Motion { dx, dy }
            }
            6 => {
                let (dx, dy) = motion(a, b)?;
                Request::Wheel { dx, dy }
            }
            7 => Request::ReleaseAll,
            100 => Request::FakePhysical(physical(u8::try_from(c).ok()?, a, b)?),
            _ => return None,
        })
    }
}

impl Reply {
    pub fn encode(self) -> [u8; FRAME] {
        match self {
            Reply::Ready { version } => frame(64, i32::from(version), 0, 0),
            Reply::Key { code, down } => frame(65, i32::from(code), i32::from(down), 0),
            Reply::Motion { dx, dy } => frame(66, dx, dy, 0),
            Reply::Wheel { dx, dy } => frame(67, dx, dy, 0),
            Reply::Halted => frame(68, 0, 0, 0),
            Reply::Paused(on) => frame(69, i32::from(on), 0, 0),
            Reply::FakeSent(p) => {
                let (kind, a, b) = physical_fields(p);
                frame(101, a, b, i32::from(kind))
            }
        }
    }

    pub fn decode(bytes: &[u8; FRAME]) -> Option<Reply> {
        let (kind, a, b, c) = fields(bytes)?;
        Some(match kind {
            64 => Reply::Ready {
                version: u8::try_from(a).ok()?,
            },
            65 => Reply::Key {
                code: code(a)?,
                down: down(b)?,
            },
            66 => {
                let (dx, dy) = motion(a, b)?;
                Reply::Motion { dx, dy }
            }
            67 => {
                let (dx, dy) = motion(a, b)?;
                Reply::Wheel { dx, dy }
            }
            68 => Reply::Halted,
            69 => Reply::Paused(down(a)?),
            101 => Reply::FakeSent(physical(u8::try_from(c).ok()?, a, b)?),
            _ => return None,
        })
    }
}

/// Requests a second, at most. Playback sends one per event, and a script
/// with events 1 ms apart is 1,000 a second.
pub const MOST_PER_SECOND: u32 = 5_000;

/// The helper's rules, kept apart from devices and sockets so they can be
/// tested. It's told what happens, and says what to pass on and what to write.
#[derive(Debug)]
pub struct Gate {
    mode: Mode,
    hotkeys: Hotkeys,
    /// After the panic key, nothing is written until a new run begins.
    halted: bool,
    /// Locked, or not the active session: nothing is read or written.
    paused: bool,
    /// What's been pressed through the virtual device and not let go, in the
    /// order it went down.
    held: Vec<u16>,
    /// Physical keys and buttons down while playing, passed on anonymously, so
    /// a release is only passed on for a press that was.
    hidden_down: BTreeSet<u16>,
    window_start_us: u64,
    in_window: u32,
}

/// What the helper does about something.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// For follow-me.
    pub replies: Vec<Reply>,
    /// For the virtual device.
    pub writes: Vec<Physical>,
    /// The connection must close.
    pub close: bool,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    pub fn new() -> Gate {
        Gate {
            mode: Mode::Idle,
            hotkeys: Hotkeys::default(),
            halted: false,
            paused: false,
            held: Vec::new(),
            hidden_down: BTreeSet::new(),
            window_start_us: 0,
            in_window: 0,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Lets go of everything pressed through the virtual device, modifiers last.
    fn release_all(&mut self) -> Vec<Physical> {
        let held = std::mem::take(&mut self.held);
        held.into_iter()
            .rev()
            .map(|code| Physical::Key { code, down: false })
            .collect()
    }

    /// Input from a real device.
    pub fn physical(&mut self, input: Physical) -> Outcome {
        let mut out = Outcome::default();
        if self.paused {
            return out;
        }
        if let Physical::Key { code, down: true } = input {
            if code == self.hotkeys.panic {
                self.halted = true;
                out.writes = self.release_all();
                out.replies.push(Reply::Halted);
            }
        }
        let passed = match (self.mode, input) {
            (Mode::Record, p) => Some(p),
            (_, Physical::Key { code, down }) if self.hotkeys.contains(code) => {
                Some(Physical::Key { code, down })
            }
            (Mode::ChooseKey, Physical::Key { code, down: true }) => {
                self.mode = Mode::Idle;
                Some(Physical::Key { code, down: true })
            }
            (Mode::Play, Physical::Key { code, down }) => {
                // Which key isn't said, and a release only for a press passed on.
                let known = if down {
                    self.hidden_down.insert(code)
                } else {
                    self.hidden_down.remove(&code)
                };
                known.then_some(Physical::Key {
                    code: BTN_LEFT,
                    down,
                })
            }
            (Mode::Play, p @ (Physical::Motion { .. } | Physical::Wheel { .. })) => Some(p),
            _ => None,
        };
        if let Some(p) = passed {
            out.replies.push(match p {
                Physical::Key { code, down } => Reply::Key { code, down },
                Physical::Motion { dx, dy } => Reply::Motion { dx, dy },
                Physical::Wheel { dx, dy } => Reply::Wheel { dx, dy },
            });
        }
        out
    }

    /// A request from follow-me, at `now_us`.
    pub fn request(&mut self, request: Request, now_us: u64, fake: bool) -> Outcome {
        let mut out = Outcome::default();
        if now_us.saturating_sub(self.window_start_us) >= 1_000_000 {
            self.window_start_us = now_us;
            self.in_window = 0;
        }
        self.in_window += 1;
        if self.in_window > MOST_PER_SECOND {
            out.writes = self.release_all();
            out.close = true;
            return out;
        }
        match request {
            Request::Hello { version } => {
                if version != VERSION {
                    out.close = true;
                } else {
                    out.replies.push(Reply::Ready { version: VERSION });
                }
            }
            Request::SetMode(mode) => {
                // A new run is the only way out of a panic stop.
                if mode == Mode::Play && self.mode != Mode::Play {
                    self.halted = false;
                }
                if mode != Mode::Play {
                    out.writes = self.release_all();
                    self.hidden_down.clear();
                }
                self.mode = mode;
            }
            Request::SetHotkeys(h) => self.hotkeys = h,
            Request::Key { code, down } => {
                if self.writable() {
                    self.held.retain(|c| *c != code);
                    if down {
                        self.held.push(code);
                    }
                    out.writes.push(Physical::Key { code, down });
                }
            }
            Request::Motion { dx, dy } => {
                if self.writable() {
                    out.writes.push(Physical::Motion { dx, dy });
                }
            }
            Request::Wheel { dx, dy } => {
                if self.writable() {
                    out.writes.push(Physical::Wheel { dx, dy });
                }
            }
            Request::ReleaseAll => out.writes = self.release_all(),
            Request::FakePhysical(p) => {
                if fake {
                    return self.physical(p);
                }
                out.close = true;
            }
        }
        out
    }

    /// Only while playing, not stopped by the panic key, and unlocked.
    fn writable(&self) -> bool {
        self.mode == Mode::Play && !self.halted && !self.paused
    }

    /// The screen locked or the session changed: let go of everything and stop
    /// reading and writing, until it's back.
    pub fn set_paused(&mut self, paused: bool) -> Outcome {
        let mut out = Outcome::default();
        if paused == self.paused {
            return out;
        }
        self.paused = paused;
        if paused {
            out.writes = self.release_all();
            self.hidden_down.clear();
        }
        out.replies.push(Reply::Paused(paused));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 30;
    const F12: u16 = 88;
    const F10: u16 = 68;
    const CTRL: u16 = 29;

    fn hotkeys() -> Hotkeys {
        Hotkeys {
            record: 67,
            play: F10,
            panic: F12,
            overlay: 66,
        }
    }

    fn gate(mode: Mode) -> Gate {
        let mut g = Gate::new();
        g.request(Request::SetHotkeys(hotkeys()), 0, false);
        g.request(Request::SetMode(mode), 0, false);
        g
    }

    fn key(code: u16, down: bool) -> Physical {
        Physical::Key { code, down }
    }

    #[test]
    fn frames_round_trip() {
        let requests = [
            Request::Hello { version: VERSION },
            Request::SetMode(Mode::Play),
            Request::SetHotkeys(hotkeys()),
            Request::Key {
                code: A,
                down: true,
            },
            Request::Motion { dx: -5, dy: 9 },
            Request::Wheel { dx: 0, dy: -1 },
            Request::ReleaseAll,
            Request::FakePhysical(key(A, false)),
        ];
        for r in requests {
            assert_eq!(Request::decode(&r.encode()), Some(r));
        }
        let replies = [
            Reply::Ready { version: VERSION },
            Reply::Key {
                code: BTN_LEFT,
                down: false,
            },
            Reply::Motion { dx: 3, dy: -3 },
            Reply::Wheel { dx: 1, dy: 0 },
            Reply::Halted,
            Reply::Paused(true),
            Reply::FakeSent(Physical::Motion { dx: 1, dy: 2 }),
        ];
        for r in replies {
            assert_eq!(Reply::decode(&r.encode()), Some(r));
        }
    }

    #[test]
    fn anything_odd_is_refused() {
        let mut seed = 9u64;
        for _ in 0..200_000 {
            let mut bytes = [0u8; FRAME];
            for b in &mut bytes {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                *b = (seed >> 56) as u8;
            }
            if seed.is_multiple_of(3) {
                bytes[0] = VERSION;
                bytes[2] = 0;
                bytes[3] = 0;
            }
            // Whatever it is, it either decodes to the same frame or not at all.
            if let Some(r) = Request::decode(&bytes) {
                assert_eq!(Request::decode(&r.encode()), Some(r));
            }
            if let Some(r) = Reply::decode(&bytes) {
                assert_eq!(Reply::decode(&r.encode()), Some(r));
            }
        }
        let mut bad = Request::Key {
            code: A,
            down: true,
        }
        .encode();
        bad[8] = 2;
        assert_eq!(Request::decode(&bad), None, "down is 0 or 1");
        let mut old = Request::ReleaseAll.encode();
        old[0] = 0;
        assert_eq!(Request::decode(&old), None, "another version");
    }

    #[test]
    fn idle_passes_only_hotkeys() {
        let mut g = gate(Mode::Idle);
        assert!(g.physical(key(A, true)).replies.is_empty());
        assert!(g
            .physical(Physical::Motion { dx: 1, dy: 1 })
            .replies
            .is_empty());
        assert_eq!(
            g.physical(key(F10, true)).replies,
            [Reply::Key {
                code: F10,
                down: true
            }]
        );
    }

    #[test]
    fn choosing_takes_one_key_then_goes_back_to_idle() {
        let mut g = gate(Mode::ChooseKey);
        assert_eq!(
            g.physical(key(A, true)).replies,
            [Reply::Key {
                code: A,
                down: true
            }]
        );
        assert_eq!(g.mode(), Mode::Idle);
        assert!(g.physical(key(CTRL, true)).replies.is_empty());
    }

    #[test]
    fn playing_says_a_key_went_down_but_not_which() {
        let mut g = gate(Mode::Play);
        let left = |down| Reply::Key {
            code: BTN_LEFT,
            down,
        };
        assert_eq!(g.physical(key(A, true)).replies, [left(true)]);
        assert_eq!(g.physical(key(A, false)).replies, [left(false)]);
        assert!(
            g.physical(key(CTRL, false)).replies.is_empty(),
            "no release without its press"
        );
        assert_eq!(
            g.physical(key(F10, true)).replies,
            [Reply::Key {
                code: F10,
                down: true
            }]
        );
        assert_eq!(
            g.physical(Physical::Motion { dx: 4, dy: 0 }).replies,
            [Reply::Motion { dx: 4, dy: 0 }]
        );
    }

    #[test]
    fn recording_passes_everything() {
        let mut g = gate(Mode::Record);
        assert_eq!(
            g.physical(key(A, true)).replies,
            [Reply::Key {
                code: A,
                down: true
            }]
        );
        assert!(
            g.request(
                Request::Key {
                    code: A,
                    down: true
                },
                0,
                false
            )
            .writes
            .is_empty(),
            "and sends nothing"
        );
    }

    #[test]
    fn the_panic_key_lets_go_and_stops_sending_until_a_new_run() {
        let mut g = gate(Mode::Play);
        g.request(
            Request::Key {
                code: CTRL,
                down: true,
            },
            0,
            false,
        );
        g.request(
            Request::Key {
                code: A,
                down: true,
            },
            0,
            false,
        );
        let out = g.physical(key(F12, true));
        assert_eq!(
            out.writes,
            [key(A, false), key(CTRL, false)],
            "modifiers last"
        );
        assert!(out.replies.contains(&Reply::Halted));
        assert!(g
            .request(Request::Motion { dx: 1, dy: 0 }, 0, false)
            .writes
            .is_empty());
        // Follow-me carrying on as if nothing happened doesn't undo it.
        g.request(Request::SetMode(Mode::Play), 0, false);
        assert!(g
            .request(Request::Motion { dx: 1, dy: 0 }, 0, false)
            .writes
            .is_empty());
        g.request(Request::SetMode(Mode::Idle), 0, false);
        g.request(Request::SetMode(Mode::Play), 0, false);
        assert_eq!(
            g.request(Request::Motion { dx: 1, dy: 0 }, 0, false)
                .writes
                .len(),
            1
        );
    }

    #[test]
    fn locking_lets_go_and_reads_and_writes_nothing() {
        let mut g = gate(Mode::Play);
        g.request(
            Request::Key {
                code: A,
                down: true,
            },
            0,
            false,
        );
        let out = g.set_paused(true);
        assert_eq!(out.writes, [key(A, false)]);
        assert!(g.physical(key(F12, true)).replies.is_empty());
        assert!(g
            .request(
                Request::Key {
                    code: A,
                    down: true
                },
                0,
                false
            )
            .writes
            .is_empty());
        let mut r = gate(Mode::Record);
        r.set_paused(true);
        assert!(
            r.physical(key(A, true)).replies.is_empty(),
            "no typing at the lock screen"
        );
        g.set_paused(false);
        assert_eq!(
            g.request(
                Request::Key {
                    code: A,
                    down: true
                },
                0,
                false
            )
            .writes
            .len(),
            1
        );
    }

    #[test]
    fn nothing_is_written_except_while_playing() {
        for mode in [Mode::Idle, Mode::ChooseKey, Mode::Record] {
            let mut g = gate(mode);
            assert!(g
                .request(
                    Request::Key {
                        code: A,
                        down: true
                    },
                    0,
                    false
                )
                .writes
                .is_empty());
        }
    }

    #[test]
    fn leaving_play_lets_go_of_everything() {
        let mut g = gate(Mode::Play);
        g.request(
            Request::Key {
                code: A,
                down: true,
            },
            0,
            false,
        );
        let out = g.request(Request::SetMode(Mode::Idle), 0, false);
        assert_eq!(out.writes, [key(A, false)]);
    }

    #[test]
    fn too_many_requests_close_the_connection_and_let_go() {
        let mut g = gate(Mode::Play);
        g.request(
            Request::Key {
                code: A,
                down: true,
            },
            0,
            false,
        );
        let mut closed = None;
        for i in 0..MOST_PER_SECOND + 10 {
            let out = g.request(Request::Motion { dx: 1, dy: 0 }, u64::from(i), false);
            if out.close {
                closed = Some(out);
                break;
            }
        }
        let out = closed.expect("it closes");
        assert_eq!(out.writes, [key(A, false)]);
        // A second later the count starts again.
        let mut h = gate(Mode::Play);
        for second in 0..3u64 {
            for i in 0..MOST_PER_SECOND - 10 {
                assert!(
                    !h.request(
                        Request::Motion { dx: 1, dy: 0 },
                        second * 1_000_000 + u64::from(i),
                        false
                    )
                    .close
                );
            }
        }
    }

    #[test]
    fn fake_input_is_refused_unless_started_for_tests() {
        let mut g = gate(Mode::Record);
        assert!(
            g.request(Request::FakePhysical(key(A, true)), 0, false)
                .close
        );
        let out = g.request(Request::FakePhysical(key(A, true)), 0, true);
        assert_eq!(
            out.replies,
            [Reply::Key {
                code: A,
                down: true
            }]
        );
    }

    #[test]
    fn another_version_is_refused() {
        let mut g = Gate::new();
        assert!(g.request(Request::Hello { version: 2 }, 0, false).close);
        assert_eq!(
            g.request(Request::Hello { version: VERSION }, 0, false)
                .replies,
            [Reply::Ready { version: VERSION }]
        );
    }
}
