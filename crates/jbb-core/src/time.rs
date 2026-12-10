//! Jira timestamps (`2024-01-15T10:30:00.000-0300`) to Unix seconds, and the short relative
//! labels the UI shows ("agora", "5 min", "ontem", "12 mar").

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff](Z|±HHMM|±HH:MM)` or a bare `YYYY-MM-DD` date, to seconds.
pub fn parse(s: &str) -> Option<i64> {
    parse_ms(s).map(|ms| ms.div_euclid(1000))
}

/// [`parse`] keeping the milliseconds: two edits in the same second still order correctly.
pub fn parse_ms(s: &str) -> Option<i64> {
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let day = days_from_civil(y, mo, d) * 86_400;
    if s.len() == 10 {
        return Some(day * 1000);
    }
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let mut rest = s.get(19..)?;
    let mut ms = 0;
    if let Some(r) = rest.strip_prefix('.') {
        let digits = r.len() - r.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        // The first three digits are the milliseconds, however many the stamp has.
        ms = r[..digits].chars().chain(std::iter::repeat('0')).take(3).collect::<String>().parse::<i64>().ok()?;
        rest = &r[digits..];
    }
    let offset = match rest.as_bytes().first() {
        None | Some(b'Z') => 0,
        Some(&sign @ (b'+' | b'-')) => {
            let digits: String = rest[1..].chars().filter(char::is_ascii_digit).collect();
            let oh = digits.get(0..2)?.parse::<i64>().ok()?;
            let om = digits.get(2..4).and_then(|m| m.parse::<i64>().ok()).unwrap_or(0);
            let o = oh * 3600 + om * 60;
            if sign == b'-' { -o } else { o }
        }
        _ => return None,
    };
    Some((day + h * 3600 + mi * 60 + sec - offset) * 1000 + ms)
}

/// An HTTP date (`Sun, 06 Nov 1994 08:49:37 GMT`, RFC 9110's IMF-fixdate) to Unix seconds.
pub fn parse_http_date(s: &str) -> Option<i64> {
    parse_http_date_at(s, now)
}

/// [`parse_http_date`] with `now` for the wall clock: read only for a two-digit year.
fn parse_http_date_at(s: &str, now: impl FnOnce() -> i64) -> Option<i64> {
    const EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let digits = |x: &str, n: usize| (x.len() == n && x.bytes().all(|b| b.is_ascii_digit())).then(|| x.parse::<i64>().ok()).flatten();
    let day = |x: &str| digits(x, 2).or_else(|| digits(x, 1));
    let parts: Vec<&str> = s.split_whitespace().collect();
    // IMF-fixdate, RFC 850 (two-digit year) and asctime: what RFC 9110 has receivers accept.
    // `None` for the year: two digits, `yy`.
    let (d, m, y, yy, hms) = match parts.as_slice() {
        [_, d, m, y, hms, "GMT"] => (day(d)?, *m, Some(digits(y, 4)?), 0, *hms),
        [_, dmy, hms, "GMT"] => {
            let mut dmy = dmy.split('-');
            let (d, m, yy) = (dmy.next()?, dmy.next()?, dmy.next()?);
            if dmy.next().is_some() {
                return None;
            }
            (day(d)?, m, None, digits(yy, 2)?, *hms)
        }
        [_, m, d, hms, y] => (day(d)?, *m, Some(digits(y, 4)?), 0, *hms),
        _ => return None,
    };
    let month = EN.iter().position(|x| *x == m)? as i64 + 1;
    let mut t = hms.split(':').map(|x| digits(x, 2));
    let (h, mi, sec) = (t.next()??, t.next()??, t.next()??);
    if t.next().is_some() || !(1..=31).contains(&d) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let at = |y: i64| days_from_civil(y, month, d) * 86_400 + h * 3600 + mi * 60 + sec;
    Some(match y {
        Some(y) => at(y),
        None => {
            // A two-digit year that would put the date more than 50 years ahead is of the
            // century before.
            let now = now();
            let (y, m, dd) = civil_from_days(now.div_euclid(86_400));
            let limit = days_from_civil(y + 50, m, dd) * 86_400 + now.rem_euclid(86_400);
            let this = at(y / 100 * 100 + yy);
            if this > limit { at(y / 100 * 100 + yy - 100) } else { this }
        }
    })
}

const MONTHS: [&str; 12] = ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"];

/// A compact label relative to `now`, in pt-BR: "agora", "5 min", "3 h", "ontem", "4 d", "12 mar",
/// "12 mar 2023".
pub fn relative(at: i64, now: i64) -> String {
    let delta = now - at;
    if delta < 45 {
        return "agora".into();
    }
    if delta < 3_600 {
        return format!("{} min", (delta / 60).max(1));
    }
    if delta < 86_400 {
        return format!("{} h", delta / 3_600);
    }
    let days = delta / 86_400;
    if days == 1 {
        return "ontem".into();
    }
    if days < 7 {
        return format!("{days} d");
    }
    let (y, m, d) = civil_from_days(at.div_euclid(86_400));
    let (ny, _, _) = civil_from_days(now.div_euclid(86_400));
    let month = MONTHS[(m - 1) as usize];
    if y == ny { format!("{d} {month}") } else { format!("{d} {month} {y}") }
}

/// The first second after `now` at which [`relative`]`(at, ·)` says something else; `None` when
/// it never will (a date of another year).
pub fn relative_changes_at(at: i64, now: i64) -> Option<i64> {
    let delta = now - at;
    if delta < 45 {
        return Some(at + 45);
    }
    if delta < 3_600 {
        return Some(at + (delta / 60).max(1) * 60 + 60);
    }
    if delta < 86_400 {
        return Some(at + (delta / 3_600 + 1) * 3_600);
    }
    let days = delta / 86_400;
    if days < 7 {
        return Some(at + (days + 1) * 86_400);
    }
    // "12 mar" gains its year once the new year comes.
    let (y, _, _) = civil_from_days(at.div_euclid(86_400));
    let (ny, _, _) = civil_from_days(now.div_euclid(86_400));
    (y == ny).then(|| days_from_civil(ny + 1, 1, 1) * 86_400)
}

/// "12 mar 2024, 14:05" in UTC offset `tz_secs` (the UI passes the local offset when it knows it).
pub fn absolute(at: i64, tz_secs: i64) -> String {
    let t = at + tz_secs;
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let secs = t.rem_euclid(86_400);
    format!("{d} {} {y}, {:02}:{:02}", MONTHS[(m - 1) as usize], secs / 3600, secs % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jira_timestamps() {
        for (name, input, expected) in [
            ("epoch", "1970-01-01T00:00:00.000+0000", Some(0)),
            ("negative compact offset", "2024-01-15T10:30:00.000-0300", Some(1_705_325_400)),
            ("UTC", "2024-01-15T13:30:00Z", Some(1_705_325_400)),
            ("date only", "2024-01-15", Some(1_705_276_800)),
            ("positive offset crosses UTC midnight", "1970-01-01T00:29:59+00:30", Some(-1)),
            ("fraction before epoch rounds down", "1969-12-31T23:59:59.999Z", Some(-1)),
            ("leap day", "2024-02-29", Some(1_709_164_800)),
            ("unknown zone suffix", "2024-01-15T13:30:00UTC", None),
        ] {
            assert_eq!(parse(input), expected, "{name}");
        }
    }

    #[test]
    fn parses_jira_timestamps_to_milliseconds() {
        for (name, input, expected) in [
            ("pads a short fraction", "2024-01-15T13:30:00.25Z", Some(1_705_325_400_250)),
            ("truncates a long fraction", "2024-01-15T13:30:00.123956+0000", Some(1_705_325_400_123)),
            ("combines fraction and offset", "1970-01-01T00:30:00.004+00:30", Some(4)),
            ("no fraction", "1970-01-01T00:00:01Z", Some(1000)),
            ("truncated time", "2024-01-15T13:30", None),
        ] {
            assert_eq!(parse_ms(input), expected, "{name}");
        }
    }

    #[test]
    fn parses_http_date_formats_and_rejects_malformed_headers() {
        let now = 1_705_325_400;
        // Through the public parser: none of these reads the clock.
        for (name, input, expected) in [
            ("IMF-fixdate", "Mon, 15 Jan 2024 13:30:00 GMT", Some(now)),
            ("asctime", "Mon Jan 15 13:30:00 2024", Some(now)),
            ("missing seconds", "Mon, 15 Jan 2024 13:30 GMT", None),
            ("extra time component", "Mon, 15 Jan 2024 13:30:00:00 GMT", None),
            ("oversized year", "Mon, 15 Jan 99999999999999 13:30:00 GMT", None),
            ("signed year", "Mon, 15 Jan +024 13:30:00 GMT", None),
            ("delta seconds", "120", None),
        ] {
            assert_eq!(parse_http_date(input), expected, "{name}");
            assert_eq!(parse_http_date_at(input, || panic!("{name}: the clock read for a four-digit year or a malformed date")), expected, "{name}");
        }
        for (name, input, expected) in [
            ("RFC 850", "Monday, 15-Jan-24 13:30:00 GMT", now),
            ("RFC 850 previous century", "Sunday, 06-Nov-94 08:49:37 GMT", 784_111_777),
        ] {
            assert_eq!(parse_http_date_at(input, || now), Some(expected), "{name}");
        }
    }

    #[test]
    fn rfc_850_uses_the_previous_century_only_past_fifty_years() {
        let now = 1_705_325_400; // 2024-01-15 13:30:00 UTC
        for (name, input, expected) in [
            ("one second before", "Monday, 15-Jan-74 13:29:59 GMT", 3_283_248_599),
            ("exactly fifty years", "Monday, 15-Jan-74 13:30:00 GMT", 3_283_248_600),
            ("one second after", "Tuesday, 15-Jan-74 13:30:01 GMT", 127_488_601),
        ] {
            assert_eq!(parse_http_date_at(input, || now), Some(expected), "{name}");
        }
    }

    #[test]
    fn relative_labels_change_at_the_display_boundaries() {
        let now = 1_705_325_400;
        for (name, age, expected) in [
            ("last second of now", 44, "agora"),
            ("first minute label", 45, "1 min"),
            ("whole minutes", 3599, "59 min"),
            ("first hour", 3600, "1 h"),
            ("last second before yesterday", 86_399, "23 h"),
            ("first second of yesterday", 86_400, "ontem"),
            ("last second of yesterday", 2 * 86_400 - 1, "ontem"),
            ("first second of two days ago", 2 * 86_400, "2 d"),
            ("last second before a week", 7 * 86_400 - 1, "6 d"),
            ("first dated label", 7 * 86_400, "8 jan"),
            ("date in the previous year", 30 * 86_400, "16 dez 2023"),
        ] {
            assert_eq!(relative(now - age, now), expected, "{name}");
        }
    }

    #[test]
    fn absolute_formats_the_local_date_and_time() {
        for (name, timestamp, offset, expected) in [
            ("same date", 1_705_325_400, -10_800, "15 jan 2024, 10:30"),
            ("previous date", 0, -1800, "31 dez 1969, 23:30"),
            ("next date", 86_100, 600, "2 jan 1970, 00:05"),
        ] {
            assert_eq!(absolute(timestamp, offset), expected, "{name}");
        }
    }

    #[test]
    fn relative_changes_exactly_when_said() {
        let at = 1_700_000_000;
        // Every second over the first two days, then a few later moments and the new year.
        let nows = (at - 100..at + 2 * 86_400).chain([at + 3 * 86_400 + 7, at + 6 * 86_400 + 1, at + 8 * 86_400, at + 400 * 86_400]);
        for now in nows {
            let said = relative(at, now);
            match relative_changes_at(at, now) {
                Some(next) => {
                    assert!(next > now, "{now}: {next}");
                    assert_eq!(relative(at, next - 1), said, "{now}: same till {next}");
                    assert_ne!(relative(at, next), said, "{now}: changed at {next}");
                }
                None => assert_eq!(relative(at, now + 10 * 365 * 86_400), said, "{now}"),
            }
        }
    }
}
