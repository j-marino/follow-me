//! Plays a recording through an [`Injector`].

use crate::event::{InputEvent, TimedEvent};
use crate::preset::MouseMode;
use crate::recording::{released, track, Recording};
use crate::vary::{self, Rng, VaryConfig};
use anyhow::{bail, Result};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// Sends events to the OS. Implemented per OS in `follow-backend`.
pub trait Injector {
    fn inject(&mut self, event: &InputEvent) -> Result<()>;
    /// Drives the pointer to the top-left corner of the desktop.
    fn home(&mut self) -> Result<()>;
    fn supports_absolute(&self) -> bool;
}

impl<I: Injector + ?Sized> Injector for Box<I> {
    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        (**self).inject(event)
    }
    fn home(&mut self) -> Result<()> {
        (**self).home()
    }
    fn supports_absolute(&self) -> bool {
        (**self).supports_absolute()
    }
}

pub trait Clock {
    fn now_us(&self) -> u64;
    fn sleep_until(&self, target_us: u64);
    /// Waits until about `target_us`, for when nothing happens then.
    fn doze_until(&self, target_us: u64) {
        self.sleep_until(target_us);
    }
}

/// Sleeps until just before the target, then spins for the last stretch, which
/// is only as long as this system's sleeps have been running late.
pub struct RealClock {
    start: Instant,
    spin_us: AtomicU64,
}

impl RealClock {
    const MOST_SPIN_US: u64 = 1_500;
    /// Windows sleeps vary more from one to the next: under Wine, a 250 µs spare
    /// left 1 in 100 events at 8 ms apart a quarter of a millisecond late, and
    /// 1 ms fixed that for about 3% of a core.
    const SPARE_US: u64 = if cfg!(windows) { 1_000 } else { 90 };
    /// How slowly it forgets a late sleep, as they come in bursts.
    const FORGET: u64 = 64;

    pub fn new() -> Self {
        RealClock {
            start: Instant::now(),
            spin_us: AtomicU64::new(Self::MOST_SPIN_US / 4),
        }
    }

    fn learn(&self, late_us: u64) {
        let was = self.spin_us.load(Ordering::Relaxed);
        let wanted = (late_us + Self::SPARE_US).min(Self::MOST_SPIN_US);
        let spin = wanted.max(was - was.div_ceil(Self::FORGET));
        self.spin_us.store(spin, Ordering::Relaxed);
    }
}

impl Default for RealClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for RealClock {
    fn now_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn sleep_until(&self, target_us: u64) {
        let now = self.now_us();
        let spin = self.spin_us.load(Ordering::Relaxed);
        if target_us > now + spin {
            let asked = target_us - now - spin;
            std::thread::sleep(Duration::from_micros(asked));
            self.learn((self.now_us() - now).saturating_sub(asked));
        }
        while self.now_us() < target_us {
            std::hint::spin_loop();
        }
    }

    fn doze_until(&self, target_us: u64) {
        let left = target_us.saturating_sub(self.now_us());
        std::thread::sleep(Duration::from_micros(left));
    }
}

/// A clock that jumps instead of waiting, for tests and `--dry-run`.
#[derive(Default)]
pub struct VirtualClock {
    now: std::sync::atomic::AtomicU64,
}

impl Clock for VirtualClock {
    fn now_us(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
    fn sleep_until(&self, target_us: u64) {
        self.now.fetch_max(target_us, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Count(u64),
    /// Microseconds.
    Duration(u64),
    Forever,
}

#[derive(Clone, Debug)]
pub struct PlayPlan {
    pub speed: f64,
    pub repeat: Repeat,
    pub gap_us: u64,
    pub max_runtime_us: Option<u64>,
    pub mouse: MouseMode,
    pub vary: VaryConfig,
    /// The recording's mouse events were already chosen, as in a chain, where
    /// each part has its own mouse mode.
    pub mouse_resolved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StopSignal {
    Panic = 1,
    UserInput = 2,
    Interrupted = 3,
    ScreenLocked = 4,
}

/// Shared with the thread watching hotkeys.
#[derive(Default)]
pub struct Controls {
    stop: AtomicU8,
    paused: AtomicBool,
    /// Nothing is sent after this, on the `mono_us` clock. 0 is no limit.
    allowed_until: AtomicU64,
    loops: AtomicU64,
    reverse_x: AtomicI64,
    reverse_y: AtomicI64,
    reverse_pending: AtomicBool,
}

impl Controls {
    pub fn stop(&self, signal: StopSignal) {
        let _ = self
            .stop
            .compare_exchange(0, signal as u8, Ordering::SeqCst, Ordering::SeqCst);
    }

    pub fn stop_signal(&self) -> Option<StopSignal> {
        match self.stop.load(Ordering::SeqCst) {
            1 => Some(StopSignal::Panic),
            2 => Some(StopSignal::UserInput),
            3 => Some(StopSignal::Interrupted),
            4 => Some(StopSignal::ScreenLocked),
            _ => None,
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    /// On the `mono_us` clock.
    pub fn allow_until(&self, at_us: u64) {
        self.allowed_until.store(at_us, Ordering::SeqCst);
    }

    fn must_hold(&self) -> bool {
        let until = self.allowed_until.load(Ordering::SeqCst);
        until != 0 && crate::event::mono_us() > until
    }

    /// Asks the player to undo this much mouse motion when it next resumes.
    /// Call before clearing the pause.
    pub fn request_reversal(&self, dx: i64, dy: i64) {
        self.reverse_x.store(dx, Ordering::SeqCst);
        self.reverse_y.store(dy, Ordering::SeqCst);
        self.reverse_pending.store(true, Ordering::SeqCst);
    }

    fn take_reversal(&self) -> Option<(i64, i64)> {
        self.reverse_pending.swap(false, Ordering::SeqCst).then(|| {
            (
                self.reverse_x.swap(0, Ordering::SeqCst),
                self.reverse_y.swap(0, Ordering::SeqCst),
            )
        })
    }

    pub fn loops_completed(&self) -> u64 {
        self.loops.load(Ordering::SeqCst)
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    Completed,
    DurationReached,
    MaxRuntime,
    Signal(StopSignal),
    Failed(String),
}

impl std::fmt::Display for StopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StopReason::Completed => f.write_str("completed"),
            StopReason::DurationReached => f.write_str("duration reached"),
            StopReason::MaxRuntime => f.write_str("max_runtime reached"),
            StopReason::Signal(StopSignal::Panic) => f.write_str("panic stop"),
            StopReason::Signal(StopSignal::UserInput) => f.write_str("aborted by user input"),
            StopReason::Signal(StopSignal::Interrupted) => f.write_str("interrupted"),
            StopReason::Signal(StopSignal::ScreenLocked) => {
                f.write_str("screen locked, or that couldn't be checked")
            }
            StopReason::Failed(e) => write!(f, "failed: {e}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunReport {
    pub reason: StopReason,
    pub loops_completed: u64,
    pub events_sent: u64,
    /// Active time, excluding pauses.
    pub elapsed_us: u64,
    pub final_lag_us: u64,
    pub max_lag_us: u64,
}

/// The events to play for a mouse mode, and whether each loop must home first.
pub fn resolve_mouse(
    recording: &Recording,
    mode: MouseMode,
    supports_absolute: bool,
) -> Result<(Vec<TimedEvent>, bool)> {
    let has_abs = recording
        .events
        .iter()
        .any(|e| matches!(e.event, InputEvent::MoveAbs { .. }));
    let has_rel = recording
        .events
        .iter()
        .any(|e| matches!(e.event, InputEvent::MoveRel { .. }));
    let (keep_abs, keep_rel, home) = match mode {
        MouseMode::Relative => (false, true, false),
        MouseMode::Absolute if has_abs && supports_absolute => (true, false, false),
        MouseMode::Absolute if recording.header.homed => (false, true, true),
        MouseMode::Absolute if !has_abs && !has_rel => (false, false, false),
        MouseMode::Absolute => bail!(
            "this recording has no usable screen positions for absolute mode on this system; \
             re-record it here with `--mouse absolute`, or set mouse_mode = \"relative\""
        ),
    };
    let events = recording
        .events
        .iter()
        .filter(|e| match e.event {
            InputEvent::MoveAbs { .. } => keep_abs,
            InputEvent::MoveRel { .. } => keep_rel,
            _ => true,
        })
        .copied()
        .collect();
    Ok((events, home))
}

/// Releases what's held on drop, so a panic lets go too.
struct Guard<'a, I: Injector + ?Sized> {
    inner: &'a mut I,
    held: Vec<InputEvent>,
    last_abs: Option<InputEvent>,
}

impl<I: Injector + ?Sized> Guard<'_, I> {
    fn send(&mut self, event: &InputEvent) -> Result<()> {
        self.inner.inject(event)?;
        match event {
            InputEvent::MoveAbs { .. } => self.last_abs = Some(*event),
            InputEvent::MoveRel { .. } => self.last_abs = None,
            _ => {}
        }
        track(&mut self.held, *event);
        Ok(())
    }

    fn release_all(&mut self) -> Result<()> {
        let mut first_error = None;
        for down in std::mem::take(&mut self.held).into_iter().rev() {
            if let Err(e) = self.inner.inject(&released(down)) {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

impl<I: Injector + ?Sized> Drop for Guard<'_, I> {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

/// Longest stretch between checks of the stop flag while waiting.
const CHECK_INTERVAL_US: u64 = 5_000;
/// How close to an event waiting turns exact, which costs CPU.
const EXACT_WITHIN_US: u64 = 2_000;
/// Under the 6 counts at which Windows and Wine start multiplying relative
/// moves: see `reversal_undoes_motion_exactly_before_pressing_again`.
const REVERSE_STEP: i64 = 4;
const REVERSE_INTERVAL_US: u64 = 1_000;

fn failed(e: anyhow::Error) -> StopReason {
    StopReason::Failed(e.to_string())
}

struct Run<'a, C: Clock> {
    clock: &'a C,
    controls: &'a Controls,
    start_us: u64,
    paused_us: u64,
    /// Earliest limit on active time, and the reason to report when it hits.
    limit: Option<(u64, StopReason)>,
}

impl<C: Clock> Run<'_, C> {
    fn active_now(&self) -> u64 {
        self.clock
            .now_us()
            .saturating_sub(self.start_us + self.paused_us)
    }

    /// Err means the run should end.
    fn wait<I: Injector + ?Sized>(
        &mut self,
        target: u64,
        guard: &mut Guard<'_, I>,
    ) -> Result<(), StopReason> {
        loop {
            if let Some(signal) = self.controls.stop_signal() {
                return Err(StopReason::Signal(signal));
            }
            if self.controls.is_paused() || self.controls.must_hold() {
                self.pause(guard)?;
                continue;
            }
            if let Some((dx, dy)) = self.controls.take_reversal() {
                self.reverse(guard, dx, dy).map_err(failed)?;
            }
            let now = self.active_now();
            if let Some((limit, reason)) = &self.limit {
                if now >= *limit {
                    return Err(reason.clone());
                }
            }
            if now >= target {
                return Ok(());
            }
            let left = target - now;
            if left > CHECK_INTERVAL_US + EXACT_WITHIN_US {
                self.clock
                    .doze_until(self.clock.now_us() + CHECK_INTERVAL_US);
            } else {
                self.clock.sleep_until(self.clock.now_us() + left);
            }
        }
    }

    fn pause<I: Injector + ?Sized>(&mut self, guard: &mut Guard<'_, I>) -> Result<(), StopReason> {
        let began = self.clock.now_us();
        let held = guard.held.clone();
        guard.release_all().map_err(failed)?;
        while self.controls.is_paused() || self.controls.must_hold() {
            if let Some(signal) = self.controls.stop_signal() {
                return Err(StopReason::Signal(signal));
            }
            self.clock
                .doze_until(self.clock.now_us() + CHECK_INTERVAL_US);
        }
        if let Some(signal) = self.controls.stop_signal() {
            return Err(StopReason::Signal(signal));
        }
        if let Some((dx, dy)) = self.controls.take_reversal() {
            self.reverse(guard, dx, dy).map_err(failed)?;
        }
        for down in held {
            guard.send(&down).map_err(failed)?;
        }
        self.paused_us += self.clock.now_us().saturating_sub(began);
        Ok(())
    }

    fn reverse<I: Injector + ?Sized>(
        &self,
        guard: &mut Guard<'_, I>,
        dx: i64,
        dy: i64,
    ) -> Result<()> {
        if let Some(position) = guard.last_abs {
            return guard.inner.inject(&position);
        }
        let steps = (dx.abs().max(dy.abs()) / REVERSE_STEP + 1).max(1);
        let (mut sent_x, mut sent_y) = (0, 0);
        for i in 1..=steps {
            if self.controls.stop_signal().is_some() || self.controls.must_hold() {
                break;
            }
            let (x, y) = (dx * i / steps, dy * i / steps);
            guard.inner.inject(&InputEvent::MoveRel {
                dx: (x - sent_x) as i32,
                dy: (y - sent_y) as i32,
            })?;
            (sent_x, sent_y) = (x, y);
            self.clock
                .doze_until(self.clock.now_us() + REVERSE_INTERVAL_US);
        }
        Ok(())
    }
}

/// Invalid input is an `Err`; anything during playback is in the report.
pub fn play<I: Injector + ?Sized, C: Clock>(
    recording: &Recording,
    plan: &PlayPlan,
    injector: &mut I,
    clock: &C,
    controls: &Controls,
) -> Result<RunReport> {
    if !(plan.speed.is_finite() && plan.speed > 0.0) {
        bail!("speed must be greater than 0");
    }
    let (events, home) = if plan.mouse_resolved {
        let has_abs = recording
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveAbs { .. }));
        if has_abs && !injector.supports_absolute() {
            bail!("part of this chain uses absolute mouse positions, which this system can't play");
        }
        (recording.events.clone(), false)
    } else {
        resolve_mouse(recording, plan.mouse, injector.supports_absolute())?
    };
    if events.is_empty() {
        bail!("recording has nothing to play");
    }
    let scale = |t: u64| (t as f64 / plan.speed) as u64;
    let loop_len = (scale(events.last().map_or(0, |e| e.t)) + plan.gap_us).max(1_000);

    let mut limit = plan.max_runtime_us.map(|m| (m, StopReason::MaxRuntime));
    if let Repeat::Duration(d) = plan.repeat {
        if limit.as_ref().is_none_or(|(m, _)| d <= *m) {
            limit = Some((d, StopReason::DurationReached));
        }
    }
    let mut run = Run {
        clock,
        controls,
        start_us: clock.now_us(),
        paused_us: 0,
        limit,
    };
    let mut guard = Guard {
        inner: injector,
        held: Vec::new(),
        last_abs: None,
    };

    let mut loops = 0;
    let mut sent = 0;
    let mut last_lag = 0;
    let mut max_lag = 0;
    let mut base = 0u64;
    let mut rng = plan.vary.seed.map_or_else(Rng::from_time, Rng::new);

    let reason = 'run: loop {
        if home {
            if let Err(reason) = run.wait(base, &mut guard) {
                break 'run reason;
            }
            if let Err(e) = guard.inner.home() {
                break 'run failed(e);
            }
            base = base.max(run.active_now());
        }
        let varied;
        let this_loop: &[TimedEvent] = if plan.vary.is_active() {
            varied = vary::apply(&events, &plan.vary, &mut rng);
            &varied
        } else {
            &events
        };
        for e in this_loop {
            let target = base + scale(e.t);
            if let Err(reason) = run.wait(target, &mut guard) {
                break 'run reason;
            }
            last_lag = run.active_now().saturating_sub(target);
            max_lag = max_lag.max(last_lag);
            if let Err(e) = guard.send(&e.event) {
                break 'run failed(e);
            }
            sent += 1;
        }
        if let Err(e) = guard.release_all() {
            break 'run failed(e);
        }
        loops += 1;
        controls.loops.store(loops, Ordering::SeqCst);
        if matches!(plan.repeat, Repeat::Count(n) if loops >= n) {
            break 'run StopReason::Completed;
        }
        base += loop_len;
    };

    let elapsed_us = run.active_now();
    let release_result = guard.release_all();
    let reason = match (reason, release_result) {
        (StopReason::Failed(e), _) => StopReason::Failed(e),
        (_, Err(e)) => StopReason::Failed(format!("could not release held input: {e}")),
        (reason, Ok(())) => reason,
    };
    Ok(RunReport {
        reason,
        loops_completed: loops,
        events_sent: sent,
        elapsed_us,
        final_lag_us: last_lag,
        max_lag_us: max_lag,
    })
}

/// An injector that records what it was sent. Also backs `--dry-run`.
#[derive(Default)]
pub struct LogInjector {
    pub log: Vec<InputEvent>,
    pub homes: u32,
    pub absolute: bool,
}

impl Injector for LogInjector {
    fn inject(&mut self, event: &InputEvent) -> Result<()> {
        self.log.push(*event);
        Ok(())
    }
    fn home(&mut self) -> Result<()> {
        self.homes += 1;
        Ok(())
    }
    fn supports_absolute(&self) -> bool {
        self.absolute
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::MouseButton;
    use crate::keys::Key;
    use crate::recording::Header;
    use std::sync::atomic::AtomicU64;
    use std::sync::Arc;

    fn k(name: &str) -> Key {
        Key::from_name(name).unwrap()
    }
    fn key(name: &str, down: bool) -> InputEvent {
        InputEvent::Key { key: k(name), down }
    }
    fn rec(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header {
                format: 1,
                os: "linux".into(),
                homed: false,
            },
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }
    fn plan(repeat: Repeat) -> PlayPlan {
        PlayPlan {
            speed: 1.0,
            repeat,
            gap_us: 0,
            max_runtime_us: None,
            mouse: MouseMode::Relative,
            vary: VaryConfig::default(),
            mouse_resolved: false,
        }
    }
    fn tab_macro() -> Recording {
        rec(vec![
            (0, key("ControlLeft", true)),
            (100, key("KeyT", true)),
            (200, key("KeyT", false)),
            (300, key("ControlLeft", false)),
        ])
    }

    /// Times every injected event against the clock.
    struct Timed<'a> {
        clock: &'a VirtualClock,
        times: Vec<u64>,
    }
    impl Injector for Timed<'_> {
        fn inject(&mut self, _: &InputEvent) -> Result<()> {
            self.times.push(self.clock.now_us());
            Ok(())
        }
        fn home(&mut self) -> Result<()> {
            Ok(())
        }
        fn supports_absolute(&self) -> bool {
            false
        }
    }

    #[test]
    fn repeats_with_exact_scheduling_and_gap() {
        let clock = VirtualClock::default();
        let mut inj = Timed {
            clock: &clock,
            times: vec![],
        };
        let mut p = plan(Repeat::Count(2));
        p.gap_us = 1_000;
        let report = play(&tab_macro(), &p, &mut inj, &clock, &Controls::default()).unwrap();
        assert_eq!(inj.times, vec![0, 100, 200, 300, 1300, 1400, 1500, 1600]);
        assert_eq!(report.reason, StopReason::Completed);
        assert_eq!((report.loops_completed, report.events_sent), (2, 8));
    }

    #[test]
    fn speed_scales_time() {
        let clock = VirtualClock::default();
        let mut inj = Timed {
            clock: &clock,
            times: vec![],
        };
        let mut p = plan(Repeat::Count(1));
        p.speed = 2.0;
        play(&tab_macro(), &p, &mut inj, &clock, &Controls::default()).unwrap();
        assert_eq!(inj.times, vec![0, 50, 100, 150]);
    }

    #[test]
    fn late_clock_does_not_accumulate_drift() {
        // Every sleep overshoots, yet each event's target is unchanged.
        struct Slow(VirtualClock);
        impl Clock for Slow {
            fn now_us(&self) -> u64 {
                self.0.now_us()
            }
            fn sleep_until(&self, t: u64) {
                self.0.sleep_until(t + 7);
            }
        }
        let clock = Slow(VirtualClock::default());
        let events = (1..=1000)
            .map(|i| (i * 1000, InputEvent::Wheel { dx: 0, dy: 1 }))
            .collect();
        let mut inj = LogInjector::default();
        let r = play(
            &rec(events),
            &plan(Repeat::Count(1)),
            &mut inj,
            &clock,
            &Controls::default(),
        )
        .unwrap();
        assert!(r.max_lag_us <= 7, "lag built up: {}", r.max_lag_us);
        assert!(r.elapsed_us <= 1_000_007, "{}", r.elapsed_us);
    }

    #[test]
    fn keys_left_down_are_released_each_loop() {
        let r = rec(vec![
            (0, key("KeyW", true)),
            (
                10,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            ),
        ]);
        let mut inj = LogInjector::default();
        play(
            &r,
            &plan(Repeat::Count(2)),
            &mut inj,
            &VirtualClock::default(),
            &Controls::default(),
        )
        .unwrap();
        let up_w = key("KeyW", false);
        let up_b = InputEvent::Button {
            button: MouseButton::Left,
            down: false,
        };
        assert_eq!(&inj.log[2..4], &[up_b, up_w]);
        assert_eq!(&inj.log[6..8], &[up_b, up_w]);
    }

    /// Sends a stop signal once an injected event count is reached.
    struct StopAfter<'a> {
        log: LogInjector,
        after: usize,
        controls: &'a Controls,
    }
    impl Injector for StopAfter<'_> {
        fn inject(&mut self, e: &InputEvent) -> Result<()> {
            self.log.inject(e)?;
            if self.log.log.len() == self.after {
                self.controls.stop(StopSignal::Panic);
            }
            Ok(())
        }
        fn home(&mut self) -> Result<()> {
            Ok(())
        }
        fn supports_absolute(&self) -> bool {
            false
        }
    }

    #[test]
    fn panic_stop_releases_held_combo() {
        let controls = Controls::default();
        let r = rec(vec![
            (0, key("ControlLeft", true)),
            (10, key("ShiftLeft", true)),
            (
                20,
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: true,
                },
            ),
            (9_999_999, key("KeyA", true)),
        ]);
        let mut inj = StopAfter {
            log: LogInjector::default(),
            after: 3,
            controls: &controls,
        };
        let report = play(
            &r,
            &plan(Repeat::Forever),
            &mut inj,
            &VirtualClock::default(),
            &controls,
        )
        .unwrap();
        assert_eq!(report.reason, StopReason::Signal(StopSignal::Panic));
        assert_eq!(
            &inj.log.log[3..],
            &[
                InputEvent::Button {
                    button: MouseButton::Left,
                    down: false
                },
                key("ShiftLeft", false),
                key("ControlLeft", false)
            ]
        );
    }

    #[test]
    fn a_rust_panic_still_releases_via_unwinding() {
        struct Boom {
            log: Arc<std::sync::Mutex<Vec<InputEvent>>>,
        }
        impl Injector for Boom {
            fn inject(&mut self, e: &InputEvent) -> Result<()> {
                let mut log = self.log.lock().unwrap();
                log.push(*e);
                let hit = log.len() == 2;
                drop(log);
                if hit {
                    panic!("backend bug");
                }
                Ok(())
            }
            fn home(&mut self) -> Result<()> {
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        let log = Arc::new(std::sync::Mutex::new(vec![]));
        let mut inj = Boom { log: log.clone() };
        let r = rec(vec![(0, key("KeyW", true)), (1, key("KeyA", true))]);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            play(
                &r,
                &plan(Repeat::Count(1)),
                &mut inj,
                &VirtualClock::default(),
                &Controls::default(),
            )
        }));
        assert!(caught.is_err());
        assert_eq!(log.lock().unwrap().last(), Some(&key("KeyW", false)));
    }

    #[test]
    fn failed_injection_still_tries_to_release() {
        struct FailOnce {
            log: Vec<InputEvent>,
            calls: u32,
        }
        impl Injector for FailOnce {
            fn inject(&mut self, e: &InputEvent) -> Result<()> {
                self.calls += 1;
                if self.calls == 2 {
                    bail!("device went away");
                }
                self.log.push(*e);
                Ok(())
            }
            fn home(&mut self) -> Result<()> {
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        let mut inj = FailOnce {
            log: vec![],
            calls: 0,
        };
        let r = rec(vec![(0, key("KeyW", true)), (1, key("KeyA", true))]);
        let report = play(
            &r,
            &plan(Repeat::Count(1)),
            &mut inj,
            &VirtualClock::default(),
            &Controls::default(),
        )
        .unwrap();
        assert!(matches!(report.reason, StopReason::Failed(_)));
        assert_eq!(inj.log, vec![key("KeyW", true), key("KeyW", false)]);
    }

    #[test]
    fn duration_and_max_runtime_end_the_run() {
        let clock = VirtualClock::default();
        let r = rec(vec![(0, key("KeyW", true)), (1000, key("KeyW", false))]);
        let rep = play(
            &r,
            &plan(Repeat::Duration(2500)),
            &mut LogInjector::default(),
            &clock,
            &Controls::default(),
        )
        .unwrap();
        assert_eq!(rep.reason, StopReason::DurationReached);
        assert_eq!(rep.loops_completed, 2);

        let clock = VirtualClock::default();
        let mut p = plan(Repeat::Forever);
        p.max_runtime_us = Some(2500);
        let rep = play(
            &r,
            &p,
            &mut LogInjector::default(),
            &clock,
            &Controls::default(),
        )
        .unwrap();
        assert_eq!(rep.reason, StopReason::MaxRuntime);

        let clock = VirtualClock::default();
        let mut p = plan(Repeat::Duration(9000));
        p.max_runtime_us = Some(2500);
        let rep = play(
            &r,
            &p,
            &mut LogInjector::default(),
            &clock,
            &Controls::default(),
        )
        .unwrap();
        assert_eq!(rep.reason, StopReason::MaxRuntime);
    }

    #[test]
    fn a_limit_reached_mid_hold_still_releases() {
        let r = rec(vec![(0, key("KeyW", true)), (1000, key("KeyW", false))]);
        for (repeat, max_runtime_us, reason) in [
            (Repeat::Duration(500), None, StopReason::DurationReached),
            (Repeat::Forever, Some(500), StopReason::MaxRuntime),
        ] {
            let mut p = plan(repeat);
            p.max_runtime_us = max_runtime_us;
            let mut inj = LogInjector::default();
            let rep = play(
                &r,
                &p,
                &mut inj,
                &VirtualClock::default(),
                &Controls::default(),
            )
            .unwrap();
            assert_eq!(rep.reason, reason);
            assert_eq!(inj.log, [key("KeyW", true), key("KeyW", false)]);
        }
    }

    #[test]
    fn once_the_screen_isnt_known_to_be_unlocked_only_releases_are_sent() {
        /// Lets the allowance run out after the first event.
        struct Expire<'a> {
            log: Vec<InputEvent>,
            controls: &'a Controls,
        }
        impl Injector for Expire<'_> {
            fn inject(&mut self, e: &InputEvent) -> Result<()> {
                self.log.push(*e);
                // 0 would mean no limit.
                let past = crate::event::mono_us().max(1);
                while crate::event::mono_us() <= past {
                    std::hint::spin_loop();
                }
                self.controls.allow_until(past);
                Ok(())
            }
            fn home(&mut self) -> Result<()> {
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        /// Stops the run after a while, as it would otherwise wait for ever.
        struct StopLater<'a> {
            inner: VirtualClock,
            controls: &'a Controls,
            sleeps: AtomicU64,
        }
        impl Clock for StopLater<'_> {
            fn now_us(&self) -> u64 {
                self.inner.now_us()
            }
            fn sleep_until(&self, t: u64) {
                self.inner.sleep_until(t);
                if self.sleeps.fetch_add(1, Ordering::SeqCst) == 20 {
                    self.controls.stop(StopSignal::Interrupted);
                }
            }
        }
        let controls = Controls::default();
        let clock = StopLater {
            inner: VirtualClock::default(),
            controls: &controls,
            sleeps: AtomicU64::new(0),
        };
        let mut inj = Expire {
            log: vec![],
            controls: &controls,
        };
        let rep = play(
            &tab_macro(),
            &plan(Repeat::Count(1)),
            &mut inj,
            &clock,
            &controls,
        )
        .unwrap();
        assert_eq!(rep.reason, StopReason::Signal(StopSignal::Interrupted));
        assert_eq!(
            inj.log,
            [key("ControlLeft", true), key("ControlLeft", false)]
        );
    }

    #[test]
    fn pause_releases_and_represses_and_excludes_time() {
        struct PauseClock<'a> {
            inner: VirtualClock,
            controls: &'a Controls,
            sleeps_while_paused: AtomicU64,
        }
        impl Clock for PauseClock<'_> {
            fn now_us(&self) -> u64 {
                self.inner.now_us()
            }
            fn sleep_until(&self, t: u64) {
                self.inner.sleep_until(t);
                if self.controls.is_paused()
                    && self.sleeps_while_paused.fetch_add(1, Ordering::SeqCst) == 3
                {
                    self.controls.set_paused(false);
                }
            }
        }
        struct PauseAfterFirst<'a> {
            log: Vec<InputEvent>,
            controls: &'a Controls,
        }
        impl Injector for PauseAfterFirst<'_> {
            fn inject(&mut self, e: &InputEvent) -> Result<()> {
                self.log.push(*e);
                if self.log.len() == 1 {
                    self.controls.set_paused(true);
                }
                Ok(())
            }
            fn home(&mut self) -> Result<()> {
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        let controls = Controls::default();
        let clock = PauseClock {
            inner: VirtualClock::default(),
            controls: &controls,
            sleeps_while_paused: AtomicU64::new(0),
        };
        let mut inj = PauseAfterFirst {
            log: vec![],
            controls: &controls,
        };
        let r = rec(vec![(0, key("KeyW", true)), (1000, key("KeyW", false))]);
        let rep = play(&r, &plan(Repeat::Count(1)), &mut inj, &clock, &controls).unwrap();
        assert_eq!(
            inj.log,
            vec![
                key("KeyW", true),
                key("KeyW", false),
                key("KeyW", true),
                key("KeyW", false)
            ]
        );
        assert_eq!(rep.elapsed_us, 1000, "paused time must not count");
    }

    #[test]
    fn mouse_modes_select_the_right_events() {
        let rel = InputEvent::MoveRel { dx: 1, dy: 1 };
        let abs = InputEvent::MoveAbs { x: 5, y: 5 };
        let both = rec(vec![(0, rel), (0, abs)]);
        let only = |r: &Recording, m, caps| {
            let (ev, home) = resolve_mouse(r, m, caps).unwrap();
            (ev.iter().map(|e| e.event).collect::<Vec<_>>(), home)
        };
        assert_eq!(only(&both, MouseMode::Relative, true), (vec![rel], false));
        assert_eq!(only(&both, MouseMode::Absolute, true), (vec![abs], false));
        // Recorded on Windows, played on Wayland, not homed: refuse to guess.
        assert!(resolve_mouse(&both, MouseMode::Absolute, false).is_err());

        let mut homed = rec(vec![(0, rel)]);
        homed.header.homed = true;
        assert_eq!(only(&homed, MouseMode::Absolute, false), (vec![rel], true));
        assert_eq!(only(&homed, MouseMode::Absolute, true), (vec![rel], true));

        let keys_only = rec(vec![(0, key("KeyW", true))]);
        assert!(!only(&keys_only, MouseMode::Absolute, false).1);
    }

    #[test]
    fn homes_at_the_start_of_every_loop() {
        let mut r = rec(vec![(0, InputEvent::MoveRel { dx: 10, dy: 10 })]);
        r.header.homed = true;
        let mut p = plan(Repeat::Count(3));
        p.mouse = MouseMode::Absolute;
        let mut inj = LogInjector::default();
        play(
            &r,
            &p,
            &mut inj,
            &VirtualClock::default(),
            &Controls::default(),
        )
        .unwrap();
        assert_eq!(inj.homes, 3);
    }

    #[test]
    fn rejects_empty_recording_and_bad_speed() {
        let empty = rec(vec![]);
        assert!(play(
            &empty,
            &plan(Repeat::Forever),
            &mut LogInjector::default(),
            &VirtualClock::default(),
            &Controls::default()
        )
        .is_err());
        let mut p = plan(Repeat::Count(1));
        for speed in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            p.speed = speed;
            assert!(play(
                &tab_macro(),
                &p,
                &mut LogInjector::default(),
                &VirtualClock::default(),
                &Controls::default()
            )
            .is_err());
        }
    }

    #[test]
    fn zero_length_recording_cannot_flood() {
        let clock = VirtualClock::default();
        let r = rec(vec![(0, key("KeyA", true))]);
        let rep = play(
            &r,
            &plan(Repeat::Duration(10_000)),
            &mut LogInjector::default(),
            &clock,
            &Controls::default(),
        )
        .unwrap();
        assert_eq!(rep.loops_completed, 10);
    }

    #[test]
    fn variation_applies_per_loop_without_changing_the_total() {
        let r = rec((0..20)
            .map(|i| (i * 1000, InputEvent::MoveRel { dx: 3, dy: 1 }))
            .collect());
        let mut p = plan(Repeat::Count(50));
        p.gap_us = 1000;
        p.vary = VaryConfig {
            timing_ms: 1,
            mouse: 2,
            seed: Some(11),
        };
        let mut inj = LogInjector::default();
        play(
            &r,
            &p,
            &mut inj,
            &VirtualClock::default(),
            &Controls::default(),
        )
        .unwrap();
        let (mut x, mut y) = (0i64, 0i64);
        for e in &inj.log {
            if let InputEvent::MoveRel { dx, dy } = *e {
                x += i64::from(dx);
                y += i64::from(dy);
            }
        }
        assert_eq!((x, y), (3 * 20 * 50, 20 * 50));
        let loops: Vec<&[InputEvent]> = inj.log.chunks(20).collect();
        assert_ne!(loops[0], loops[1], "each loop varies differently");
    }

    #[test]
    fn progress_is_visible_while_running() {
        let c = Controls::default();
        play(
            &tab_macro(),
            &plan(Repeat::Count(3)),
            &mut LogInjector::default(),
            &VirtualClock::default(),
            &c,
        )
        .unwrap();
        assert_eq!(c.loops_completed(), 3);
    }

    /// Pauses after the first event, requests a reversal, and resumes.
    struct ReverseHarness<'a> {
        log: Vec<InputEvent>,
        controls: &'a Controls,
        reversal: (i64, i64),
        /// Pauses after this many events.
        after: usize,
    }
    impl Injector for ReverseHarness<'_> {
        fn inject(&mut self, e: &InputEvent) -> Result<()> {
            self.log.push(*e);
            if self.log.len() == self.after.max(1) {
                self.controls.set_paused(true);
                self.controls
                    .request_reversal(self.reversal.0, self.reversal.1);
                self.controls.set_paused(false);
                // Pause again so the player sees it on its next check.
                self.controls.set_paused(true);
            }
            Ok(())
        }
        fn home(&mut self) -> Result<()> {
            Ok(())
        }
        fn supports_absolute(&self) -> bool {
            true
        }
    }
    /// Ends a pause on the player's first sleep during it.
    struct ResumeClock<'a> {
        inner: VirtualClock,
        controls: &'a Controls,
    }
    impl Clock for ResumeClock<'_> {
        fn now_us(&self) -> u64 {
            self.inner.now_us()
        }
        fn sleep_until(&self, t: u64) {
            self.inner.sleep_until(t);
            self.controls.set_paused(false);
        }
    }

    #[test]
    fn reversal_undoes_motion_exactly_before_pressing_again() {
        let controls = Controls::default();
        let clock = ResumeClock {
            inner: VirtualClock::default(),
            controls: &controls,
        };
        let mut inj = ReverseHarness {
            log: vec![],
            controls: &controls,
            reversal: (-1003, 477),
            after: 1,
        };
        let r = rec(vec![(0, key("KeyW", true)), (1000, key("KeyW", false))]);
        play(&r, &plan(Repeat::Count(1)), &mut inj, &clock, &controls).unwrap();
        let (mut x, mut y) = (0, 0);
        let release = inj
            .log
            .iter()
            .position(|e| *e == key("KeyW", false))
            .unwrap();
        let press_again = inj
            .log
            .iter()
            .rposition(|e| *e == key("KeyW", true))
            .unwrap();
        for (i, e) in inj.log.iter().enumerate() {
            if let InputEvent::MoveRel { dx, dy } = *e {
                assert!(i > release && i < press_again, "moved while a key was down");
                assert!(
                    dx.abs() <= 5 && dy.abs() <= 5,
                    "fast enough to be accelerated: {dx},{dy}"
                );
                x += dx;
                y += dy;
            }
        }
        assert_eq!((x, y), (-1003, 477));
    }

    #[test]
    fn reversal_in_absolute_mode_returns_to_the_last_position() {
        let controls = Controls::default();
        let clock = ResumeClock {
            inner: VirtualClock::default(),
            controls: &controls,
        };
        let mut inj = ReverseHarness {
            log: vec![],
            controls: &controls,
            reversal: (500, 500),
            after: 1,
        };
        let at = InputEvent::MoveAbs { x: 10, y: 20 };
        let r = rec(vec![(0, at), (1000, key("KeyA", true))]);
        let mut p = plan(Repeat::Count(1));
        p.mouse = MouseMode::Absolute;
        play(&r, &p, &mut inj, &clock, &controls).unwrap();
        assert_eq!(inj.log[1], at, "goes back rather than applying the motion");
    }

    #[test]
    fn reversal_after_relative_motion_undoes_the_users_not_jumps_back() {
        let controls = Controls::default();
        let clock = ResumeClock {
            inner: VirtualClock::default(),
            controls: &controls,
        };
        let mut inj = ReverseHarness {
            log: vec![],
            controls: &controls,
            reversal: (40, -12),
            after: 2,
        };
        let at = InputEvent::MoveAbs { x: 10, y: 20 };
        let r = rec(vec![
            (0, at),
            (10, InputEvent::MoveRel { dx: 30, dy: 0 }),
            (1000, key("KeyA", true)),
        ]);
        let mut p = plan(Repeat::Count(1));
        p.mouse_resolved = true;
        play(&r, &p, &mut inj, &clock, &controls).unwrap();
        assert!(
            !inj.log[2..].contains(&at),
            "a jump back to {at:?} would lose the 30 counts after it: {:?}",
            inj.log
        );
        let moved = inj.log[2..].iter().fold((0, 0), |(x, y), e| match *e {
            InputEvent::MoveRel { dx, dy } => (x + dx, y + dy),
            _ => (x, y),
        });
        assert_eq!(moved, (40, -12));
    }

    #[test]
    fn resolved_mouse_plays_both_kinds() {
        let both = rec(vec![
            (0, InputEvent::MoveRel { dx: 1, dy: 0 }),
            (1, InputEvent::MoveAbs { x: 5, y: 5 }),
        ]);
        let mut p = plan(Repeat::Count(1));
        p.mouse_resolved = true;
        let mut inj = LogInjector {
            absolute: true,
            ..Default::default()
        };
        play(
            &both,
            &p,
            &mut inj,
            &VirtualClock::default(),
            &Controls::default(),
        )
        .unwrap();
        assert_eq!(inj.log.len(), 2);
        assert!(play(
            &both,
            &p,
            &mut LogInjector::default(),
            &VirtualClock::default(),
            &Controls::default()
        )
        .is_err());
    }

    #[test]
    fn a_loops_schedule_starts_after_homing_so_homing_doesnt_make_it_late() {
        struct SlowHome<'a>(&'a VirtualClock, Vec<u64>);
        impl Injector for SlowHome<'_> {
            fn inject(&mut self, _: &InputEvent) -> Result<()> {
                self.1.push(self.0.now_us());
                Ok(())
            }
            fn home(&mut self) -> Result<()> {
                self.0.sleep_until(self.0.now_us() + 5_000);
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        let clock = VirtualClock::default();
        let mut r = rec(vec![(0, key("KeyA", true)), (100, key("KeyA", false))]);
        r.header.homed = true;
        let mut p = plan(Repeat::Count(2));
        p.mouse = MouseMode::Absolute;
        let mut inj = SlowHome(&clock, vec![]);
        let report = play(&r, &p, &mut inj, &clock, &Controls::default()).unwrap();
        assert_eq!(inj.1, vec![5_000, 5_100, 11_000, 11_100]);
        assert_eq!(report.max_lag_us, 0);
    }

    #[test]
    fn a_reversal_asked_for_after_the_pause_already_ended_still_happens() {
        struct AskOnce<'a>(&'a Controls, Vec<InputEvent>);
        impl Injector for AskOnce<'_> {
            fn inject(&mut self, e: &InputEvent) -> Result<()> {
                self.1.push(*e);
                if self.1.len() == 1 {
                    self.0.request_reversal(-7, 3);
                }
                Ok(())
            }
            fn home(&mut self) -> Result<()> {
                Ok(())
            }
            fn supports_absolute(&self) -> bool {
                false
            }
        }
        let controls = Controls::default();
        let mut inj = AskOnce(&controls, vec![]);
        let r = rec(vec![(0, key("KeyA", true)), (1000, key("KeyA", false))]);
        let clock = VirtualClock::default();
        play(&r, &plan(Repeat::Count(1)), &mut inj, &clock, &controls).unwrap();
        let moved = inj.1[1..inj.1.len() - 1]
            .iter()
            .fold((0, 0), |(x, y), e| match *e {
                InputEvent::MoveRel { dx, dy } => (x + dx, y + dy),
                _ => panic!("only motion before the release: {e:?}"),
            });
        assert_eq!(moved, (-7, 3));
        assert_eq!(inj.1.last(), Some(&key("KeyA", false)));
    }

    #[test]
    fn first_stop_signal_wins() {
        let c = Controls::default();
        c.stop(StopSignal::UserInput);
        c.stop(StopSignal::Panic);
        assert_eq!(c.stop_signal(), Some(StopSignal::UserInput));
    }

    /// Real time, so run on demand: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn real_clock_keeps_schedule_over_a_long_run() {
        let events = (1..=20_000u64)
            .map(|i| (i * 500, InputEvent::Wheel { dx: 0, dy: 1 }))
            .collect();
        let clock = RealClock::new();
        let r = play(
            &rec(events),
            &plan(Repeat::Count(1)),
            &mut LogInjector::default(),
            &clock,
            &Controls::default(),
        )
        .unwrap();
        println!(
            "final lag {}us, worst {}us, elapsed {}us",
            r.final_lag_us, r.max_lag_us, r.elapsed_us
        );
        assert!(r.final_lag_us < 5_000);
    }

    #[test]
    fn real_clock_meets_targets_closely() {
        let clock = RealClock::new();
        for step in [500u64, 3_000, 8_000] {
            let target = clock.now_us() + step;
            clock.sleep_until(target);
            let late = clock.now_us() - target;
            assert!(late < 5_000, "{late}us late");
        }
    }
}
