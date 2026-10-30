//! When a routine fires: a five-field cron expression in a named time zone
//! (Threads plan T-D16).
//!
//! ```text
//! minute hour day-of-month month day-of-week     e.g. "0 9 * * 1-5"
//! ```
//!
//! Each field takes `*`, numbers, ranges `a-b`, steps `*/n` `a-b/n` `a/n`
//! and lists `a,b`; months and weekdays also take names (`jan`, `mon`), and
//! weekday 7 is Sunday. When both day fields are restricted a day matching
//! either counts, as in Vixie cron. `@hourly`, `@daily` (`@midnight`),
//! `@weekly`, `@monthly` and `@yearly` (`@annually`) stand for the usual
//! expressions.
//!
//! Times are wall-clock times in the zone. A time skipped by a daylight
//! saving change fires once the clocks have moved (02:30 becomes 03:30); a
//! time that happens twice fires the first time only.

use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

/// The longest expression or zone name accepted.
const MAX_LEN: usize = 200;
/// How far ahead to look for the next firing: a schedule with none in this
/// many years never fires (`0 0 30 2 *`).
const HORIZON_YEARS: i16 = 5;

/// A validated five-field cron schedule in a named time zone.
///
/// Wall-clock times in daylight-saving gaps and repeats are resolved as
/// described in the module documentation.
#[derive(Clone, Debug)]
pub struct Schedule {
    expression: String,
    zone_name: String,
    zone: TimeZone,
    minutes: u64,
    hours: u32,
    /// Bits 1 to 31.
    days: u32,
    /// Bits 1 to 12.
    months: u16,
    /// Bits 0 (Sunday) to 6.
    weekdays: u8,
    /// Whether the day fields were written starting with `*` (Vixie's rule
    /// for combining them).
    any_day: bool,
    any_weekday: bool,
}

impl Schedule {
    /// Parse `expression` for the IANA zone `zone` (e.g. `Europe/Paris`,
    /// `UTC`). Expressions are trimmed before storage. Rejects invalid fields,
    /// unknown zones, and schedules with no firing in its calendar search
    /// horizon.
    pub fn parse(expression: &str, zone: &str) -> Result<Self, String> {
        let expression = expression.trim();
        if expression.is_empty() || expression.len() > MAX_LEN {
            return Err(format!("a schedule has 1 to {MAX_LEN} characters"));
        }
        if zone.is_empty() || zone.len() > MAX_LEN {
            return Err("name a time zone, e.g. UTC or Europe/Paris".into());
        }
        let tz = TimeZone::get(zone).map_err(|_| format!("unknown time zone {zone:?}"))?;
        let expanded = match expression.to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 1 1 *".to_owned(),
            "@monthly" => "0 0 1 * *".to_owned(),
            "@weekly" => "0 0 * * 0".to_owned(),
            "@daily" | "@midnight" => "0 0 * * *".to_owned(),
            "@hourly" => "0 * * * *".to_owned(),
            other if other.starts_with('@') => {
                return Err(format!("unknown schedule {expression:?}"));
            }
            _ => expression.to_owned(),
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields[..] else {
            return Err(format!(
                "a schedule has five fields (minute hour day month weekday), not {}",
                fields.len()
            ));
        };
        let weekdays = field(weekday, "weekday", 0, 7, WEEKDAYS)?;
        // 7 is Sunday too.
        let weekdays = (weekdays & 0x7f) as u8 | ((weekdays >> 7) & 1) as u8;
        let schedule = Self {
            expression: expression.to_owned(),
            zone_name: zone.to_owned(),
            zone: tz,
            minutes: field(minute, "minute", 0, 59, &[])?,
            hours: field(hour, "hour", 0, 23, &[])? as u32,
            days: field(day, "day of the month", 1, 31, &[])? as u32,
            months: field(month, "month", 1, 12, MONTHS)? as u16,
            weekdays,
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
        };
        if schedule.next_after(Timestamp::now()).is_none() {
            return Err(format!("{expression:?} never fires"));
        }
        Ok(schedule)
    }

    /// The trimmed expression supplied to [`Self::parse`], including aliases.
    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// The time-zone name supplied to [`Self::parse`].
    pub fn zone(&self) -> &str {
        &self.zone_name
    }

    /// The first firing strictly after `after`, if one is found through the
    /// fifth subsequent calendar year in the schedule's time zone.
    pub fn next_after(&self, after: Timestamp) -> Option<Timestamp> {
        let start = self.zone.to_datetime(after);
        let last_year = start.year().saturating_add(HORIZON_YEARS);
        let mut at = start
            .with()
            .second(0)
            .subsec_nanosecond(0)
            .build()
            .ok()?
            .checked_add(1.minute())
            .ok()?;
        while at.year() <= last_year {
            at = if !bit(self.months.into(), at.month()) {
                at.date()
                    .first_of_month()
                    .checked_add(1.month())
                    .ok()?
                    .to_datetime(Time::midnight())
            } else if !self.day_matches(at) {
                at.date().tomorrow().ok()?.to_datetime(Time::midnight())
            } else if !bit(self.hours.into(), at.hour()) {
                at.with()
                    .minute(0)
                    .build()
                    .ok()?
                    .checked_add(1.hour())
                    .ok()?
            } else if !bit(self.minutes, at.minute()) {
                at.checked_add(1.minute()).ok()?
            } else {
                // A wall-clock time in a gap resolves to after the gap; one
                // that happens twice resolves to the first time, so the
                // second never comes after `after`.
                let when = self.zone.to_ambiguous_timestamp(at).compatible().ok()?;
                if when > after {
                    return Some(when);
                }
                at.checked_add(1.minute()).ok()?
            };
        }
        None
    }

    /// The next `n` firings after `after`.
    ///
    /// Returns fewer than `n` entries if no further firing is found within
    /// the search horizon or the timestamp range.
    pub fn upcoming(&self, after: Timestamp, n: usize) -> Vec<Timestamp> {
        let mut out = Vec::with_capacity(n);
        let mut from = after;
        while out.len() < n {
            let Some(next) = self.next_after(from) else {
                break;
            };
            out.push(next);
            from = next;
        }
        out
    }

    fn day_matches(&self, at: DateTime) -> bool {
        let day = bit(self.days.into(), at.day());
        let weekday = bit(self.weekdays.into(), at.weekday().to_sunday_zero_offset());
        if self.any_day || self.any_weekday {
            day && weekday
        } else {
            day || weekday
        }
    }
}

const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn bit(set: u64, value: i8) -> bool {
    (0..64).contains(&value) && set & (1 << value) != 0
}

/// One field as a bit set over `low..=high`. `names` are the values from
/// `low` up, spelled out.
fn field(text: &str, what: &str, low: u8, high: u8, names: &[&str]) -> Result<u64, String> {
    let value = |s: &str| -> Result<u8, String> {
        let lower = s.to_ascii_lowercase();
        if let Some(i) = names.iter().position(|n| *n == lower) {
            return Ok(low + i as u8);
        }
        let n: u8 = s.parse().map_err(|_| format!("{s:?} is not a {what}"))?;
        if n < low || n > high {
            return Err(format!("{what} {n} is outside {low}-{high}"));
        }
        Ok(n)
    };
    let mut set = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => {
                let step: u8 = step
                    .parse()
                    .ok()
                    .filter(|s| *s > 0)
                    .ok_or_else(|| format!("{item:?}: a step is a whole number from 1"))?;
                (range, Some(step))
            }
            None => (item, None),
        };
        let (from, to) = if range == "*" {
            (low, high)
        } else if let Some((a, b)) = range.split_once('-') {
            let (a, b) = (value(a)?, value(b)?);
            if a > b {
                return Err(format!("{item:?}: a range goes from low to high"));
            }
            (a, b)
        } else {
            let a = value(range)?;
            (a, if step.is_some() { high } else { a })
        };
        let mut n = from;
        while n <= to {
            set |= 1 << n;
            n = match n.checked_add(step.unwrap_or(1)) {
                Some(next) => next,
                None => break,
            };
        }
    }
    Ok(set)
}
