//! How large a template can be. Far tighter than for presets, as templates come
//! from other people. A change to what's accepted needs a new `format`.

pub const BYTES: usize = 1024 * 1024;
pub const WRITTEN_STEPS: usize = 10_000;
/// Steps inside one another, the top ones being the first level.
pub const LEVELS: u32 = 16;
pub const STEPS_AFTER_REPEATS: u64 = 200_000;
pub const SAMPLES: u64 = 2_000_000;
pub const EVENTS: u64 = 500_000;
pub const HOURS: u64 = 24;
pub const DURATION_CHARS: usize = 32;
pub const INPUTS: usize = 16;
/// Movement in one step, after calibration.
pub const COUNTS: u64 = 1_000_000;
pub const PIXELS: u64 = 100_000;
pub const NOTCHES: u64 = 1_000;
pub const DESCRIPTION_CHARS: usize = 500;
pub const PROBLEMS: usize = 20;
pub const SCANNED: usize = 5_000;
/// What one import takes at most.
pub const IMPORT_TEMPLATES: usize = 1_000;
pub const IMPORT_BYTES: usize = 32 << 20;
pub const PARTS: usize = 8;
pub const PART_BYTES: usize = 60;
pub const ID_BYTES: usize = 150;

/// 1000000 as "1,000,000".
pub(super) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}
