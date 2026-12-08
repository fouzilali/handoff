//! UTC times written `YYYY-MM-DDTHH:MM:SSZ` (sections 5 and 6).
//!
//! This crate does no I/O, so it never reads a clock. Callers pass the current
//! time in.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// A UTC time to the second, between 1970 and 9999.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Timestamp(i64);

const SECONDS_PER_DAY: i64 = 86_400;

impl Timestamp {
    /// The latest time that can be written: `9999-12-31T23:59:59Z`.
    pub const MAX_UNIX: i64 = 253_402_300_799;

    /// Builds a time from seconds since 1970-01-01T00:00:00Z.
    pub fn from_unix(seconds: i64) -> Result<Self> {
        if (0..=Self::MAX_UNIX).contains(&seconds) {
            Ok(Self(seconds))
        } else {
            Err(Error::invalid("time", "outside the years 1970 to 9999"))
        }
    }

    /// Seconds since 1970-01-01T00:00:00Z.
    pub fn unix(self) -> i64 {
        self.0
    }

    /// This time moved by `seconds`, which may be negative.
    pub fn plus_seconds(self, seconds: i64) -> Result<Self> {
        let moved = self
            .0
            .checked_add(seconds)
            .ok_or_else(|| Error::invalid("time", "out of range"))?;
        Self::from_unix(moved)
    }

    /// Reads exactly `YYYY-MM-DDTHH:MM:SSZ`. Offsets, fractions, lower-case
    /// letters and out-of-range fields are rejected.
    pub fn parse(text: &str) -> Result<Self> {
        let bad = |reason: &str| Error::invalid("time", reason.to_owned());
        let b = text.as_bytes();
        if b.len() != 20 {
            return Err(bad("must be YYYY-MM-DDTHH:MM:SSZ"));
        }
        let separators = [
            (4, b'-'),
            (7, b'-'),
            (10, b'T'),
            (13, b':'),
            (16, b':'),
            (19, b'Z'),
        ];
        if separators.iter().any(|&(at, ch)| b[at] != ch) {
            return Err(bad("must be YYYY-MM-DDTHH:MM:SSZ"));
        }
        let number = |from: usize, to: usize| -> Result<i64> {
            let digits = &b[from..to];
            if !digits.iter().all(u8::is_ascii_digit) {
                return Err(bad("must be YYYY-MM-DDTHH:MM:SSZ"));
            }
            Ok(digits
                .iter()
                .fold(0i64, |n, d| n * 10 + i64::from(d - b'0')))
        };
        let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
        let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
        if year < 1970 {
            return Err(bad("year is before 1970"));
        }
        if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
            return Err(bad("no such date"));
        }
        if hour > 23 || minute > 59 || second > 59 {
            return Err(bad("no such time of day"));
        }
        let days = days_from_civil(year, month, day);
        Self::from_unix(days * SECONDS_PER_DAY + hour * 3600 + minute * 60 + second)
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let days = self.0.div_euclid(SECONDS_PER_DAY);
        let rest = self.0.rem_euclid(SECONDS_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        write!(
            f,
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            rest / 3600,
            rest % 3600 / 60,
            rest % 60
        )
    }
}

impl TryFrom<String> for Timestamp {
    type Error = Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<Timestamp> for String {
    fn from(time: Timestamp) -> Self {
        time.to_string()
    }
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap_year(year) => 29,
        _ => 28,
    }
}

/// Days from 1970-01-01 to the given date in the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The date that is `days` after 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference values computed with Python's datetime.
    const KNOWN: &[(&str, i64)] = &[
        ("1970-01-01T00:00:00Z", 0),
        ("1999-12-31T23:59:59Z", 946_684_799),
        ("2000-02-29T23:59:59Z", 951_868_799),
        ("2024-12-31T23:59:59Z", 1_735_689_599),
        ("2026-11-23T10:15:00Z", 1_795_428_900),
        ("2026-11-30T10:15:00Z", 1_796_033_700),
        ("2100-03-01T00:00:00Z", 4_107_542_400),
        ("9999-12-31T23:59:59Z", 253_402_300_799),
    ];

    #[test]
    fn parses_known_times() {
        for &(text, unix) in KNOWN {
            assert_eq!(Timestamp::parse(text).unwrap().unix(), unix, "{text}");
        }
    }

    #[test]
    fn formats_known_times() {
        for &(text, unix) in KNOWN {
            assert_eq!(Timestamp::from_unix(unix).unwrap().to_string(), text);
        }
    }

    #[test]
    fn round_trips_every_day_boundary_for_four_centuries() {
        let mut unix = 0;
        while unix < 400 * 366 * SECONDS_PER_DAY {
            let text = Timestamp::from_unix(unix).unwrap().to_string();
            assert_eq!(Timestamp::parse(&text).unwrap().unix(), unix, "{text}");
            unix += SECONDS_PER_DAY - 1;
        }
    }

    #[test]
    fn rejects_other_shapes() {
        for text in [
            "",
            "2026-11-23",
            "2026-11-23T10:15:00",
            "2026-11-23T10:15:00z",
            "2026-11-23t10:15:00Z",
            "2026-11-23 10:15:00Z",
            "2026-11-23T10:15:00+00:00",
            "2026-11-23T10:15:00.000Z",
            "2026-11-23T10:15:0Z",
            " 2026-11-23T10:15:00Z",
            "2026-11-23T10:15:00Z ",
            "+026-11-23T10:15:00Z",
            "２０２６-11-23T10:15:00Z",
        ] {
            assert!(Timestamp::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn rejects_dates_and_times_that_do_not_exist() {
        for text in [
            "2026-00-10T00:00:00Z",
            "2026-13-10T00:00:00Z",
            "2026-11-00T00:00:00Z",
            "2026-11-31T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "2026-11-23T24:00:00Z",
            "2026-11-23T10:60:00Z",
            "2026-11-23T10:15:60Z",
            "1969-12-31T23:59:59Z",
        ] {
            assert!(Timestamp::parse(text).is_err(), "{text}");
        }
        assert!(Timestamp::parse("2024-02-29T00:00:00Z").is_ok());
    }

    #[test]
    fn from_unix_and_plus_seconds_stay_in_range() {
        assert!(Timestamp::from_unix(-1).is_err());
        assert!(Timestamp::from_unix(Timestamp::MAX_UNIX + 1).is_err());
        let t = Timestamp::from_unix(100).unwrap();
        assert_eq!(t.plus_seconds(50).unwrap().unix(), 150);
        assert_eq!(t.plus_seconds(-100).unwrap().unix(), 0);
        assert!(t.plus_seconds(-101).is_err());
        assert!(t.plus_seconds(i64::MAX).is_err());
    }

    #[test]
    fn serialises_as_a_string() {
        let t = Timestamp::parse("2026-11-23T10:15:00Z").unwrap();
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            "\"2026-11-23T10:15:00Z\""
        );
        let back: Timestamp = serde_json::from_str("\"2026-11-23T10:15:00Z\"").unwrap();
        assert_eq!(back, t);
        assert!(serde_json::from_str::<Timestamp>("\"2026-11-23\"").is_err());
        assert!(serde_json::from_str::<Timestamp>("1795428900").is_err());
    }
}
