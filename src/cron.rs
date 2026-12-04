//! A native five-field cron evaluator (the PHP twin's `Support\CronSchedule`).
//!
//! `minute hour day-of-month month day-of-week`, with `*`, lists (`1,2,3`), ranges (`1-5`),
//! steps (`*/5`, `1-30/2`, `5/15` = `5-59/15`), month and day names (`JAN,JUL`, `MON-FRI`, any
//! case), `0` and `7` for Sunday and the aliases `@yearly`, `@annually`, `@monthly`, `@weekly`,
//! `@daily`, `@midnight` and `@hourly`. When both day fields are restricted, a day matching
//! either of them is due, as in standard cron. Times are UTC.

use laravel::time::civil::{Date, DateTime, Time};
use laravel::time::tz::TimeZone;
use laravel::time::{Timestamp, ToSpan};

/// An expression that isn't a valid five-field schedule.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("The cron expression [{expression}] is not a valid 5-field schedule.")]
pub struct InvalidCronExpression {
    /// The expression as given.
    pub expression: String,
}

const ALIASES: [(&str, &str); 7] = [
    ("@yearly", "0 0 1 1 *"),
    ("@annually", "0 0 1 1 *"),
    ("@monthly", "0 0 1 * *"),
    ("@weekly", "0 0 * * 0"),
    ("@daily", "0 0 * * *"),
    ("@midnight", "0 0 * * *"),
    ("@hourly", "0 * * * *"),
];

const MONTH_NAMES: [(&str, i64); 12] = [
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

const DAY_NAMES: [(&str, i64); 7] = [
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

/// A parsed cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: Vec<i64>,
    hours: Vec<i64>,
    days_of_month: Vec<i64>,
    months: Vec<i64>,
    days_of_week: Vec<i64>,
    either_day: bool,
}

// PCRE's `\s` without the `u` flag: the separators `preg_split('/\s+/')` splits on.
fn is_separator(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

impl CronSchedule {
    /// Parses `expression`.
    ///
    /// # Errors
    ///
    /// When it isn't a valid five-field schedule or alias.
    pub fn parse(expression: &str) -> Result<Self, InvalidCronExpression> {
        let malformed = || InvalidCronExpression {
            expression: expression.to_owned(),
        };
        let lowered = expression.trim().to_lowercase();
        let normalized = ALIASES
            .iter()
            .find(|(alias, _)| *alias == lowered)
            .map_or(expression, |(_, cron)| cron);
        let parts: Vec<&str> = normalized
            .trim()
            .split(is_separator)
            .filter(|part| !part.is_empty())
            .collect();
        let [minute, hour, day, month, weekday] = parts.as_slice() else {
            return Err(malformed());
        };
        let field =
            |raw: &str, min, max, names: &[(&str, i64)]| parse_field(raw, min, max, names).ok_or_else(malformed);
        Ok(Self {
            minutes: field(minute, 0, 59, &[])?,
            hours: field(hour, 0, 23, &[])?,
            days_of_month: field(day, 1, 31, &[])?,
            months: field(month, 1, 12, &MONTH_NAMES)?,
            days_of_week: field(weekday, 0, 7, &DAY_NAMES)?,
            either_day: *day != "*" && *weekday != "*",
        })
    }

    /// The expression trimmed, when it can be evaluated.
    ///
    /// # Errors
    ///
    /// When it can't.
    pub fn validate(expression: &str) -> Result<String, InvalidCronExpression> {
        Self::parse(expression)?;
        Ok(expression.trim().to_owned())
    }

    /// Whether it is due at `at` (UTC, to the minute).
    #[must_use]
    pub fn is_due(&self, at: Timestamp) -> bool {
        let at = civil(at);
        self.minutes.contains(&i64::from(at.minute()))
            && self.hours.contains(&i64::from(at.hour()))
            && self.months.contains(&i64::from(at.month()))
            && self.day_matches(at.date())
    }

    /// Whether it is due at any minute after `after`, up to and including `until`. Whole
    /// months, days and hours that can't match are skipped, so a long window costs a few
    /// hundred steps at most.
    #[must_use]
    pub fn is_due_between(&self, after: Timestamp, until: Timestamp) -> bool {
        let Some(mut at) = minute_start(civil(after)).checked_add(1.minute()).ok() else {
            return false;
        };
        let until = minute_start(civil(until));
        while at <= until {
            let next = if !self.months.contains(&i64::from(at.month())) {
                at.date()
                    .first_of_month()
                    .checked_add(1.month())
                    .ok()
                    .map(|date| date.to_datetime(Time::midnight()))
            } else if !self.day_matches(at.date()) {
                at.date().tomorrow().ok().map(|date| date.to_datetime(Time::midnight()))
            } else if !self.hours.contains(&i64::from(at.hour())) {
                hour_start(at).checked_add(1.hour()).ok()
            } else if self.minutes.contains(&i64::from(at.minute())) {
                return true;
            } else {
                at.checked_add(1.minute()).ok()
            };
            match next {
                Some(next) => at = next,
                None => return false,
            }
        }
        false
    }

    fn day_matches(&self, date: Date) -> bool {
        let day_of_month = self.days_of_month.contains(&i64::from(date.day()));
        // Cron reads both 0 and 7 as Sunday.
        let weekday = i64::from(date.weekday().to_sunday_zero_offset());
        let day_of_week = self.days_of_week.contains(&weekday) || (weekday == 0 && self.days_of_week.contains(&7));
        if self.either_day {
            day_of_month || day_of_week
        } else {
            day_of_month && day_of_week
        }
    }
}

fn civil(at: Timestamp) -> DateTime {
    at.to_zoned_datetime(TimeZone::UTC).datetime()
}

fn minute_start(at: DateTime) -> DateTime {
    at.date()
        .to_datetime(Time::new(at.hour(), at.minute(), 0, 0).unwrap_or(Time::midnight()))
}

fn hour_start(at: DateTime) -> DateTime {
    at.date()
        .to_datetime(Time::new(at.hour(), 0, 0, 0).unwrap_or(Time::midnight()))
}

/// PHP's `ctype_digit` + `(int)`: digits only, saturating at the integer maximum.
fn digits(raw: &str) -> Option<i64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(raw.parse::<i64>().unwrap_or(i64::MAX))
}

fn parse_field(field: &str, min: i64, max: i64, names: &[(&str, i64)]) -> Option<Vec<i64>> {
    let mut values = std::collections::BTreeSet::new();
    for segment in field.split(',') {
        let (segment, step) = match segment.split_once('/') {
            Some((segment, raw)) => {
                let step = digits(raw).filter(|step| *step >= 1)?;
                (segment, Some(step))
            }
            None => (segment, None),
        };
        let (start, mut end) = resolve_range(segment, min, max, names)?;
        // A stepped single value (`5/15`) steps from that value to the end of the field.
        if step.is_some() && segment != "*" && !segment.contains('-') {
            end = max;
        }
        let step = step.unwrap_or(1);
        let mut value = start;
        while value <= end {
            values.insert(value);
            match value.checked_add(step) {
                Some(next) => value = next,
                None => break,
            }
        }
    }
    Some(values.into_iter().collect())
}

fn resolve_range(segment: &str, min: i64, max: i64, names: &[(&str, i64)]) -> Option<(i64, i64)> {
    if segment == "*" {
        return Some((min, max));
    }
    // An empty list segment (`5,`, `,5`, `/5`) is a typo, never "every value".
    if segment.is_empty() {
        return None;
    }
    if let Some((start, end)) = segment.split_once('-') {
        let start = parse_number(start, min, max, names)?;
        let end = parse_number(end, min, max, names)?;
        return (start <= end).then_some((start, end));
    }
    let value = parse_number(segment, min, max, names)?;
    Some((value, value))
}

fn parse_number(raw: &str, min: i64, max: i64, names: &[(&str, i64)]) -> Option<i64> {
    let lowered = raw.to_lowercase();
    if let Some((_, value)) = names.iter().find(|(name, _)| *name == lowered) {
        return Some(*value);
    }
    digits(raw).filter(|value| (min..=max).contains(value))
}
