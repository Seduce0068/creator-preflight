//! Strict RFC 3339 timestamp parser (requires explicit UTC offset, e.g. +09:00 or +00:00).

use std::time::{SystemTime, UNIX_EPOCH};

/// Parses an RFC 3339 timestamp with explicit numeric offset (`+HH:MM` / `-HH:MM`)
/// into Unix epoch seconds (UTC). Rejects `Z` suffix and date-only strings per OKF rules.
pub fn parse_rfc3339_to_epoch(input: &str) -> Result<i64, String> {
    let s = input.trim();
    if s.len() < 25 {
        return Err(format!(
            "invalid RFC 3339 timestamp '{input}' (expected YYYY-MM-DDTHH:MM:SS+HH:MM)"
        ));
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b't') {
        return Err(format!("invalid date/time separator in '{input}'"));
    }
    if bytes[13] != b':' || bytes[16] != b':' {
        return Err(format!("invalid time separator in '{input}'"));
    }

    let year: i64 = s[0..4]
        .parse()
        .map_err(|_| format!("invalid year in '{input}'"))?;
    let month: u32 = s[5..7]
        .parse()
        .map_err(|_| format!("invalid month in '{input}'"))?;
    let day: u32 = s[8..10]
        .parse()
        .map_err(|_| format!("invalid day in '{input}'"))?;
    let hour: u32 = s[11..13]
        .parse()
        .map_err(|_| format!("invalid hour in '{input}'"))?;
    let minute: u32 = s[14..16]
        .parse()
        .map_err(|_| format!("invalid minute in '{input}'"))?;
    let second: u32 = s[17..19]
        .parse()
        .map_err(|_| format!("invalid second in '{input}'"))?;

    if !(1..=12).contains(&month) || !(1..=days_in_month(year, month)).contains(&day) {
        return Err(format!("out-of-range calendar date in '{input}'"));
    }
    if hour > 23 || minute > 59 || second > 60 {
        return Err(format!("out-of-range clock time in '{input}'"));
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if frac_len == 0 {
            return Err(format!("empty fractional seconds in '{input}'"));
        }
        rest = &after_dot[frac_len..];
    }

    if rest == "Z" || rest == "z" {
        return Err(format!(
            "OKF RFC 3339 requires explicit numeric offset (e.g. +00:00), got 'Z' in '{input}'"
        ));
    }
    if rest.len() != 6 {
        return Err(format!("invalid UTC offset '{rest}' in '{input}'"));
    }
    let sign: i64 = match rest.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return Err(format!("invalid UTC offset sign in '{input}'")),
    };
    if rest.as_bytes()[3] != b':' {
        return Err(format!("invalid UTC offset separator in '{input}'"));
    }
    let off_h: i64 = rest[1..3]
        .parse()
        .map_err(|_| format!("invalid offset hour in '{input}'"))?;
    let off_m: i64 = rest[4..6]
        .parse()
        .map_err(|_| format!("invalid offset minute in '{input}'"))?;
    if off_h > 23 || off_m > 59 {
        return Err(format!("out-of-range UTC offset in '{input}'"));
    }

    let days = days_from_civil(year, month, day);
    let local_secs =
        days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
    let offset_secs = sign * (off_h * 3_600 + off_m * 60);
    Ok(local_secs - offset_secs)
}

pub fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_rfc3339_utc_offset() -> String {
    format_epoch_utc(now_epoch_secs())
}

pub fn format_epoch_utc(epoch: i64) -> String {
    let days = epoch.div_euclid(86_400);
    let sod = epoch.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-from/to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_offsets_and_rejects_z() {
        let jst = parse_rfc3339_to_epoch("2026-12-30T09:00:00+09:00").unwrap();
        let utc = parse_rfc3339_to_epoch("2026-12-30T00:00:00+00:00").unwrap();
        assert_eq!(jst, utc);
        assert_eq!(format_epoch_utc(utc), "2026-12-30T00:00:00+00:00");
        assert!(parse_rfc3339_to_epoch("2026-12-30T00:00:00Z").is_err());
        assert!(parse_rfc3339_to_epoch("2026-12-30").is_err());
    }
}
