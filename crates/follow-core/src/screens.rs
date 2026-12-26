//! The monitor drawn in the editor and overlay: which one, how big, and where.
//!
//! Its settings have their own file, `view.toml`, as older versions refuse a
//! `config.toml` with keys they don't know.

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

/// A rectangle of the desktop, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    pub fn centre(&self) -> (f64, f64) {
        (
            f64::from(self.x) + f64::from(self.width) / 2.0,
            f64::from(self.y) + f64::from(self.height) / 2.0,
        )
    }

    /// The smallest area around all of them.
    pub fn around(areas: &[Area]) -> Option<Area> {
        let x = areas.iter().map(|a| a.x).min()?;
        let y = areas.iter().map(|a| a.y).min()?;
        let right = areas.iter().map(|a| a.x.saturating_add(a.width)).max()?;
        let bottom = areas.iter().map(|a| a.y.saturating_add(a.height)).max()?;
        Some(Area::new(
            x,
            y,
            right.saturating_sub(x),
            bottom.saturating_sub(y),
        ))
    }
}

/// The sizes offered, by shape.
pub const STANDARD: [(&str, &[(i32, i32)]); 4] = [
    (
        "16:9",
        &[
            (1280, 720),
            (1366, 768),
            (1600, 900),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (5120, 2880),
            (7680, 4320),
        ],
    ),
    (
        "16:10",
        &[(1280, 800), (1680, 1050), (1920, 1200), (2560, 1600)],
    ),
    ("4:3 and 5:4", &[(1600, 1200), (1280, 1024)]),
    (
        "Ultrawide",
        &[
            (2560, 1080),
            (3440, 1440),
            (3840, 1600),
            (3840, 1080),
            (5120, 1440),
            (5120, 2160),
        ],
    ),
];

const SIDE: std::ops::RangeInclusive<i32> = 320..=16384;
const PLACE: std::ops::RangeInclusive<i32> = -32768..=32767;
/// Shown when nothing at all is known.
const ASSUMED: (i32, i32) = (1920, 1080);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    #[default]
    Detected,
    Standard,
    Custom,
}

/// What the user chose. Unknown keys are allowed, so newer files still load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorView {
    pub show: bool,
    pub source: Source,
    /// Which detected monitor, with the primary first.
    pub index: usize,
    pub width: i32,
    pub height: i32,
    pub left: i32,
    pub top: i32,
}

impl Default for MonitorView {
    fn default() -> Self {
        MonitorView {
            show: true,
            source: Source::Detected,
            index: 0,
            width: ASSUMED.0,
            height: ASSUMED.1,
            left: 0,
            top: 0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewSettings {
    pub monitor: MonitorView,
}

impl MonitorView {
    pub fn validate(&self) -> Result<()> {
        match self.source {
            Source::Detected => {}
            Source::Standard => ensure!(
                STANDARD
                    .iter()
                    .any(|(_, sizes)| sizes.contains(&(self.width, self.height))),
                "{}×{} isn't one of the standard sizes; use Custom for it",
                self.width,
                self.height
            ),
            Source::Custom => {
                ensure!(
                    SIDE.contains(&self.width) && SIDE.contains(&self.height),
                    "each side must be from {} to {} pixels",
                    SIDE.start(),
                    SIDE.end()
                );
                ensure!(
                    PLACE.contains(&self.left) && PLACE.contains(&self.top),
                    "left and top must be from {} to {}",
                    PLACE.start(),
                    PLACE.end()
                );
            }
        }
        Ok(())
    }

    /// What to draw. `detected` is in desktop coordinates, primary first, and
    /// `size_only` is for systems that don't say where monitors are.
    pub fn screens(&self, detected: &[Area], size_only: Option<(i32, i32)>) -> Screens {
        let assumed = size_only.unwrap_or(ASSUMED);
        let fallback = [Area::new(0, 0, assumed.0, assumed.1)];
        let real = if detected.is_empty() {
            &fallback[..]
        } else {
            detected
        };
        // A monitor that's been unplugged gives way to the primary.
        let chosen = if self.index < real.len() {
            self.index
        } else {
            0
        };
        let real_monitor = real[chosen];
        let desktop = Area::around(real).unwrap_or(real_monitor);
        let (areas, main, note) = match self.source {
            Source::Detected => {
                let note = match (detected.is_empty(), size_only) {
                    (false, _) => None,
                    (true, Some(_)) => Some("position unknown"),
                    (true, None) => Some("assumed"),
                };
                (real.to_vec(), chosen, note)
            }
            Source::Standard => (vec![Area::new(0, 0, self.width, self.height)], 0, None),
            Source::Custom => (
                vec![Area::new(self.left, self.top, self.width, self.height)],
                0,
                None,
            ),
        };
        Screens {
            areas,
            main,
            real_monitor,
            desktop,
            note,
        }
    }
}

/// Where a script's coordinates sit on the monitors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placed {
    /// It starts at the pointer, `start` pixels from the monitor's centre.
    Relative { start: (f64, f64), scale: f64 },
    /// Its coordinates are the desktop's.
    Absolute,
    /// Its zero is the desktop's top-left, where it homes.
    Homed,
}

/// A monitor in a script's own coordinates: left, top, right and bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Border {
    pub min: (f64, f64),
    pub max: (f64, f64),
    pub size: (i32, i32),
}

impl Border {
    pub fn centre(&self) -> (f64, f64) {
        (
            (self.min.0 + self.max.0) / 2.0,
            (self.min.1 + self.max.1) / 2.0,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screens {
    /// The monitors to draw, in desktop coordinates.
    pub areas: Vec<Area>,
    pub main: usize,
    /// The real monitor that a relative script's start is measured from.
    pub real_monitor: Area,
    pub desktop: Area,
    /// What isn't known about them.
    pub note: Option<&'static str>,
}

impl Screens {
    /// The main monitor first. A relative script has no position, so only gets
    /// the main one.
    pub fn borders(&self, placed: Placed) -> Vec<Border> {
        let Some(&main) = self.areas.get(self.main) else {
            return Vec::new();
        };
        let size = |a: &Area| (a.width, a.height);
        match placed {
            Placed::Relative { start, scale } => {
                let centre = (-start.0 / scale, -start.1 / scale);
                let half = (
                    f64::from(main.width) / 2.0 / scale,
                    f64::from(main.height) / 2.0 / scale,
                );
                vec![Border {
                    min: (centre.0 - half.0, centre.1 - half.1),
                    max: (centre.0 + half.0, centre.1 + half.1),
                    size: size(&main),
                }]
            }
            Placed::Absolute | Placed::Homed => {
                let corner = match (placed, Area::around(&self.areas)) {
                    (Placed::Homed, Some(all)) => (all.x, all.y),
                    _ => (0, 0),
                };
                let others = (0..self.areas.len()).filter(|&i| i != self.main);
                std::iter::once(self.main)
                    .chain(others)
                    .map(|i| {
                        let a = &self.areas[i];
                        let min = (
                            f64::from(a.x) - f64::from(corner.0),
                            f64::from(a.y) - f64::from(corner.1),
                        );
                        Border {
                            min,
                            max: (min.0 + f64::from(a.width), min.1 + f64::from(a.height)),
                            size: size(a),
                        }
                    })
                    .collect()
            }
        }
    }

    /// Where on the desktop a relative script starts.
    pub fn start_on_desktop(&self, start: (f64, f64)) -> (f64, f64) {
        let centre = self.real_monitor.centre();
        (centre.0 + start.0, centre.1 + start.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CENTRED: Placed = Placed::Relative {
        start: (0.0, 0.0),
        scale: 1.0,
    };

    fn two() -> Vec<Area> {
        vec![Area::new(0, 0, 1920, 1080), Area::new(-1920, 0, 1920, 1080)]
    }

    #[test]
    fn a_relative_script_has_its_monitor_around_the_start() {
        let screens = MonitorView::default().screens(&two(), None);
        let borders = screens.borders(CENTRED);
        assert_eq!(borders.len(), 1, "it has no position to show the others by");
        assert_eq!(borders[0].min, (-960.0, -540.0));
        assert_eq!(borders[0].max, (960.0, 540.0));
        assert_eq!(borders[0].centre(), (0.0, 0.0));
    }

    #[test]
    fn scale_and_start_apply_to_the_frame() {
        let screens = MonitorView::default().screens(&two(), None);
        let borders = screens.borders(Placed::Relative {
            start: (100.0, -50.0),
            scale: 2.0,
        });
        assert_eq!(borders[0].centre(), (-50.0, 25.0));
        assert_eq!(borders[0].max.0 - borders[0].min.0, 960.0);
    }

    #[test]
    fn absolute_scripts_see_every_monitor_where_it_is() {
        let borders = MonitorView::default()
            .screens(&two(), None)
            .borders(Placed::Absolute);
        assert_eq!(borders[0].min, (0.0, 0.0));
        assert_eq!(borders[1].min, (-1920.0, 0.0));
    }

    #[test]
    fn homed_scripts_start_from_the_desktops_top_left() {
        let borders = MonitorView::default()
            .screens(&two(), None)
            .borders(Placed::Homed);
        assert_eq!(borders[0].min, (1920.0, 0.0));
        assert_eq!(borders[1].min, (0.0, 0.0));
    }

    #[test]
    fn two_monitors_start_a_script_at_a_centre_not_the_seam() {
        let side_by_side = [Area::new(0, 0, 1920, 1080), Area::new(1920, 0, 1920, 1080)];
        let mut view = MonitorView::default();
        let start = |view: &MonitorView| {
            view.screens(&side_by_side, None)
                .start_on_desktop((0.0, 0.0))
        };
        assert_eq!(start(&view), (960.0, 540.0));
        view.index = 1;
        assert_eq!(start(&view), (2880.0, 540.0));
        view.index = 5;
        assert_eq!(start(&view), (960.0, 540.0), "unplugged");
    }

    #[test]
    fn a_chosen_size_is_centred_on_the_real_monitor() {
        let view = MonitorView {
            source: Source::Standard,
            width: 1280,
            height: 720,
            ..Default::default()
        };
        let screens = view.screens(&two(), None);
        assert_eq!(screens.borders(CENTRED)[0].max, (640.0, 360.0));
        assert_eq!(screens.start_on_desktop((0.0, 0.0)), (960.0, 540.0));
        assert_eq!(screens.desktop, Area::new(-1920, 0, 3840, 1080));
    }

    #[test]
    fn what_isnt_known_is_said() {
        let view = MonitorView::default();
        let size = view.screens(&[], Some((2560, 1440)));
        assert_eq!(size.note, Some("position unknown"));
        assert_eq!(size.areas, [Area::new(0, 0, 2560, 1440)]);
        let none = view.screens(&[], None);
        assert_eq!(none.note, Some("assumed"));
        assert_eq!(none.areas, [Area::new(0, 0, 1920, 1080)]);
    }

    #[test]
    fn custom_values_are_checked() {
        let custom = |width, height, left| MonitorView {
            source: Source::Custom,
            width,
            height,
            left,
            ..Default::default()
        };
        assert!(custom(320, 16384, -32768).validate().is_ok());
        assert!(custom(319, 1080, 0).validate().is_err());
        assert!(custom(1920, 16385, 0).validate().is_err());
        assert!(custom(1920, 1080, 40000).validate().is_err());
        for (_, sizes) in STANDARD {
            for &(width, height) in sizes {
                let standard = MonitorView {
                    source: Source::Standard,
                    width,
                    height,
                    ..Default::default()
                };
                assert!(standard.validate().is_ok());
            }
        }
    }
}
