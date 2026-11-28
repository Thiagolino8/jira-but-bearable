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
            let now = now_ms().div_euclid(1000);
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
        assert_eq!(parse("1970-01-01T00:00:00.000+0000"), Some(0));
        assert_eq!(parse("2024-01-15T10:30:00.000-0300"), Some(1_705_325_400));
        assert_eq!(parse("2024-01-15T13:30:00Z"), Some(1_705_325_400));
        assert_eq!(parse("2024-01-15"), Some(1_705_276_800));
        assert_eq!(parse_ms("2024-01-15T13:30:00.25Z"), Some(1_705_325_400_250));
        assert_eq!(parse_ms("2024-01-15T13:30:00.123456+0000"), Some(1_705_325_400_123));
        assert_eq!(parse_http_date("Mon, 15 Jan 2024 13:30:00 GMT"), Some(1_705_325_400));
        assert_eq!(parse_http_date("Monday, 15-Jan-24 13:30:00 GMT"), Some(1_705_325_400));
        assert_eq!(parse_http_date("Mon Jan 15 13:30:00 2024"), Some(1_705_325_400));
        assert_eq!(parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(parse_http_date("Mon, 15 Jan 2024 13:30 GMT"), None);
        assert_eq!(parse_http_date("Mon, 15 Jan 99999999999999 13:30:00 GMT"), None);
        assert_eq!(parse_http_date("Mon, 15 Jan +024 13:30:00 GMT"), None);
        assert_eq!(parse_http_date("120"), None);
    }

    #[test]
    fn relative_labels() {
        let now = 1_705_325_400;
        assert_eq!(relative(now - 10, now), "agora");
        assert_eq!(relative(now - 300, now), "5 min");
        assert_eq!(relative(now - 86_400 - 10, now), "ontem");
        assert_eq!(relative(now - 86_400 * 30, now), "16 dez 2023");
        assert_eq!(absolute(1_705_325_400, -10_800), "15 jan 2024, 10:30");
    }
}
