//! Age at month granularity (DESIGN 4.4.3). The visitor counts as born on the last day of the
//! birth month. Only `adult_from` is stored, never the birth month, and it only while it is ahead
//! of today: an adult has the one date `adult_sentinel`.
//!
//! Adding years to a last day gives the last day of the same month that many years later, so
//! someone born in February 2008 (counted as 2008-02-29) turns 16 on 2024-02-29 and 18 on
//! 2026-02-28, and `adult_from`, the day after, is 2026-03-01.

use time::{Date, Month};

/// Years after which a user is an adult.
const ADULT_YEARS: i32 = 18;
/// The earliest birth year accepted.
const FIRST_YEAR: i32 = 1900;

/// Today in UTC, the calendar every age rule reads.
pub(crate) fn today() -> Date {
    time::OffsetDateTime::now_utc().date()
}

/// Exactly `YYYY-MM`: four digits, a hyphen, a month from 01 to 12.
pub(crate) fn parse_birth_month(s: &str) -> Option<(i32, Month)> {
    let bytes = s.as_bytes();
    if bytes.len() != 7 || bytes.get(4) != Some(&b'-') {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| {
        s.get(range)
            .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|part| part.parse::<u16>().ok())
    };
    let year = i32::from(digits(0..4)?);
    let month = Month::try_from(u8::try_from(digits(5..7)?).ok()?).ok()?;
    Some((year, month))
}

/// A birth month from January 1900 up to the current month.
pub(crate) fn plausible(year: i32, month: Month, today: Date) -> bool {
    year >= FIRST_YEAR && (year, u8::from(month)) <= (today.year(), u8::from(today.month()))
}

/// The last day of `month` in `year`.
fn last_day(year: i32, month: Month) -> Option<Date> {
    Date::from_calendar_date(year, month, month.length(year)).ok()
}

/// True when the last day of the birth month plus `min_years` years is on or before `today`.
pub(crate) fn old_enough(year: i32, month: Month, min_years: u8, today: Date) -> bool {
    last_day(year + i32::from(min_years), month).is_some_and(|birthday| birthday <= today)
}

/// The day after the last day of the birth month plus 18 years. A date past the calendar's range
/// is clamped to its end, which keeps such a user a minor.
pub(crate) fn adult_from(year: i32, month: Month) -> Date {
    last_day(year + ADULT_YEARS, month)
        .and_then(Date::next_day)
        .unwrap_or(Date::MAX)
}

pub(crate) fn is_minor(adult_from: Date, today: Date) -> bool {
    today < adult_from
}

/// The one date `users.adult_from` holds for a person who is an adult: long past, the same for
/// everyone, so it says nothing about when they were born. A reader only asks whether the date is
/// ahead of today.
pub(crate) fn adult_sentinel() -> Date {
    Date::from_calendar_date(1970, Month::January, 1).unwrap_or(Date::MIN)
}

/// What is stored for a person whose day is `adult_from`: the day itself while it is ahead, and
/// the sentinel once it has come, so the birth month is never kept longer than it is needed.
pub(crate) fn stored_adult_from(adult_from: Date, today: Date) -> Date {
    if is_minor(adult_from, today) {
        adult_from
    } else {
        adult_sentinel()
    }
}
