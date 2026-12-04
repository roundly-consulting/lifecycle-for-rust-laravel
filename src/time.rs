//! Intervals and the package clock: UTC, whole seconds, honouring test time travel.
//!
//! Years and months are added without overflow (Jan 31 + 1 month = Feb 28/29); everything
//! smaller is an exact UTC duration, so 30 days are always 720 hours.

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use laravel::time::tz::TimeZone;
use laravel::time::{SignedDuration, Timestamp, civil};
use regex::Regex;

/// A calendar interval: years, months, days, hours, minutes and seconds, all non-negative, with
/// the sign carried separately (`'-1 day'` is one day before).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Interval {
    /// Whole years.
    pub years: i64,
    /// Whole months.
    pub months: i64,
    /// Whole days.
    pub days: i64,
    /// Whole hours.
    pub hours: i64,
    /// Whole minutes.
    pub minutes: i64,
    /// Whole seconds.
    pub seconds: i64,
    /// Whether the interval points backwards.
    pub negative: bool,
}

/// An interval text that isn't one (`"30 dayz"`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a valid interval")]
pub struct InvalidInterval(pub String);

static UNIT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*([+-]?\d+)\s*(years?|y|months?|mo|weeks?|w|days?|d|hours?|h|minutes?|mins?|m|seconds?|secs?|s)\s*$",
    )
    .ok()
});
static ISO: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^(-)?P(?:(\d+)Y)?(?:(\d+)M)?(?:(\d+)W)?(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?$").ok()
});

impl Interval {
    /// `n` seconds.
    #[must_use]
    pub const fn seconds(seconds: i64) -> Self {
        Self {
            years: 0,
            months: 0,
            days: 0,
            hours: 0,
            minutes: 0,
            seconds,
            negative: false,
        }
        .normalised()
    }

    /// `n` days.
    #[must_use]
    pub const fn days(days: i64) -> Self {
        Self {
            years: 0,
            months: 0,
            days,
            hours: 0,
            minutes: 0,
            seconds: 0,
            negative: false,
        }
        .normalised()
    }

    /// Parses a strictly positive interval (`"30 days"`, `"1 month 2 hours"`, `"PT5M"`).
    ///
    /// # Errors
    ///
    /// Fails when the text is no interval, is zero, or points backwards.
    pub fn parse(text: &str) -> Result<Self, InvalidInterval> {
        let interval = Self::parse_offset(text)?;
        if interval.negative || interval.is_zero() {
            return Err(InvalidInterval(text.to_owned()));
        }
        Ok(interval)
    }

    /// Parses a signed interval: zero is allowed, mixed signs are not.
    ///
    /// # Errors
    ///
    /// Fails when the text is no interval or mixes signs.
    pub fn parse_offset(text: &str) -> Result<Self, InvalidInterval> {
        let invalid = || InvalidInterval(text.to_owned());
        let trimmed = text.trim();
        if let Some(iso) = ISO.as_ref().and_then(|iso| iso.captures(trimmed))
            && trimmed.len() > 1
            && trimmed != "PT"
        {
            let part = |index: usize| -> Result<i64, InvalidInterval> {
                iso.get(index)
                    .map_or(Ok(0), |value| value.as_str().parse().map_err(|_| invalid()))
            };
            let interval = Self {
                years: part(2)?,
                months: part(3)?,
                days: part(4)?
                    .checked_mul(7)
                    .and_then(|weeks| weeks.checked_add(part(5).ok()?))
                    .ok_or_else(invalid)?,
                hours: part(6)?,
                minutes: part(7)?,
                seconds: part(8)?,
                negative: iso.get(1).is_some(),
            };
            return Ok(interval.normalised());
        }
        let mut interval = Self::default();
        let mut any = false;
        let words: Vec<&str> = trimmed.split_whitespace().collect();
        let mut index = 0;
        let mut positive = false;
        let mut negative = false;
        while index < words.len() {
            // "30 days" (two words) or "30days" (one word).
            let (chunk, step) = if index + 1 < words.len()
                && words[index].chars().all(|c| c.is_ascii_digit() || c == '-' || c == '+')
            {
                (format!("{} {}", words[index], words[index + 1]), 2)
            } else {
                (words[index].to_owned(), 1)
            };
            let captures = UNIT
                .as_ref()
                .and_then(|unit| unit.captures(&chunk))
                .ok_or_else(invalid)?;
            let amount: i64 = captures[1].parse().map_err(|_| invalid())?;
            match amount.signum() {
                1 => positive = true,
                -1 => negative = true,
                _ => {}
            }
            let unit = captures[2].to_ascii_lowercase();
            let (slot, amount) = match unit.as_str() {
                "year" | "years" | "y" => (&mut interval.years, amount),
                "month" | "months" | "mo" => (&mut interval.months, amount),
                "week" | "weeks" | "w" => (&mut interval.days, amount.checked_mul(7).ok_or_else(invalid)?),
                "day" | "days" | "d" => (&mut interval.days, amount),
                "hour" | "hours" | "h" => (&mut interval.hours, amount),
                "minute" | "minutes" | "min" | "mins" | "m" => (&mut interval.minutes, amount),
                _ => (&mut interval.seconds, amount),
            };
            *slot = slot.checked_add(amount).ok_or_else(invalid)?;
            any = true;
            index += step;
        }
        if !any || (positive && negative) {
            return Err(invalid());
        }
        if negative {
            let flip = |value: i64| value.checked_neg().ok_or_else(invalid);
            interval = Self {
                years: flip(interval.years)?,
                months: flip(interval.months)?,
                days: flip(interval.days)?,
                hours: flip(interval.hours)?,
                minutes: flip(interval.minutes)?,
                seconds: flip(interval.seconds)?,
                negative: true,
            };
        }
        Ok(interval.normalised())
    }

    const fn normalised(mut self) -> Self {
        if self.is_zero() {
            self.negative = false;
        }
        self
    }

    /// Whether every component is zero.
    #[must_use]
    pub const fn is_zero(&self) -> bool {
        self.years == 0
            && self.months == 0
            && self.days == 0
            && self.hours == 0
            && self.minutes == 0
            && self.seconds == 0
    }

    /// The same interval pointing the other way.
    #[must_use]
    pub const fn negated(mut self) -> Self {
        self.negative = !self.negative;
        self.normalised()
    }

    /// `instant` plus this interval: years, then months, without overflow (as PHP's
    /// `addYearsNoOverflow()->addMonthsNoOverflow()`), the rest exact. An instant past the
    /// supported range (years -9999..=9999) saturates to `Timestamp::MAX` (or `MIN` backwards).
    #[must_use]
    pub fn add_to(&self, instant: Timestamp) -> Timestamp {
        let saturated = if self.negative { Timestamp::MIN } else { Timestamp::MAX };
        self.checked_add_to(instant).unwrap_or(saturated)
    }

    fn checked_add_to(&self, instant: Timestamp) -> Option<Timestamp> {
        let sign: i64 = if self.negative { -1 } else { 1 };
        let at = add_months(instant, sign.checked_mul(self.years)?.checked_mul(12)?)?;
        let at = add_months(at, sign.checked_mul(self.months)?)?;
        let seconds = self
            .days
            .checked_mul(86_400)?
            .checked_add(self.hours.checked_mul(3_600)?)?
            .checked_add(self.minutes.checked_mul(60)?)?
            .checked_add(self.seconds)?
            .checked_mul(sign)?;
        at.checked_add(SignedDuration::from_secs(seconds)).ok()
    }

    /// `instant` minus this interval.
    #[must_use]
    pub fn sub_from(&self, instant: Timestamp) -> Timestamp {
        self.negated().add_to(instant)
    }

    /// The interval's length in whole seconds when started at `from`.
    #[must_use]
    pub fn seconds_from(&self, from: Timestamp) -> i64 {
        self.add_to(from).as_second() - from.as_second()
    }

    /// The length when started at 2000-01-01 (how warning leads are ordered).
    #[must_use]
    pub fn lead_seconds(&self) -> i64 {
        self.seconds_from(Timestamp::from_second(946_684_800).unwrap_or(Timestamp::UNIX_EPOCH))
    }
}

/// `instant` plus `months`, the day clamped to the target month's last day.
fn add_months(instant: Timestamp, months: i64) -> Option<Timestamp> {
    if months == 0 {
        return Some(instant);
    }
    let date = instant.to_zoned_datetime(TimeZone::UTC).datetime();
    let total = (i64::from(date.year()) * 12 + i64::from(date.month()) - 1).checked_add(months)?;
    let year = i16::try_from(total.div_euclid(12)).ok()?;
    let month = i8::try_from(total.rem_euclid(12) + 1).ok()?;
    let last = civil::Date::new(year, month, 1).ok()?.days_in_month();
    civil::Date::new(year, month, date.day().min(last))
        .ok()?
        .to_datetime(date.time())
        .to_zoned_datetime(TimeZone::UTC)
        .ok()
        .map(|zoned| zoned.timestamp())
}

impl fmt::Display for Interval {
    /// A stable rendering (`30 days`, `1 month 2 hours`), as PHP's `Durations::describe`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        for (amount, unit) in [
            (self.years, "year"),
            (self.months, "month"),
            (self.days, "day"),
            (self.hours, "hour"),
            (self.minutes, "minute"),
            (self.seconds, "second"),
        ] {
            if amount != 0 {
                parts.push(format!("{amount} {unit}{}", if amount == 1 { "" } else { "s" }));
            }
        }
        let text = if parts.is_empty() {
            "0 seconds".to_owned()
        } else {
            parts.join(" ")
        };
        if self.negative {
            write!(formatter, "-{text}")
        } else {
            formatter.write_str(&text)
        }
    }
}

impl FromStr for Interval {
    type Err = InvalidInterval;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl From<&str> for Interval {
    /// A default written in code (`default = "5 minutes"`).
    ///
    /// # Panics
    ///
    /// Panics when the text isn't a positive interval: a bad default is a bug in the package.
    fn from(text: &str) -> Self {
        match Self::parse(text) {
            Ok(interval) => interval,
            Err(error) => panic!("the default `{text}` is invalid: {error}"),
        }
    }
}

/// Now, in UTC, truncated to the second: the package's only clock.
#[must_use]
pub fn now() -> Timestamp {
    second(laravel::now().timestamp())
}

/// `instant` truncated to the whole second.
#[must_use]
pub fn second(instant: Timestamp) -> Timestamp {
    Timestamp::from_second(instant.as_second()).unwrap_or(instant)
}

/// `instant` as `2026-10-02T08:00:00+00:00` (PHP's `toIso8601String()` in UTC).
#[must_use]
pub fn iso(instant: Timestamp) -> String {
    instant
        .to_zoned_datetime(TimeZone::UTC)
        .strftime("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string()
}

/// `instant` as `Y-m-d H:i` in `zone` (the denial messages' `:at`).
#[must_use]
pub fn display(instant: Timestamp, zone: &str) -> String {
    let zone = TimeZone::get(zone).unwrap_or(TimeZone::UTC);
    instant.to_zoned_datetime(zone).strftime("%Y-%m-%d %H:%M").to_string()
}

/// `instant` as the `Y-m-d H:i:s` UTC text the package stores in JSON (counters).
#[must_use]
pub fn stored(instant: Timestamp) -> String {
    instant
        .to_zoned_datetime(TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// Parses a stored or host date value: `Y-m-d H:i:s`, `Y-m-d`, or RFC 3339. A naive value is UTC.
#[must_use]
pub fn parse(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(instant) = text.parse::<Timestamp>() {
        return Some(second(instant));
    }
    let naive = text.replacen('T', " ", 1);
    let naive = naive.split('.').next().unwrap_or(&naive);
    if let Ok(datetime) = civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", naive) {
        return datetime
            .to_zoned_datetime(TimeZone::UTC)
            .ok()
            .map(|zoned| zoned.timestamp());
    }
    civil::Date::strptime("%Y-%m-%d", naive)
        .ok()
        .and_then(|date| date.to_zoned_datetime(TimeZone::UTC).ok())
        .map(|zoned| zoned.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        parse(text).unwrap_or(Timestamp::UNIX_EPOCH)
    }

    #[test]
    fn it_parses_words_and_iso() {
        assert_eq!(Interval::parse("30 days").map(|i| i.days), Ok(30));
        assert_eq!(
            Interval::parse("1 month 2 hours").map(|i| (i.months, i.hours)),
            Ok((1, 2))
        );
        assert_eq!(Interval::parse("PT5M").map(|i| i.minutes), Ok(5));
        assert_eq!(Interval::parse("P1W").map(|i| i.days), Ok(7));
        assert_eq!(Interval::parse("2 weeks").map(|i| i.days), Ok(14));
        assert!(Interval::parse("0 days").is_err());
        assert!(Interval::parse("-1 day").is_err());
        assert!(Interval::parse("soon").is_err());
        assert!(Interval::parse_offset("-1 day").is_ok_and(|i| i.negative && i.days == 1));
        assert!(Interval::parse_offset("1 day -2 hours").is_err());
    }

    #[test]
    fn it_adds_months_without_overflow() {
        let month = Interval::parse("1 month").unwrap_or_default();
        assert_eq!(month.add_to(at("2026-01-31 10:00:00")), at("2026-02-28 10:00:00"));
        assert_eq!(month.sub_from(at("2026-03-31 10:00:00")), at("2026-02-28 10:00:00"));
        assert_eq!(Interval::days(30).seconds_from(at("2026-03-01 00:00:00")), 30 * 86_400);
    }

    #[test]
    fn it_adds_years_then_months_like_php() {
        // PHP: addYearsNoOverflow(1)->addMonthsNoOverflow(1) from Feb 29.
        let interval = Interval::parse("1 year 1 month").unwrap_or_default();
        assert_eq!(interval.add_to(at("2024-02-29 10:00:00")), at("2025-03-28 10:00:00"));
    }

    #[test]
    fn it_saturates_instead_of_panicking_on_huge_intervals() {
        let start = at("2026-01-01 00:00:00");
        for text in [
            "20000 years",
            "8000 years",
            "200000000000000 days",
            "9000000000000000000 years",
        ] {
            let interval = Interval::parse(text).unwrap_or_default();
            let outcome = std::panic::catch_unwind(|| interval.add_to(start));
            assert_eq!(outcome.ok(), Some(Timestamp::MAX), "{text}");
            assert!(std::panic::catch_unwind(|| interval.sub_from(start)).is_ok(), "{text}");
        }
        assert_eq!(Interval::days(200_000_000_000_000).sub_from(start), Timestamp::MIN);
    }

    #[test]
    fn it_refuses_intervals_that_overflow_while_parsing() {
        for text in [
            "2000000000000000000 weeks",
            "9223372036854775807 days 9223372036854775807 days",
            "P2000000000000000000W",
        ] {
            let outcome = std::panic::catch_unwind(|| Interval::parse(text));
            assert!(matches!(outcome, Ok(Err(_))), "{text}");
        }
    }

    #[test]
    fn it_describes_and_formats() {
        assert_eq!(
            Interval::parse("1 month 2 hours").map(|i| i.to_string()),
            Ok("1 month 2 hours".into())
        );
        assert_eq!(
            Interval::parse_offset("-1 day").map(|i| i.to_string()),
            Ok("-1 day".into())
        );
        assert_eq!(Interval::default().to_string(), "0 seconds");
        assert_eq!(iso(at("2026-10-02 08:00:00")), "2026-10-02T08:00:00+00:00");
        assert_eq!(
            display(at("2026-10-02 09:00:00"), "Europe/Bratislava"),
            "2026-10-02 11:00"
        );
        assert_eq!(stored(at("2026-10-02T09:00:00Z")), "2026-10-02 09:00:00");
        assert_eq!(parse("2026-10-02"), Some(at("2026-10-02 00:00:00")));
        assert_eq!(parse(""), None);
    }
}
