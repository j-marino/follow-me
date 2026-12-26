//! Undo history that keeps only what an edit changed. A whole recording per
//! step was 12 MB at 500,000 events, so 100 steps could take over a gigabyte.

use crate::event::TimedEvent;
use crate::recording::{Header, Recording};

/// How to get back to one recording from another: the events in between that
/// differ, with the tail after them the same apart from a shift in time, as an
/// edit that closes or opens up time leaves it.
#[derive(Clone, Debug, PartialEq)]
pub struct Slice {
    header: Header,
    start: usize,
    middle: Vec<TimedEvent>,
    /// How many of the other recording's events the middle replaces.
    replaces: usize,
    tail: usize,
    /// Added to the other recording's tail times.
    shift: i64,
    /// Events after the tail: this one's, and how many of the other's, as an
    /// edit can add or drop an end marker there.
    end: Vec<TimedEvent>,
    replaces_end: usize,
}

impl Slice {
    /// What takes `now` back to `old`.
    pub fn back_to(old: &Recording, now: &Recording) -> Slice {
        let (a, b) = (&old.events, &now.events);
        let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        // The longest tail, trying a few events set aside at either end.
        let mut best = (0, 0, 0, 0i64);
        for ea in 0..=2.min(a.len() - start) {
            for eb in 0..=2.min(b.len() - start) {
                let (a_end, b_end) = (a.len() - ea, b.len() - eb);
                let room = (a_end - start).min(b_end - start);
                if room == 0 {
                    continue;
                }
                let shift = a[a_end - 1].t as i64 - b[b_end - 1].t as i64;
                let tail = (0..room)
                    .take_while(|&j| {
                        let (x, y) = (a[a_end - 1 - j], b[b_end - 1 - j]);
                        x.event == y.event && x.t as i64 == y.t as i64 + shift
                    })
                    .count();
                if tail > best.0 {
                    best = (tail, ea, eb, shift);
                }
            }
        }
        let (tail, ea, eb, shift) = best;
        Slice {
            header: old.header.clone(),
            start,
            middle: a[start..a.len() - ea - tail].to_vec(),
            replaces: b.len() - eb - tail - start,
            tail,
            shift,
            end: a[a.len() - ea..].to_vec(),
            replaces_end: eb,
        }
    }

    /// The recording this goes back to, from the one it was made against.
    pub fn restore(&self, now: &Recording) -> Recording {
        let b = &now.events;
        let mut events =
            Vec::with_capacity(self.start + self.middle.len() + self.tail + self.end.len());
        events.extend_from_slice(&b[..self.start]);
        events.extend_from_slice(&self.middle);
        let tail = &b[self.start + self.replaces..b.len() - self.replaces_end];
        events.extend(tail.iter().map(|e| TimedEvent {
            t: (e.t as i64 + self.shift) as u64,
            event: e.event,
        }));
        events.extend_from_slice(&self.end);
        Recording {
            header: self.header.clone(),
            events,
        }
    }

    /// About how much memory it takes.
    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Slice>()
            + (self.middle.len() + self.end.len()) * std::mem::size_of::<TimedEvent>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::InputEvent;
    use crate::timeops::{cut, insert_time, retime, At, Gap, Join, Subdivide};

    fn long(n: u64) -> Recording {
        Recording {
            header: Header::new(false),
            events: (0..n)
                .map(|i| TimedEvent {
                    t: i * 1_000,
                    event: InputEvent::MoveRel {
                        dx: (i % 7) as i32 - 3,
                        dy: (i % 5) as i32 - 2,
                    },
                })
                .collect(),
        }
    }

    #[test]
    fn edits_keep_only_what_changed() {
        let r = long(500_000);
        let mut one = r.clone();
        one.events[250_000].event = InputEvent::MoveRel { dx: 9, dy: 9 };
        let back = Slice::back_to(&r, &one);
        assert_eq!(back.restore(&one), r);
        assert!(back.bytes() < 1_000, "{}", back.bytes());

        // Closing up time shifts the whole tail, which is still cheap.
        let shorter = cut(&r, &(100_000_000..101_000_000), Gap::Close, Join::Meet).unwrap();
        let back = Slice::back_to(&r, &shorter.recording);
        assert_eq!(back.restore(&shorter.recording), r);
        assert!(back.bytes() < 100_000, "{}", back.bytes());
    }

    #[test]
    fn every_kind_of_edit_goes_back_exactly() {
        let r = long(2_000);
        let edits = [
            insert_time(&r, At::Before(500_000), 30_000)
                .unwrap()
                .recording,
            retime(&r, &(100_000..900_000), 400_000, Subdivide::Fill)
                .unwrap()
                .recording,
            cut(&r, &(0..1_000_000), Gap::Close, Join::Meet)
                .unwrap()
                .recording,
            Recording {
                header: Header::new(true),
                events: Vec::new(),
            },
            long(3),
        ];
        for now in &edits {
            let back = Slice::back_to(&r, now);
            assert_eq!(back.restore(now), r);
            let forward = Slice::back_to(now, &r);
            assert_eq!(forward.restore(&r), *now);
        }
    }

    #[test]
    fn random_pairs_go_back_exactly() {
        let mut seed = 1u64;
        let mut next = |below: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % below.max(1)
        };
        for _ in 0..20_000 {
            let base = long(next(12));
            let mut other = base.clone();
            for _ in 0..next(4) {
                let n = other.events.len() as u64;
                match next(4) {
                    0 if n > 0 => {
                        other.events.remove(next(n) as usize);
                    }
                    1 => {
                        let at = next(n + 1) as usize;
                        let t = other.events.get(at).map_or(20_000, |e| e.t);
                        other.events.insert(
                            at,
                            TimedEvent {
                                t,
                                event: InputEvent::END_MARKER,
                            },
                        );
                    }
                    2 => {
                        let from = next(n + 1) as usize;
                        for e in &mut other.events[from..] {
                            e.t += 7;
                        }
                    }
                    _ if n > 0 => {
                        let at = next(n) as usize;
                        other.events[at].event = InputEvent::MoveRel { dx: 1, dy: 1 };
                    }
                    _ => {}
                }
            }
            assert_eq!(Slice::back_to(&base, &other).restore(&other), base);
            assert_eq!(Slice::back_to(&other, &base).restore(&base), other);
        }
    }

    #[test]
    fn a_hundred_small_edits_of_a_long_script_stay_small() {
        let mut now = long(500_000);
        let mut total = 0;
        for k in 0..100 {
            let old = now.clone();
            now.events[k * 4_999].event = InputEvent::MoveRel { dx: 4, dy: 4 };
            total += Slice::back_to(&old, &now).bytes();
        }
        assert!(total < 50 << 20, "{total}");
        assert!(total < 1 << 20, "{total}");
    }
}
