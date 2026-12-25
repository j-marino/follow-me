//! OS-independent core of follow-me: event model, file formats, player,
//! recorder, presets and scheduler. Nothing in here touches an input device;
//! the OS-specific side implements [`player::Injector`] in `follow-backend`.

pub mod amend;
pub mod duration;
pub mod event;
pub mod hotkey;
pub mod keys;
pub mod math;
pub mod mathify;
pub mod player;
pub mod preset;
pub mod recorder;
pub mod recording;
pub mod scheduler;
pub mod trace;
pub mod vary;
