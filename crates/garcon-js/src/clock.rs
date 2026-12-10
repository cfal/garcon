//! The clock the ported code reads, injected so tests control it, and the
//! formats JavaScript writes time in.

use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The wall clock the original reads with `Date.now()` and `new Date()`.
pub trait Clock {
    /// `Date.now()`: milliseconds since the Unix epoch.
    fn now_ms(&self) -> i64;
}

/// The system wall clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(since_epoch) => i64::try_from(since_epoch.as_millis()).unwrap_or(i64::MAX),
            Err(before_epoch) => {
                -i64::try_from(before_epoch.duration().as_millis()).unwrap_or(i64::MAX)
            }
        }
    }
}

/// A clock that reads one value until a test moves it.
#[derive(Debug, Default)]
pub struct ManualClock(Cell<i64>);

impl ManualClock {
    pub fn new(now_ms: i64) -> ManualClock {
        ManualClock(Cell::new(now_ms))
    }

    /// Moves the clock to `now_ms`.
    pub fn set(&self, now_ms: i64) {
        self.0.set(now_ms);
    }

    /// Moves the clock forward by `milliseconds`.
    pub fn advance(&self, milliseconds: i64) {
        self.0.set(self.0.get() + milliseconds);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.get()
    }
}

impl<T: Clock + ?Sized> Clock for &'_ T {
    fn now_ms(&self) -> i64 {
        (**self).now_ms()
    }
}

impl<T: Clock + ?Sized> Clock for Rc<T> {
    fn now_ms(&self) -> i64 {
        (**self).now_ms()
    }
}

/// `new Date(epochMs).toISOString()` was called on a time outside the range a
/// `Date` holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidTimeValue;

impl fmt::Display for InvalidTimeValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Invalid Date")
    }
}

impl std::error::Error for InvalidTimeValue {}

/// `Date.prototype.toISOString()`: `YYYY-MM-DDTHH:mm:ss.sssZ` with exactly
/// three fractional digits.
pub fn to_iso_string(epoch_ms: i64) -> Result<String, InvalidTimeValue> {
    // A Date holds ±8.64e15 milliseconds.
    if epoch_ms.unsigned_abs() > 8_640_000_000_000_000 {
        return Err(InvalidTimeValue);
    }
    let (year, month, day) = civil_from_days(epoch_ms.div_euclid(86_400_000));
    let time = epoch_ms.rem_euclid(86_400_000);
    let (hour, minute, second, millisecond) = (
        time / 3_600_000,
        time % 3_600_000 / 60_000,
        time % 60_000 / 1_000,
        time % 1_000,
    );
    let mut text = String::with_capacity(30);
    if (0..=9999).contains(&year) {
        text.push_str(&format!("{year:04}"));
    } else {
        // Years beyond four digits carry a sign and six digits.
        let sign = if year < 0 { '-' } else { '+' };
        text.push_str(&format!("{sign}{:06}", year.unsigned_abs()));
    }
    text.push_str(&format!(
        "-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millisecond:03}Z"
    ));
    Ok(text)
}

/// Reads a machine-written timestamp into milliseconds since the Unix epoch:
/// RFC 3339's `YYYY-MM-DDTHH:mm:ss[.fraction](Z|±HH:mm)`, with uppercase
/// designators, and the signed six-digit years `to_iso_string` writes outside
/// 0000 to 9999. The fraction is truncated to milliseconds. Unlike
/// `date_parse`, it reads no other format, never applies the process time
/// zone, and refuses a day its month does not have.
pub fn parse_iso_timestamp(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let (year, rest) = match bytes {
        [sign @ (b'+' | b'-'), rest @ ..] => {
            let year = decimal(rest.get(..6)?)?;
            if *sign == b'-' && year == 0 {
                return None;
            }
            (if *sign == b'-' { -year } else { year }, &rest[6..])
        }
        _ => (decimal(bytes.get(..4)?)?, &bytes[4..]),
    };
    let (date_time, rest) = (rest.get(..15)?, &rest[15..]);
    if !matches!(
        date_time,
        [b'-', _, _, b'-', _, _, b'T', _, _, b':', _, _, b':', _, _]
    ) {
        return None;
    }
    let field = |at: usize| decimal(&date_time[at..at + 2]);
    let (month, day) = (field(1)?, field(4)?);
    let (hour, minute, second) = (field(7)?, field(10)?, field(13)?);
    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let (millisecond, zone) = match rest {
        [b'.', fraction @ ..] => {
            let digits = fraction.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits == 0 {
                return None;
            }
            let millisecond = fraction[..digits]
                .iter()
                .chain(b"00")
                .take(3)
                .fold(0, |value, digit| value * 10 + i64::from(digit - b'0'));
            (millisecond, &fraction[digits..])
        }
        _ => (0, rest),
    };
    let offset_minutes = match zone {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let (hours, minutes) = (decimal(&[*h1, *h2])?, decimal(&[*m1, *m2])?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 60 + minutes;
            if *sign == b'-' { -offset } else { offset }
        }
        _ => return None,
    };
    let epoch_ms = days_from_civil(year, month, day) * 86_400_000
        + ((hour * 60 + minute - offset_minutes) * 60 + second) * 1_000
        + millisecond;
    (epoch_ms.unsigned_abs() <= 8_640_000_000_000_000).then_some(epoch_ms)
}

fn decimal(digits: &[u8]) -> Option<i64> {
    digits.iter().try_fold(0, |value, &digit| {
        digit
            .is_ascii_digit()
            .then(|| value * 10 + i64::from(digit - b'0'))
    })
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Counts the days from the Unix epoch to a proleptic Gregorian date.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    // Howard Hinnant's `days_from_civil`.
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// Splits a day count since the Unix epoch into a proleptic Gregorian date.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = month_index + if month_index < 10 { 3 } else { -9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

thread_local! {
    /// Where `performance.now()` starts on this thread.
    static TIME_ORIGIN: Cell<Option<(tokio::time::Instant, SystemTime)>> = const { Cell::new(None) };
}

/// `performance.now()`: milliseconds on the monotonic clock the tokio timers
/// of the calling thread use, so a paused test clock moves it too.
pub fn performance_now_ms() -> f64 {
    let now = tokio::time::Instant::now();
    TIME_ORIGIN.with(|origin| {
        let started = origin.get().unwrap_or_else(|| {
            let started = (now, SystemTime::now());
            origin.set(Some(started));
            started
        });
        now.duration_since(started.0).as_secs_f64() * 1000.0
    })
}

/// `performance.timeOrigin`: the wall clock, in milliseconds since the Unix
/// epoch, at the moment `performance.now()` was zero.
pub fn performance_time_origin_ms() -> f64 {
    let now = tokio::time::Instant::now();
    TIME_ORIGIN.with(|origin| {
        let started = origin.get().unwrap_or_else(|| {
            let started = (now, SystemTime::now());
            origin.set(Some(started));
            started
        });
        match started.1.duration_since(UNIX_EPOCH) {
            Ok(since_epoch) => since_epoch.as_secs_f64() * 1000.0,
            Err(before_epoch) => -(before_epoch.duration().as_secs_f64() * 1000.0),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_iso_timestamps_with_three_fractional_digits() {
        for (epoch_ms, expected) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (1_000_000_000_123, "2001-09-09T01:46:40.123Z"),
            (-1, "1969-12-31T23:59:59.999Z"),
            (8_640_000_000_000_000, "+275760-09-13T00:00:00.000Z"),
            (-8_640_000_000_000_000, "-271821-04-20T00:00:00.000Z"),
            (951_782_400_000, "2000-02-29T00:00:00.000Z"),
            (1_709_164_800_000, "2024-02-29T00:00:00.000Z"),
        ] {
            assert_eq!(
                to_iso_string(epoch_ms),
                Ok(expected.to_owned()),
                "{epoch_ms}"
            );
        }
        assert_eq!(to_iso_string(8_640_000_000_000_001), Err(InvalidTimeValue));
        assert_eq!(to_iso_string(-8_640_000_000_000_001), Err(InvalidTimeValue));
        assert_eq!(InvalidTimeValue.to_string(), "Invalid Date");
    }

    #[test]
    fn reads_back_every_timestamp_to_iso_string_writes() {
        for epoch_ms in [
            0,
            1_000_000_000_123,
            -1,
            8_640_000_000_000_000,
            -8_640_000_000_000_000,
            951_782_400_000,
            1_709_164_800_000,
            253_402_300_799_999,
            253_402_300_800_000,
            -62_167_219_200_000,
            -62_167_219_200_001,
        ] {
            let text = to_iso_string(epoch_ms).unwrap();
            assert_eq!(parse_iso_timestamp(&text), Some(epoch_ms), "{text}");
        }
    }

    #[test]
    fn reads_rfc_3339_offsets_and_fractions_as_date_parse_does() {
        for text in [
            "2026-01-02T03:04:05Z",
            "2026-01-02T03:04:05.1Z",
            "2026-01-02T03:04:05.12Z",
            "2026-01-02T03:04:05.123456789Z",
            "2026-01-02T03:04:05.999+05:30",
            "2026-01-02T03:04:05-08:00",
            "2026-01-02T03:04:05.000-00:00",
            "2026-01-02T00:00:00.000+23:59",
            "2024-02-29T23:59:59.999Z",
            "2000-02-29T00:00:00.000Z",
            "0000-01-01T00:00:00.000Z",
            "+002026-01-02T03:04:05.000Z",
            "-000001-12-31T23:59:59.999Z",
        ] {
            let parsed = parse_iso_timestamp(text);
            assert!(parsed.is_some(), "{text}");
            assert_eq!(parsed, crate::date_parse::date_parse(text), "{text}");
        }
        assert_eq!(
            parse_iso_timestamp("2026-01-02T03:04:05.123+01:00"),
            parse_iso_timestamp("2026-01-02T02:04:05.123Z")
        );
    }

    #[test]
    fn refuses_what_is_not_an_rfc_3339_timestamp() {
        for text in [
            "",
            "2026",
            "2026-01",
            "2026-01-02",
            "2026-01-02T03:04Z",
            "2026-01-02T03:04:05",
            "2026-01-02T03:04:05.000",
            "2026-01-02t03:04:05Z",
            "2026-01-02T03:04:05z",
            "2026-01-02 03:04:05Z",
            "2026-01-02T03:04:05.Z",
            "2026-01-02T03:04:05+0530",
            "2026-01-02T03:04:05+05",
            "2026-01-02T03:04:05+24:00",
            "2026-01-02T03:04:05+05:60",
            "2026-01-02T03:04:05ZZ",
            " 2026-01-02T03:04:05Z",
            "2026-01-02T03:04:05Z ",
            "2026-1-02T03:04:05Z",
            "2026-00-02T03:04:05Z",
            "2026-13-02T03:04:05Z",
            "2026-01-00T03:04:05Z",
            "2026-01-32T03:04:05Z",
            "2026-02-29T00:00:00.000Z",
            "1900-02-29T00:00:00.000Z",
            "2026-04-31T00:00:00.000Z",
            "2026-01-02T24:00:00.000Z",
            "2026-01-02T03:60:05Z",
            "2026-01-02T03:04:60Z",
            "-000000-01-01T00:00:00.000Z",
            "+02026-01-02T03:04:05Z",
            "+275760-09-13T00:00:00.001Z",
            "-271821-04-19T23:59:59.999Z",
            "Jan 2, 2026",
            "2026/01/02",
            "Fri, 02 Jan 2026 03:04:05 GMT",
            "２０２６-01-02T03:04:05Z",
        ] {
            assert_eq!(parse_iso_timestamp(text), None, "{text:?}");
        }
    }

    #[test]
    fn manual_clock_reads_what_the_test_sets() {
        let clock = ManualClock::new(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        clock.advance(250);
        assert_eq!(clock.now_ms(), 1_250);
        clock.set(5);
        assert_eq!(clock.now_ms(), 5);
    }

    #[test]
    fn performance_clock_starts_near_zero() {
        assert!(performance_now_ms() < 1_000.0);
        let origin = performance_time_origin_ms();
        assert!(origin > 1_600_000_000_000.0);
    }
}
