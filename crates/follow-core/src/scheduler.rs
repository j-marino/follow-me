//! Decides when presets run. Kept free of clocks and OS calls: the daemon
//! passes in the time and lock state, so behaviour is identical on every OS.

use crate::preset::{OnLocked, OnMissed, ScheduleConfig};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Duration, TimeZone};
use croner::Cron;
use std::str::FromStr;

/// A run this late counts as missed, e.g. the machine was asleep or the daemon
/// wasn't running.
const MISSED_AFTER_SECS: i64 = 60;

pub fn parse_cron(expression: &str) -> Result<Cron> {
    Cron::from_str(expression).map_err(|e| anyhow!("invalid cron expression {expression:?}: {e}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Run,
    SkippedLocked,
    SkippedBusy,
    SkippedMissed,
    /// Held until the screen is unlocked (`on_locked = "wait"`).
    Waiting,
}

struct Entry<Tz: TimeZone> {
    preset: String,
    cron: Cron,
    config: ScheduleConfig,
    next: Option<DateTime<Tz>>,
    waiting: bool,
}

pub struct Scheduler<Tz: TimeZone> {
    entries: Vec<Entry<Tz>>,
}

impl<Tz: TimeZone> Scheduler<Tz> {
    /// `since` is the last time the schedule was checked. Occurrences after it
    /// are still due, which is how runs missed while the daemon was down are
    /// noticed.
    pub fn new(items: Vec<(String, ScheduleConfig)>, since: DateTime<Tz>) -> Result<Self> {
        let mut entries = Vec::new();
        for (preset, config) in items {
            let cron = parse_cron(&config.cron)?;
            let next = next_after(&cron, &since);
            entries.push(Entry {
                preset,
                cron,
                config,
                next,
                waiting: false,
            });
        }
        Ok(Scheduler { entries })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The upcoming time for each preset, for display.
    pub fn upcoming(&self) -> Vec<(String, Option<DateTime<Tz>>)> {
        self.entries
            .iter()
            .map(|e| (e.preset.clone(), e.next.clone()))
            .collect()
    }

    /// Advances to `now` and returns what happened to each preset that was due.
    /// `locked` is only called when something is due, as checking can be slow.
    /// At most one preset runs per tick, and never while `busy`.
    pub fn tick(
        &mut self,
        now: &DateTime<Tz>,
        mut busy: bool,
        mut locked: impl FnMut() -> bool,
    ) -> Vec<(String, Decision)> {
        let mut out = Vec::new();
        let mut locked_state = None;
        let mut is_locked =
            |locked: &mut dyn FnMut() -> bool| *locked_state.get_or_insert_with(locked);

        for entry in &mut self.entries {
            let mut due = entry.waiting;
            let mut missed = false;
            // Several occurrences may have passed, e.g. after a long sleep;
            // they collapse into one decision.
            while let Some(next) = entry.next.clone().filter(|n| n <= now) {
                let late = now.clone().signed_duration_since(next.clone())
                    > Duration::seconds(MISSED_AFTER_SECS);
                due = true;
                missed = late;
                entry.next = next_after(&entry.cron, &next);
            }
            if !due {
                continue;
            }
            if missed && !entry.waiting && entry.config.on_missed == OnMissed::Skip {
                out.push((entry.preset.clone(), Decision::SkippedMissed));
                continue;
            }
            let decision = if is_locked(&mut locked) {
                match entry.config.on_locked {
                    OnLocked::Skip => {
                        entry.waiting = false;
                        Decision::SkippedLocked
                    }
                    OnLocked::Wait => {
                        // Only report the transition into waiting.
                        let already = entry.waiting;
                        entry.waiting = true;
                        if already {
                            continue;
                        }
                        Decision::Waiting
                    }
                }
            } else if busy {
                entry.waiting = false;
                Decision::SkippedBusy
            } else {
                entry.waiting = false;
                busy = true;
                Decision::Run
            };
            out.push((entry.preset.clone(), decision));
        }
        out
    }
}

/// `None` if the expression never matches again, such as 30 February.
fn next_after<Tz: TimeZone>(cron: &Cron, after: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    cron.find_next_occurrence(after, false).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Utc};

    fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        // 2026-12-21 is a Monday.
        Utc.with_ymd_and_hms(2026, 12, 21, h, m, s).unwrap()
    }
    fn cfg(cron: &str, on_missed: OnMissed, on_locked: OnLocked) -> ScheduleConfig {
        ScheduleConfig {
            cron: cron.into(),
            on_missed,
            on_locked,
        }
    }
    fn one(config: ScheduleConfig, since: DateTime<Utc>) -> Scheduler<Utc> {
        Scheduler::new(vec![("p".into(), config)], since).unwrap()
    }
    fn decisions(out: Vec<(String, Decision)>) -> Vec<Decision> {
        out.into_iter().map(|(_, d)| d).collect()
    }

    #[test]
    fn five_field_weekdays_use_standard_numbering() {
        // Crontab numbering: 1-5 is Monday to Friday.
        let cron = parse_cron("0 9 * * 1-5").unwrap();
        let sat = Utc.with_ymd_and_hms(2026, 12, 26, 0, 0, 0).unwrap();
        let next = cron.find_next_occurrence(&sat, false).unwrap();
        assert_eq!(next.weekday(), chrono::Weekday::Mon);
        assert_eq!(
            (next.day(), next.format("%H:%M").to_string().as_str()),
            (28, "09:00")
        );
    }

    #[test]
    fn fires_once_at_the_right_time() {
        let mut s = one(
            cfg("0 9 * * *", OnMissed::Skip, OnLocked::Skip),
            at(8, 59, 0),
        );
        assert!(s.tick(&at(8, 59, 59), false, || false).is_empty());
        assert_eq!(
            decisions(s.tick(&at(9, 0, 0), false, || false)),
            [Decision::Run]
        );
        assert!(s.tick(&at(9, 0, 1), false, || false).is_empty());
    }

    #[test]
    fn locked_skip_never_runs_for_that_occurrence() {
        let mut s = one(
            cfg("0 9 * * *", OnMissed::Skip, OnLocked::Skip),
            at(8, 0, 0),
        );
        assert_eq!(
            decisions(s.tick(&at(9, 0, 0), false, || true)),
            [Decision::SkippedLocked]
        );
        assert!(s.tick(&at(9, 0, 5), false, || false).is_empty());
    }

    #[test]
    fn locked_wait_runs_after_unlock() {
        let mut s = one(
            cfg("0 9 * * *", OnMissed::Skip, OnLocked::Wait),
            at(8, 0, 0),
        );
        assert_eq!(
            decisions(s.tick(&at(9, 0, 0), false, || true)),
            [Decision::Waiting]
        );
        assert!(s.tick(&at(9, 5, 0), false, || true).is_empty());
        assert_eq!(
            decisions(s.tick(&at(9, 10, 0), false, || false)),
            [Decision::Run]
        );
        assert!(s.tick(&at(9, 10, 1), false, || false).is_empty());
    }

    #[test]
    fn missed_runs_follow_policy_and_collapse_to_one() {
        let since = at(8, 0, 0);
        let mut skip = one(cfg("*/5 * * * *", OnMissed::Skip, OnLocked::Skip), since);
        assert_eq!(
            decisions(skip.tick(&at(10, 0, 30), false, || false)),
            [Decision::Run]
        );

        let mut skip = one(cfg("0 9 * * *", OnMissed::Skip, OnLocked::Skip), since);
        assert_eq!(
            decisions(skip.tick(&at(12, 0, 0), false, || false)),
            [Decision::SkippedMissed]
        );

        let mut once = one(cfg("0 9 * * *", OnMissed::RunOnce, OnLocked::Skip), since);
        assert_eq!(
            decisions(once.tick(&at(12, 0, 0), false, || false)),
            [Decision::Run]
        );
        assert!(once.tick(&at(12, 0, 1), false, || false).is_empty());
    }

    #[test]
    fn missed_run_once_still_respects_the_lock() {
        let mut s = one(
            cfg("0 9 * * *", OnMissed::RunOnce, OnLocked::Skip),
            at(8, 0, 0),
        );
        assert_eq!(
            decisions(s.tick(&at(12, 0, 0), false, || true)),
            [Decision::SkippedLocked]
        );
    }

    #[test]
    fn busy_skips_and_only_one_runs_per_tick() {
        let items = vec![
            (
                "a".to_string(),
                cfg("0 9 * * *", OnMissed::Skip, OnLocked::Skip),
            ),
            (
                "b".to_string(),
                cfg("0 9 * * *", OnMissed::Skip, OnLocked::Skip),
            ),
        ];
        let mut s = Scheduler::new(items, at(8, 0, 0)).unwrap();
        assert_eq!(
            s.tick(&at(9, 0, 0), false, || false),
            [
                ("a".to_string(), Decision::Run),
                ("b".to_string(), Decision::SkippedBusy)
            ]
        );
    }

    #[test]
    fn impossible_date_never_fires() {
        let mut s = one(
            cfg("0 0 30 2 *", OnMissed::Skip, OnLocked::Skip),
            at(8, 0, 0),
        );
        assert!(s.tick(&at(23, 0, 0), false, || false).is_empty());
    }

    #[test]
    fn lock_state_is_only_checked_when_something_is_due() {
        let mut s = one(
            cfg("0 9 * * *", OnMissed::Skip, OnLocked::Skip),
            at(8, 0, 0),
        );
        let mut calls = 0;
        s.tick(&at(8, 30, 0), false, || {
            calls += 1;
            false
        });
        assert_eq!(calls, 0);
    }
}
