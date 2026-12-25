//! The `recording.jsonl` format: one header line, then one event per line.

use crate::event::{InputEvent, TimedEvent};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;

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

    /// Keeps events in `[start, end)` and rebases them to zero. The result
    /// behaves as if playback had reached `start`: keys held across the cut
    /// are pressed at time 0, and the pointer position is carried over.
    pub fn trim(&self, start_us: u64, end_us: Option<u64>) -> Recording {
        let mut held_keys = Vec::new();
        let mut held_buttons = Vec::new();
        let mut last_abs = None;
        let (mut rel_x, mut rel_y) = (0i32, 0i32);
        let mut events = Vec::new();

        for e in self.events.iter().take_while(|e| e.t < start_us) {
            match e.event {
                InputEvent::Key { key, down } => {
                    held_keys.retain(|k| *k != key);
                    if down {
                        held_keys.push(key);
                    }
                }
                InputEvent::Button { button, down } => {
                    held_buttons.retain(|b| *b != button);
                    if down {
                        held_buttons.push(button);
                    }
                }
                InputEvent::MoveAbs { .. } => last_abs = Some(e.event),
                InputEvent::MoveRel { dx, dy } => {
                    rel_x = rel_x.saturating_add(dx);
                    rel_y = rel_y.saturating_add(dy);
                }
                InputEvent::Wheel { .. } => {}
            }
        }
        let at_zero = |event| TimedEvent { t: 0, event };
        if let Some(m) = last_abs {
            events.push(at_zero(m));
        }
        // Only a homed recording needs the skipped motion: elsewhere relative
        // motion is just turning, and the cut should not replay a turn.
        if self.header.homed && (rel_x != 0 || rel_y != 0) {
            events.push(at_zero(InputEvent::MoveRel {
                dx: rel_x,
                dy: rel_y,
            }));
        }
        for key in held_keys {
            events.push(at_zero(InputEvent::Key { key, down: true }));
        }
        for button in held_buttons {
            events.push(at_zero(InputEvent::Button { button, down: true }));
        }
        events.extend(
            self.events
                .iter()
                .filter(|e| e.t >= start_us && end_us.is_none_or(|end| e.t < end))
                .map(|e| TimedEvent {
                    t: e.t - start_us,
                    event: e.event,
                }),
        );
        Recording {
            header: self.header.clone(),
            events,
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
        let t = sample().trim(150, Some(350));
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
            ]
        );
    }

    #[test]
    fn trim_carries_skipped_motion_only_for_homed_recordings() {
        let mut r = sample();
        assert!(!r
            .trim(150, None)
            .events
            .iter()
            .any(|e| matches!(e.event, InputEvent::MoveRel { .. })));
        r.header.homed = true;
        assert_eq!(
            r.trim(150, None).events[0].event,
            InputEvent::MoveRel { dx: 5, dy: -3 }
        );
    }
}
