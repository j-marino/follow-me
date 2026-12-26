//! Turns a stream of physical events into a clean recording.

use crate::event::{CapturedEvent, InputEvent, MouseButton, TimedEvent};
use crate::hotkey::Hotkeys;
use crate::keys::Key;
use crate::recording::RecordingWriter;
use anyhow::Result;
use std::collections::HashSet;
use std::io::Write;

pub struct Recorder<W: Write> {
    writer: RecordingWriter<W>,
    start_us: u64,
    hotkeys: Hotkeys,
    keys: HashSet<Key>,
    buttons: HashSet<MouseButton>,
    pub count: u64,
}

impl<W: Write> Recorder<W> {
    pub fn new(writer: RecordingWriter<W>, start_us: u64, hotkeys: Hotkeys) -> Self {
        Recorder {
            writer,
            start_us,
            hotkeys,
            keys: HashSet::new(),
            buttons: HashSet::new(),
            count: 0,
        }
    }

    /// Records an event, dropping what must not be replayed: hotkeys, OS key
    /// auto-repeat, and releases of keys that were already down when recording
    /// started (such as the tail of the start hotkey).
    pub fn feed(&mut self, captured: &CapturedEvent) -> Result<()> {
        match self.accept(captured) {
            Some(event) => self.write(&event),
            None => Ok(()),
        }
    }

    /// The first half of [`Self::feed`], for holding events back: what to
    /// record for an event, if anything.
    pub fn accept(&mut self, captured: &CapturedEvent) -> Option<TimedEvent> {
        let keep = match captured.event {
            InputEvent::Key { key, .. } if self.hotkeys.contains(key) => false,
            InputEvent::Key { key, down: true } => self.keys.insert(key),
            InputEvent::Key { key, down: false } => self.keys.remove(&key),
            InputEvent::Button { button, down: true } => self.buttons.insert(button),
            InputEvent::Button {
                button,
                down: false,
            } => self.buttons.remove(&button),
            _ => true,
        };
        keep.then(|| TimedEvent {
            t: captured.at_us.saturating_sub(self.start_us),
            event: captured.event,
        })
    }

    /// The second half of [`Self::feed`].
    pub fn write(&mut self, event: &TimedEvent) -> Result<()> {
        self.writer.write(event)?;
        self.count += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{Header, Recording};

    fn k(name: &str) -> Key {
        Key::from_name(name).unwrap()
    }

    #[test]
    fn filters_hotkeys_autorepeat_and_orphan_releases() {
        let hotkeys = Hotkeys {
            record: k("F9"),
            play_pause: k("F10"),
            panic: k("F12"),
            overlay: k("F8"),
        };
        let mut buf = Vec::new();
        {
            let writer = RecordingWriter::new(&mut buf, &Header::new(false)).unwrap();
            let mut rec = Recorder::new(writer, 1000, hotkeys);
            let stream = [
                (1001, k("F9"), false),
                (1002, k("KeyQ"), false),
                (1100, k("KeyW"), true),
                (1200, k("KeyW"), true),
                (1300, k("KeyW"), false),
                (1400, k("F9"), true),
            ];
            for (at_us, key, down) in stream {
                rec.feed(&CapturedEvent::new(at_us, InputEvent::Key { key, down }))
                    .unwrap();
            }
            assert_eq!(rec.count, 2);
        }
        let parsed = Recording::parse(std::str::from_utf8(&buf).unwrap()).unwrap();
        assert_eq!(
            parsed.events,
            vec![
                TimedEvent {
                    t: 100,
                    event: InputEvent::Key {
                        key: k("KeyW"),
                        down: true
                    }
                },
                TimedEvent {
                    t: 300,
                    event: InputEvent::Key {
                        key: k("KeyW"),
                        down: false
                    }
                },
            ]
        );
    }
}
