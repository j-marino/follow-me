//! The `recording.jsonl` format: one header line, then one event per line.

use crate::event::{InputEvent, TimedEvent};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::ops::Range;

pub const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub format: u32,
    pub os: String,
    /// The pointer was driven to the top-left corner before recording, so
    /// relative motion can reproduce screen positions.
    #[serde(default)]
    pub homed: bool,
}

impl Header {
    pub fn new(homed: bool) -> Self {
        Header {
            format: FORMAT_VERSION,
            os: std::env::consts::OS.to_string(),
            homed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    pub header: Header,
    pub events: Vec<TimedEvent>,
}

impl Recording {
    /// Parses a recording. A cut-off final line, as left by a crash while
    /// recording, is dropped; any other bad line is an error.
    pub fn parse(text: &str) -> Result<Recording> {
        let ends_cleanly = text.ends_with('\n');
        let lines: Vec<&str> = text.lines().collect();
        let mut iter = lines.iter().enumerate();
        let (_, first) = iter.next().context("recording is empty")?;
        let header: Header = serde_json::from_str(first).context("line 1: invalid header")?;
        if header.format != FORMAT_VERSION {
            bail!(
                "unsupported recording format {} (expected {FORMAT_VERSION})",
                header.format
            );
        }
        let mut events = Vec::new();
        let mut last_t = 0;
        for (i, line) in iter {
            if line.trim().is_empty() {
                continue;
            }
            let event: TimedEvent = match serde_json::from_str(line) {
                Ok(e) => e,
                Err(_) if !ends_cleanly && i + 1 == lines.len() => break,
                Err(e) => bail!("line {}: {e}", i + 1),
            };
            if event.t < last_t {
                bail!(
                    "line {}: time {} is earlier than the previous event ({last_t})",
                    i + 1,
                    event.t
                );
            }
            last_t = event.t;
            events.push(event);
        }
        Ok(Recording { header, events })
    }

    pub fn to_jsonl(&self) -> Result<String> {
        let mut out = serde_json::to_string(&self.header)?;
        out.push('\n');
        for e in &self.events {
            out.push_str(&serde_json::to_string(e)?);
            out.push('\n');
        }
        Ok(out)
    }

    pub fn duration_us(&self) -> u64 {
        self.events.last().map_or(0, |e| e.t)
    }

    /// The part in `kept`, for [`crate::timeops::trim`], and where each event
    /// went. What's held at either cut is pressed or let go exactly there.
    /// `lead` is motion to play first, which everything kept comes after.
    pub(crate) fn cut_out(
        &self,
        kept: Range<u64>,
        lead: &[TimedEvent],
    ) -> (Recording, Vec<Option<usize>>) {
        let (start_us, end) = (kept.start, kept.end);
        let duration = self.duration_us();
        let to_end = end >= duration;
        let mut moved = vec![None; self.events.len()];
        if start_us == 0 && end == duration && lead.is_empty() {
            let unmoved = (0..self.events.len()).map(Some).collect();
            return (self.clone(), unmoved);
        }

        let first = self.events.partition_point(|e| e.t < start_us);
        let mut held = Vec::new();
        let (mut last_abs, mut last_rel) = (None, None);
        let mut pressed_by = Vec::new();
        for (i, e) in self.events[..first].iter().enumerate() {
            track(&mut held, e.event);
            match e.event {
                InputEvent::MoveAbs { .. } => last_abs = Some(i),
                InputEvent::MoveRel { dx, dy } if (dx, dy) != (0, 0) => last_rel = Some(i),
                InputEvent::Key { .. } | InputEvent::Button { .. } if is_down(e.event) => {
                    pressed_by.push(i);
                }
                _ => {}
            }
        }

        let past = if to_end {
            self.events.len()
        } else {
            let mut past = self.events.partition_point(|e| e.t < end);
            while let Some(e) = self.events.get(past).filter(|e| e.t == end) {
                if is_down(e.event) {
                    break;
                }
                past += 1;
            }
            past
        };

        let mut kept: Vec<TimedEvent> = self.events[first..past].to_vec();
        let mut kept_from: Vec<usize> = (first..past).collect();
        // Let go exactly at the new start: neither pressed nor released, or it
        // would become a click. But not if something was pressed or scrolled
        // first in that microsecond, as it was held for that: Ctrl+T stays one.
        let used = kept
            .iter()
            .position(|e| {
                let scrolls = matches!(e.event, InputEvent::Wheel { .. });
                is_down(e.event) || (scrolls && !e.event.is_end_marker())
            })
            .unwrap_or(kept.len());
        let mut let_go = Vec::new();
        held.retain(|down| {
            let next = kept.iter().position(|e| same_input(e.event, *down));
            match next {
                Some(i) if i < used && kept[i].t == start_us && !is_down(kept[i].event) => {
                    let_go.push(i);
                    false
                }
                _ => true,
            }
        });
        let_go.sort_unstable();
        for i in let_go.into_iter().rev() {
            kept.remove(i);
            kept_from.remove(i);
        }

        // Skipped relative motion is just turning, so isn't replayed unless
        // something has to travel there.
        let mut events = lead.to_vec();
        let lead_us = lead.last().map_or(0, |e| e.t);
        if let (Some(arrives), Some(last)) = (events.len().checked_sub(1), last_rel) {
            moved[last] = Some(arrives);
        }
        let at_start = |event| TimedEvent { t: lead_us, event };
        if let Some(i) = last_abs {
            moved[i] = Some(events.len());
            events.push(at_start(self.events[i].event));
        }
        for down in held {
            if let Some(&i) = pressed_by
                .iter()
                .rev()
                .find(|&&i| self.events[i].event == down)
            {
                moved[i] = Some(events.len());
            }
            events.push(at_start(down));
        }
        for (e, i) in kept.into_iter().zip(kept_from) {
            moved[i] = Some(events.len());
            events.push(TimedEvent {
                t: lead_us + (e.t - start_us),
                event: e.event,
            });
        }

        let length = lead_us + (end - start_us);
        if !to_end {
            let mut held = Vec::new();
            for e in &events {
                track(&mut held, e.event);
            }
            // In reverse, so modifiers come up last.
            events.extend(held.into_iter().rev().map(|down| TimedEvent {
                t: length,
                event: released(down),
            }));
        }
        // Movement can't hold a new end, as a mouse mode may drop it. An end that
        // was already the script's plays for as long as it did.
        if events
            .last()
            .is_none_or(|e| e.t < length || (!to_end && e.event.is_motion()))
        {
            events.push(TimedEvent {
                t: length,
                event: InputEvent::END_MARKER,
            });
        }
        let out = Recording {
            header: self.header.clone(),
            events,
        };
        (out, moved)
    }
}

pub(crate) fn same_input(a: InputEvent, b: InputEvent) -> bool {
    match (a, b) {
        (InputEvent::Key { key: a, .. }, InputEvent::Key { key: b, .. }) => a == b,
        (InputEvent::Button { button: a, .. }, InputEvent::Button { button: b, .. }) => a == b,
        _ => false,
    }
}

pub(crate) fn is_down(event: InputEvent) -> bool {
    matches!(
        event,
        InputEvent::Key { down: true, .. } | InputEvent::Button { down: true, .. }
    )
}

pub(crate) fn released(event: InputEvent) -> InputEvent {
    match event {
        InputEvent::Key { key, .. } => InputEvent::Key { key, down: false },
        InputEvent::Button { button, .. } => InputEvent::Button {
            button,
            down: false,
        },
        other => other,
    }
}

/// Updates what's held, as the presses in the order they went down.
pub(crate) fn track(held: &mut Vec<InputEvent>, event: InputEvent) {
    if matches!(event, InputEvent::Key { .. } | InputEvent::Button { .. }) {
        held.retain(|h| !same_input(*h, event));
        if is_down(event) {
            held.push(event);
        }
    }
}

/// Streams a recording to disk, flushing each line so a crash loses little.
pub struct RecordingWriter<W: Write> {
    out: W,
}

impl<W: Write> RecordingWriter<W> {
    pub fn new(mut out: W, header: &Header) -> Result<Self> {
        writeln!(out, "{}", serde_json::to_string(header)?)?;
        out.flush()?;
        Ok(RecordingWriter { out })
    }

    pub fn write(&mut self, event: &TimedEvent) -> Result<()> {
        writeln!(self.out, "{}", serde_json::to_string(event)?)?;
        self.out.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Key;
    use crate::preset::MouseMode;
    use crate::timeops::{self, Join};

    fn trim(r: &Recording, from: u64, to: Option<u64>) -> Result<Recording> {
        let kept = from..to.unwrap_or_else(|| r.duration_us());
        timeops::trim(r, &kept, Join::Meet).map(|edit| edit.recording)
    }

    fn key(name: &str, down: bool) -> InputEvent {
        InputEvent::Key {
            key: Key::from_name(name).unwrap(),
            down,
        }
    }

    fn sample() -> Recording {
        Recording {
            header: Header {
                format: 1,
                os: "linux".into(),
                homed: false,
            },
            events: vec![
                TimedEvent {
                    t: 0,
                    event: key("KeyW", true),
                },
                TimedEvent {
                    t: 100,
                    event: InputEvent::MoveRel { dx: 5, dy: -3 },
                },
                TimedEvent {
                    t: 200,
                    event: key("KeyA", true),
                },
                TimedEvent {
                    t: 300,
                    event: key("KeyA", false),
                },
                TimedEvent {
                    t: 400,
                    event: key("KeyW", false),
                },
            ],
        }
    }

    #[test]
    fn round_trips_and_stays_readable() {
        let r = sample();
        let text = r.to_jsonl().unwrap();
        assert_eq!(Recording::parse(&text).unwrap(), r);
        assert!(
            text.contains(r#"{"t":0,"e":"key","key":"KeyW","down":true}"#),
            "{text}"
        );
    }

    #[test]
    fn tolerates_only_a_cut_off_final_line() {
        let text = sample().to_jsonl().unwrap();
        let cut = &text[..text.len() - 5];
        assert_eq!(Recording::parse(cut).unwrap().events.len(), 4);

        let corrupt_middle = text.replacen("\"key\",\"key\"", "\"nope\",\"key\"", 1);
        assert!(Recording::parse(&corrupt_middle).is_err());
    }

    #[test]
    fn rejects_unknown_format_and_backward_time() {
        assert!(Recording::parse("{\"format\":99,\"os\":\"x\"}\n").is_err());
        let text = "{\"format\":1,\"os\":\"x\"}\n{\"t\":5,\"e\":\"wheel\",\"dx\":0,\"dy\":1}\n{\"t\":1,\"e\":\"wheel\",\"dx\":0,\"dy\":1}\n";
        let err = Recording::parse(text).unwrap_err().to_string();
        assert!(err.contains("line 3"), "{err}");
    }

    #[test]
    fn trim_rebases_and_keeps_keys_held_across_the_cut() {
        let t = trim(&sample(), 150, Some(350)).unwrap();
        assert_eq!(
            t.events,
            vec![
                TimedEvent {
                    t: 0,
                    event: key("KeyW", true)
                },
                TimedEvent {
                    t: 50,
                    event: key("KeyA", true)
                },
                TimedEvent {
                    t: 150,
                    event: key("KeyA", false)
                },
                // Still held at the cut, so let go there.
                TimedEvent {
                    t: 200,
                    event: key("KeyW", false)
                },
            ]
        );
    }

    #[test]
    fn trim_carries_skipped_motion_only_where_a_homed_script_will_home() {
        let mut r = sample();
        r.header.homed = true;
        let moves = |mode| {
            let join = Join::for_trim(&r, mode, 1.0);
            let out = timeops::trim(&r, &(150..r.duration_us()), join).unwrap();
            crate::amend::path(&out.recording, false)
                .last()
                .map(|p| (p.x, p.y))
        };
        let whole = crate::amend::path(&r, false).last().map(|p| (p.x, p.y));
        assert_eq!(moves(MouseMode::Absolute), whole, "it ends where it did");
        assert_ne!(moves(MouseMode::Relative), whole, "it isn't homed there");
    }

    fn made(events: Vec<(u64, InputEvent)>) -> Recording {
        Recording {
            header: Header::new(false),
            events: events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        }
    }

    fn keep(r: &Recording, from: u64, to: Option<u64>) -> Option<Recording> {
        trim(r, from, to).ok()
    }

    #[test]
    fn trimming_inside_a_hold_keeps_the_hold_and_its_length() {
        let hold = made(vec![
            (0, key("KeyW", true)),
            (10_000_000, key("KeyW", false)),
        ]);
        let cut = keep(&hold, 2_000_000, Some(7_000_000)).unwrap();
        assert_eq!(cut.duration_us(), 5_000_000);
        assert_eq!(cut.events[0].event, key("KeyW", true));
        assert_eq!(cut.events.last().unwrap().event, key("KeyW", false));

        let from_inside = keep(&hold, 2_000_000, None).unwrap();
        assert_eq!(from_inside.duration_us(), 8_000_000);
    }

    #[test]
    fn trimming_keeps_pauses() {
        let r = made(vec![
            (0, key("KeyA", true)),
            (100, key("KeyA", false)),
            (9_000, key("KeyB", true)),
        ]);
        assert_eq!(keep(&r, 1_000, Some(6_000)).unwrap().duration_us(), 5_000);
    }

    #[test]
    fn trimming_from_a_release_doesnt_invent_a_press() {
        let r = made(vec![
            (0, key("KeyA", true)),
            (500, key("KeyA", false)),
            (900, InputEvent::MoveRel { dx: 3, dy: 0 }),
        ]);
        let cut = keep(&r, 500, None).unwrap();
        assert!(!cut
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::Key { .. })));
    }

    #[test]
    fn trimming_to_a_release_keeps_the_lines_last_step() {
        let left = |down| InputEvent::Button {
            button: crate::event::MouseButton::Left,
            down,
        };
        let step = InputEvent::MoveRel { dx: 5, dy: 0 };
        let r = made(vec![
            (0, left(true)),
            (100, step),
            (200, step),
            (200, left(false)),
            (200, key("KeyB", true)),
            (300, key("KeyB", false)),
        ]);
        let cut = keep(&r, 0, Some(200)).unwrap();
        let played: Vec<InputEvent> = cut.events.iter().map(|e| e.event).collect();
        assert_eq!(played, [left(true), step, step, left(false)]);
    }

    #[test]
    fn trimming_to_the_end_changes_nothing() {
        let r = sample();
        assert_eq!(keep(&r, 0, Some(r.duration_us())), Some(r.clone()));
        assert_eq!(keep(&r, 0, None), Some(r));
    }

    #[test]
    fn a_start_past_the_end_is_refused() {
        let r = made(vec![(5, InputEvent::MoveAbs { x: 4, y: 4 })]);
        assert_eq!(keep(&r, 999, None), None);
        assert_eq!(keep(&r, 5, None), None);
    }

    #[test]
    fn trimming_from_a_chord_keeps_it_a_chord() {
        let r = made(vec![
            (0, key("ControlLeft", true)),
            (1000, key("KeyT", true)),
            (1000, key("KeyT", false)),
            (1000, key("ControlLeft", false)),
            (2000, key("KeyB", true)),
        ]);
        let cut = keep(&r, 1000, None).unwrap();
        assert_eq!(
            cut.events[0].event,
            key("ControlLeft", true),
            "still Ctrl+T"
        );
    }

    #[test]
    fn trimming_only_the_start_doesnt_lengthen_what_plays_without_the_mouse() {
        let r = made(vec![
            (0, key("KeyW", true)),
            (2_000, key("KeyW", false)),
            (10_000, InputEvent::MoveRel { dx: 3, dy: 0 }),
        ]);
        let cut = keep(&r, 500, None).unwrap();
        let played = crate::math::correct(&cut, crate::math::MouseCorrection::Remove);
        assert_eq!(played.duration_us(), 1_500);
    }

    #[test]
    fn trimming_to_a_moment_keeps_what_follows_its_scroll() {
        let step = InputEvent::MoveRel { dx: 5, dy: 0 };
        let wheel = InputEvent::Wheel { dx: 0, dy: 1 };
        let r = made(vec![
            (0, key("KeyW", true)),
            (200, wheel),
            (200, step),
            (200, key("KeyW", false)),
            (300, key("KeyB", true)),
        ]);
        let cut = keep(&r, 0, Some(200)).unwrap();
        assert!(
            cut.events.iter().any(|e| e.event == step)
                && cut.events.iter().any(|e| e.event == wheel)
        );
    }

    #[test]
    fn an_end_marker_at_the_new_start_isnt_a_use_of_what_is_held() {
        let left = |down| InputEvent::Button {
            button: crate::event::MouseButton::Left,
            down,
        };
        let r = Recording {
            header: Header::new(false),
            events: [
                (0, left(true)),
                (500_000, InputEvent::END_MARKER),
                (500_000, left(false)),
                (900_000, InputEvent::MoveRel { dx: 5, dy: 0 }),
            ]
            .map(|(t, event)| TimedEvent { t, event })
            .to_vec(),
        };
        let out = trim(&r, 500_000, None).unwrap();
        assert!(!out
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::Button { .. })));
    }
}
