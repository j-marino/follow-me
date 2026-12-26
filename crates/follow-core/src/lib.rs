//! OS-independent core of follow-me: event model, file formats, player,
//! recorder, presets and scheduler. Nothing in here touches an input device;
//! the OS-specific side implements [`player::Injector`] in `follow-backend`.

pub mod amend;
pub mod duration;
pub mod event;
pub mod history;
pub mod hotkey;
pub mod hub;
pub mod keys;
pub mod math;
pub mod mathify;
pub mod player;
pub mod preset;
pub mod recorder;
pub mod recording;
pub mod scheduler;
pub mod screens;
pub mod selection;
pub mod templates;
pub mod timeops;
mod toml_guard;
pub mod trace;
pub mod transform;
pub mod vary;
