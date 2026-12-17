//! What a plain scalar is under the YAML 1.2 core schema, and the dates and times that DuckDB adds to it, as in
//! read_json. Translated from src/yaml_utils.cpp of duckdb_yaml (MIT License, Copyright (c) 2024-2026 Teague Sterling).

/// The type of a plain scalar under the core schema.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Core {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    String,
}

pub fn is_null(text: &str) -> bool {
    matches!(text, "" | "~" | "null" | "Null" | "NULL")
}

pub fn classify(text: &str) -> Core {
    if is_null(text) {
        return Core::Null;
    }
    match text {
        "true" | "True" | "TRUE" => return Core::Bool(true),
        "false" | "False" | "FALSE" => return Core::Bool(false),
        _ => {}
    }
    if let Some(integer) = parse_integer(text) {
        return Core::Integer(integer);
    }
    if let Some(float) = parse_float(text) {
        return Core::Float(float);
    }
    Core::String
}

/// `[-+]?[0-9]+`, `0o[0-7]+` or `0x[0-9a-fA-F]+`, within a BigInt.
pub fn parse_integer(text: &str) -> Option<i64> {
    let (digits, radix) = if let Some(hex) = text.strip_prefix("0x") {
        (hex, 16)
    } else if let Some(octal) = text.strip_prefix("0o") {
        (octal, 8)
    } else {
        (text, 10)
    };
    let unsigned = match radix {
        10 => digits.strip_prefix(['-', '+']).unwrap_or(digits),
        _ => digits,
    };
    if unsigned.is_empty() || !unsigned.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    i64::from_str_radix(digits, radix).ok()
}

/// A float with a fraction or an exponent, `[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`, or a core form of
/// infinity or not-a-number. A float out of range is no float.
pub fn parse_float(text: &str) -> Option<f64> {
    if matches!(text, ".nan" | ".NaN" | ".NAN") {
        return Some(f64::NAN);
    }
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        return Some(if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    let bytes = unsigned.as_bytes();
    let digits = |at: &mut usize| {
        let start = *at;
        while *at < bytes.len() && bytes[*at].is_ascii_digit() {
            *at += 1;
        }
        *at - start
    };
    let mut at = 0;
    let integer_digits = digits(&mut at);
    let mut point = false;
    let mut fraction_digits = 0;
    if bytes.get(at) == Some(&b'.') {
        point = true;
        at += 1;
        fraction_digits = digits(&mut at);
    }
    if integer_digits == 0 && fraction_digits == 0 {
        return None;
    }
    let mut exponent = false;
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        exponent = true;
        at += 1;
        if matches!(bytes.get(at), Some(b'-' | b'+')) {
            at += 1;
        }
        if digits(&mut at) == 0 {
            return None;
        }
    }
    if at != bytes.len() || !(point || exponent) {
        return None;
    }
    let float: f64 = text.parse().ok()?;
    float.is_finite().then_some(float)
}

/// A date, a time or a timestamp, as the text of the formats that read_json detects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Temporal {
    /// Days since 1970-01-01
    Date(i32),
    /// Microseconds since midnight
    Time(i64),
    /// Microseconds since 1970-01-01 00:00:00, without a time zone
    Timestamp(i64),
    /// Microseconds since 1970-01-01 00:00:00 UTC, from a timestamp with `Z` or an offset
    TimestampTz(i64),
}

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_DAY: i64 = 86_400 * MICROS_PER_SECOND;

/// The date, time or timestamp that a scalar is, quoted or not. Only `YYYY-MM-DD` dates, times with seconds, and
/// timestamps with seconds or an offset: `26-11-03`, `14:30` and `01/15/2024` are text.
pub fn temporal(text: &str) -> Option<Temporal> {
    if !text.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if text.find('-') == Some(4) {
        let (days, rest) = date_prefix(text)?;
        if rest.is_empty() {
            return Some(Temporal::Date(days));
        }
        let rest = rest.strip_prefix(['T', ' '])?;
        let (micros, seconds, rest) = time_prefix(rest)?;
        let timestamp = i64::from(days) * MICROS_PER_DAY + micros;
        if rest.is_empty() {
            // read_json has no timestamp without seconds or at hour 24, unless it has an offset
            return (seconds && micros < MICROS_PER_DAY).then_some(Temporal::Timestamp(timestamp));
        }
        let offset = offset(rest)?;
        return Some(Temporal::TimestampTz(timestamp - offset));
    }
    if text.matches(':').count() == 2 {
        let (micros, _, rest) = time_prefix(text)?;
        if rest.is_empty() && micros < MICROS_PER_DAY {
            return Some(Temporal::Time(micros));
        }
    }
    None
}

/// The days of a date `YYYY-M-D`, for a column of dates.
pub fn date(text: &str) -> Option<i32> {
    date_prefix(text)
        .filter(|(_, rest)| rest.is_empty())
        .map(|(days, _)| days)
}

/// The microseconds of a time `H:MM[:SS[.ffffff]]`, for a column of times.
pub fn time(text: &str) -> Option<i64> {
    time_prefix(text)
        .filter(|(micros, _, rest)| rest.is_empty() && *micros <= MICROS_PER_DAY)
        .map(|(micros, ..)| micros)
}

/// The microseconds of a date, or a date and a time with an optional offset, in UTC, for a column of timestamps.
pub fn timestamp(text: &str) -> Option<i64> {
    let (days, rest) = date_prefix(text)?;
    let midnight = i64::from(days) * MICROS_PER_DAY;
    if rest.is_empty() {
        return Some(midnight);
    }
    let (micros, _, rest) = time_prefix(rest.strip_prefix(['T', ' '])?)?;
    let offset = match rest {
        "" => 0,
        rest => offset(rest.strip_prefix(' ').unwrap_or(rest))?,
    };
    Some(midnight + micros - offset)
}

/// The days of a date `YYYY-M-D` at the start of a text, and the rest.
fn date_prefix(text: &str) -> Option<(i32, &str)> {
    let (year, rest) = number(text, 4, 4)?;
    let (month, rest) = number(rest.strip_prefix('-')?, 1, 2)?;
    let (day, rest) = number(rest.strip_prefix('-')?, 1, 2)?;
    let days = days_from_civil(year as i32, month, day)?;
    Some((days, rest))
}

/// The microseconds of a time `H:MM[:SS[.ffffff]]` at the start of a text, whether it had seconds, and the rest.
fn time_prefix(text: &str) -> Option<(i64, bool, &str)> {
    let (hours, rest) = number(text, 1, 2)?;
    let (minutes, mut rest) = number(rest.strip_prefix(':')?, 2, 2)?;
    if hours > 24 || minutes > 59 {
        return None;
    }
    let mut micros = (i64::from(hours) * 60 + i64::from(minutes)) * 60 * MICROS_PER_SECOND;
    let mut seconds = false;
    if let Some(after) = rest.strip_prefix(':') {
        let (whole, after) = number(after, 2, 2)?;
        if whole > 59 {
            return None;
        }
        micros += i64::from(whole) * MICROS_PER_SECOND;
        seconds = true;
        rest = after;
        if let Some(fraction) = rest.strip_prefix('.') {
            let length = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if length == 0 {
                return None;
            }
            let digits = &fraction[..length.min(6)];
            let scale = 10_i64.pow(6 - digits.len() as u32);
            micros += digits.parse::<i64>().ok()? * scale;
            rest = &fraction[length..];
        }
    }
    if hours == 24 && micros != MICROS_PER_DAY {
        return None;
    }
    Some((micros, seconds, rest))
}

/// The offset of `Z`, `+HH`, `+HH:MM` or `+HHMM` in microseconds; None for anything else, e.g. a time zone name.
fn offset(text: &str) -> Option<i64> {
    if text == "Z" {
        return Some(0);
    }
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, rest) = number(&text[1..], 2, 2)?;
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let (minutes, rest) = match rest {
        "" => (0, ""),
        _ => number(rest, 2, 2)?,
    };
    if !rest.is_empty() || hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (i64::from(hours) * 60 + i64::from(minutes)) * 60 * MICROS_PER_SECOND)
}

/// A number of `min` to `max` digits at the start of a text, and the rest.
fn number(text: &str, min: usize, max: usize) -> Option<(u32, &str)> {
    let length = text.bytes().take(max).take_while(u8::is_ascii_digit).count();
    if length < min {
        return None;
    }
    Some((text[..length].parse().ok()?, &text[length..]))
}

/// The days since 1970-01-01 of a date of the proleptic Gregorian calendar; None if it does not exist.
pub fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i32> {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month[month as usize - 1] {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = month as i32;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i32 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// The year, month and day of days since 1970-01-01.
pub fn civil_from_days(days: i32) -> (i32, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month + 2) / 5 + 1) as u32;
    let month = if month < 10 { month + 3 } else { month - 9 } as u32;
    let year = year_of_era + era * 400 + i32::from(month <= 2);
    (year, month, day)
}

impl Temporal {
    /// The text that DuckDB casts the value to, with `Z` after a timestamp with a time zone, which is in UTC.
    pub fn to_text(self) -> String {
        match self {
            Self::Date(days) => date_text(days),
            Self::Time(micros) => time_text(micros),
            Self::Timestamp(micros) => timestamp_text(micros),
            Self::TimestampTz(micros) => timestamp_text(micros) + "Z",
        }
    }
}

fn date_text(days: i32) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn time_text(micros: i64) -> String {
    let seconds = micros / MICROS_PER_SECOND;
    let fraction = micros % MICROS_PER_SECOND;
    let text = format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
    match fraction {
        0 => text,
        _ => format!("{text}.{}", format!("{fraction:06}").trim_end_matches('0')),
    }
}

fn timestamp_text(micros: i64) -> String {
    let days = micros.div_euclid(MICROS_PER_DAY);
    format!(
        "{} {}",
        date_text(days as i32),
        time_text(micros.rem_euclid(MICROS_PER_DAY))
    )
}

/// The hyphenated form of a UUID, the only one that read_json detects.
pub fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// The shortest text that reads back as the same double, as DuckDB casts a double: `1.0`, `0.1`, `1e+20`.
pub fn double_text(value: f64) -> String {
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.into();
    }
    let text = format!("{value:?}");
    match text.split_once('e') {
        // Rust writes 1e20 and 1e-7, DuckDB 1e+20 and 1e-07
        Some((mantissa, exponent)) => {
            let (sign, digits) = match exponent.strip_prefix('-') {
                Some(digits) => ('-', digits),
                None => ('+', exponent),
            };
            format!("{mantissa}e{sign}{digits:0>2}")
        }
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_forms() {
        assert_eq!(classify("True"), Core::Bool(true));
        assert_eq!(classify("yes"), Core::String);
        assert_eq!(classify("~"), Core::Null);
        assert_eq!(classify("nULL"), Core::String);
        let integers = ["42", "-7", "+7", "007", "0o17", "0x1F"].map(classify);
        assert_eq!(integers, [42, -7, 7, 7, 15, 31].map(Core::Integer));
        for text in [
            "-0x1F",
            "0X1F",
            "0O17",
            "1_000",
            "0b101",
            "0x1p3",
            "9223372036854775808",
            "1e400",
            "inf",
        ] {
            assert_eq!(classify(text), Core::String, "{text}");
        }
        let floats = ["1.0", "1e3", "1.23e-4", ".5", "5.", "-.5e1"].map(classify);
        assert_eq!(floats, [1.0, 1000.0, 0.000123, 0.5, 5.0, -5.0].map(Core::Float));
        assert_eq!(classify("+.INF"), Core::Float(f64::INFINITY));
        assert!(matches!(classify(".NaN"), Core::Float(f) if f.is_nan()));
    }

    #[test]
    fn dates_and_times() {
        assert_eq!(temporal("2024-01-15"), Some(Temporal::Date(19737)));
        assert_eq!(temporal("1969-12-31"), Some(Temporal::Date(-1)));
        assert_eq!(temporal("14:30:00"), Some(Temporal::Time(52_200_000_000)));
        assert_eq!(
            temporal("14:30:00.123").map(Temporal::to_text).as_deref(),
            Some("14:30:00.123")
        );
        assert_eq!(
            temporal("2024-01-15T14:30:00").map(Temporal::to_text).as_deref(),
            Some("2024-01-15 14:30:00")
        );
        let with_offset = temporal("2024-01-15T14:30:00+05:00").map(Temporal::to_text);
        assert_eq!(with_offset.as_deref(), Some("2024-01-15 09:30:00Z"));
        assert!(matches!(temporal("2024-01-15 14:30Z"), Some(Temporal::TimestampTz(_))));
        for text in [
            "14:30",
            "26-11-03",
            "01/15/2024",
            "2024-02-30",
            "2024-01-15T14:30",
            "2024-01-15 14:30:00 CET",
        ] {
            assert_eq!(temporal(text), None, "{text}");
        }
    }

    #[test]
    fn days_round_trip() {
        for days in [-719_468, -1, 0, 19737, 2_932_896] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), Some(days));
        }
    }

    #[test]
    fn doubles_as_duckdb_writes_them() {
        assert_eq!(double_text(1.0), "1.0");
        assert_eq!(double_text(1000.0), "1000.0");
        assert_eq!(double_text(0.000123), "0.000123");
        assert_eq!(double_text(1e20), "1e+20");
        assert_eq!(double_text(1.5e-7), "1.5e-07");
    }

    #[test]
    fn uuids() {
        assert!(is_uuid("123e4567-e89b-12d3-a456-426614174000"));
        assert!(!is_uuid("123e4567e89b12d3a456426614174000"));
    }
}
