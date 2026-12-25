//! Small random variation around the base values.
//!
//! Every variation is an offset from the original value, not a change to it.
//! That is what stops it adding up: times stay anchored to the loop's schedule,
//! and the mouse wanders around its exact path and returns to it by the end of
//! each loop.

use crate::event::{InputEvent, TimedEvent};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct VaryConfig {
    /// Largest change to an event's time, either way, in milliseconds.
    pub timing_ms: u64,
    /// Largest distance from the exact mouse path, in mouse counts.
    pub mouse: u32,
    /// Makes the variation repeatable. Random each run if left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

impl VaryConfig {
    pub fn is_active(&self) -> bool {
        self.timing_ms > 0 || self.mouse > 0
    }
}

/// SplitMix64: small and good enough for this, with no extra dependency.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn from_time() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        Rng(nanos)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A value from `-limit` to `limit` inclusive.
    fn around_zero(&mut self, limit: u64) -> i64 {
        if limit == 0 {
            return 0;
        }
        let span = u128::from(limit) * 2 + 1;
        let value = (u128::from(self.next()) * span) >> 64;
        value as i64 - limit as i64
    }
}

/// Returns one loop's events with variation applied.
pub fn apply(events: &[TimedEvent], config: &VaryConfig, rng: &mut Rng) -> Vec<TimedEvent> {
    let mut out = events.to_vec();
    if config.timing_ms > 0 {
        vary_timing(&mut out, config.timing_ms.saturating_mul(1000), rng);
    }
    if config.mouse > 0 {
        vary_mouse(&mut out, config.mouse, rng);
    }
    out
}

/// Keeps events in order and inside the loop, so a release can't overtake its
/// press and a loop can't run into the next.
fn vary_timing(events: &mut [TimedEvent], limit_us: u64, rng: &mut Rng) {
    let Some(end) = events.last().map(|e| e.t) else {
        return;
    };
    let mut previous = 0;
    for e in events.iter_mut() {
        let moved =
            (e.t as i128 + i128::from(rng.around_zero(limit_us))).clamp(0, i128::from(end)) as u64;
        e.t = moved.max(previous);
        previous = e.t;
    }
}

/// Each move is sent as its exact value plus the change in a bounded offset.
/// The last move takes the offset back to zero, so the loop's total is exact.
fn vary_mouse(events: &mut [TimedEvent], limit: u32, rng: &mut Rng) {
    let last_move = events
        .iter()
        .rposition(|e| matches!(e.event, InputEvent::MoveRel { .. }));
    let Some(last_move) = last_move else {
        return;
    };
    let (mut ox, mut oy) = (0i64, 0i64);
    for (i, e) in events.iter_mut().enumerate() {
        if let InputEvent::MoveRel { dx, dy } = &mut e.event {
            let (nx, ny) = if i == last_move {
                (0, 0)
            } else {
                (
                    rng.around_zero(u64::from(limit)),
                    rng.around_zero(u64::from(limit)),
                )
            };
            *dx += (nx - ox) as i32;
            *dy += (ny - oy) as i32;
            (ox, oy) = (nx, ny);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Key;

    fn moves(n: u64) -> Vec<TimedEvent> {
        (0..n)
            .map(|i| TimedEvent {
                t: i * 10_000,
                event: InputEvent::MoveRel { dx: 5, dy: -2 },
            })
            .collect()
    }
    fn net(events: &[TimedEvent]) -> (i64, i64) {
        events.iter().fold((0, 0), |a, e| match e.event {
            InputEvent::MoveRel { dx, dy } => (a.0 + i64::from(dx), a.1 + i64::from(dy)),
            _ => a,
        })
    }

    #[test]
    fn around_zero_stays_in_range_and_reaches_both_ends() {
        let mut rng = Rng::new(1);
        let samples: Vec<i64> = (0..10_000).map(|_| rng.around_zero(3)).collect();
        assert!(samples.iter().all(|v| (-3..=3).contains(v)));
        for v in -3..=3 {
            assert!(samples.contains(&v), "{v} never came up");
        }
        let mean = samples.iter().sum::<i64>() as f64 / samples.len() as f64;
        assert!(mean.abs() < 0.1, "not centred on zero: {mean}");
    }

    #[test]
    fn mouse_variation_never_adds_up_over_many_loops() {
        let cfg = VaryConfig {
            timing_ms: 0,
            mouse: 2,
            seed: None,
        };
        let base = moves(50);
        let mut rng = Rng::new(42);
        let mut total = (0, 0);
        for _ in 0..2000 {
            let varied = apply(&base, &cfg, &mut rng);
            assert_ne!(varied, base);
            let n = net(&varied);
            assert_eq!(n, net(&base), "each loop's total is exact");
            total = (total.0 + n.0, total.1 + n.1);
        }
        assert_eq!(total, (net(&base).0 * 2000, net(&base).1 * 2000));
    }

    #[test]
    fn mouse_stays_within_the_limit_of_the_exact_path() {
        let cfg = VaryConfig {
            timing_ms: 0,
            mouse: 3,
            seed: None,
        };
        let base = moves(200);
        let varied = apply(&base, &cfg, &mut Rng::new(7));
        let (mut bx, mut by, mut vx, mut vy) = (0i64, 0i64, 0i64, 0i64);
        for (b, v) in base.iter().zip(&varied) {
            if let (InputEvent::MoveRel { dx, dy }, InputEvent::MoveRel { dx: wx, dy: wy }) =
                (b.event, v.event)
            {
                bx += i64::from(dx);
                by += i64::from(dy);
                vx += i64::from(wx);
                vy += i64::from(wy);
                assert!((bx - vx).abs() <= 3 && (by - vy).abs() <= 3);
            }
        }
    }

    #[test]
    fn timing_stays_ordered_in_range_and_close_to_base() {
        let cfg = VaryConfig {
            timing_ms: 4,
            mouse: 0,
            seed: None,
        };
        let key = Key::from_name("KeyW").unwrap();
        let base: Vec<TimedEvent> = [
            (0, true),
            (3_000, false),
            (50_000, true),
            (50_500, false),
            (100_000, true),
        ]
        .iter()
        .map(|&(t, down)| TimedEvent {
            t,
            event: InputEvent::Key { key, down },
        })
        .collect();
        let mut rng = Rng::new(9);
        for _ in 0..500 {
            let v = apply(&base, &cfg, &mut rng);
            assert!(
                v.windows(2).all(|w| w[0].t <= w[1].t),
                "out of order: {v:?}"
            );
            for (a, b) in base.iter().zip(&v) {
                assert_eq!(a.event, b.event, "order of events must not change");
                assert!(b.t <= 100_000);
                // Ordering can hold an event back a little further than the
                // limit, but only as far as the event before it moved.
                assert!(a.t.abs_diff(b.t) <= 8_000, "{} -> {}", a.t, b.t);
            }
        }
    }

    #[test]
    fn same_seed_repeats_and_inactive_config_changes_nothing() {
        let cfg = VaryConfig {
            timing_ms: 2,
            mouse: 2,
            seed: Some(5),
        };
        let base = moves(20);
        assert_eq!(
            apply(&base, &cfg, &mut Rng::new(5)),
            apply(&base, &cfg, &mut Rng::new(5))
        );
        assert_ne!(
            apply(&base, &cfg, &mut Rng::new(5)),
            apply(&base, &cfg, &mut Rng::new(6))
        );
        assert_eq!(apply(&base, &VaryConfig::default(), &mut Rng::new(5)), base);
    }
}
