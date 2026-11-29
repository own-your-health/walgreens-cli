//! The clock, in the forms walgreens writes: Unix seconds and RFC 3339 UTC;
//! and the calendar days the site takes and answers.

use pk_cli_core::dates::{self, Civil};

/// Now, Unix seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Now, in Unix milliseconds.
pub fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Now, RFC 3339 UTC.
pub fn now_rfc3339() -> String {
    rfc3339(now())
}

/// `secs` (Unix seconds), RFC 3339 UTC.
pub fn rfc3339(secs: u64) -> String {
    dates::fmt_rfc3339(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// Days since the Unix epoch of a civil date (Howard Hinnant's
/// `days_from_civil`).
pub fn days_from_civil((y, m, d): Civil) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Unix seconds of an RFC 3339 UTC time as [`rfc3339`] writes it
/// (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let (day, time) = s.strip_suffix('Z')?.split_once('T')?;
    let civil = dates::parse_iso(day).ok()?;
    let mut hms = time.split(':').map(|p| p.parse::<i64>().ok());
    let (h, m, sec) = (hms.next()??, hms.next()??, hms.next()??);
    Some(days_from_civil(civil) * 86_400 + h * 3600 + m * 60 + sec)
}

/// The day `months` months before `day`, clamped to the month's length.
pub fn months_before((y, m, d): Civil, months: u32) -> Civil {
    let total = y * 12 + i64::from(m) - 1 - i64::from(months);
    let (ny, nm) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32);
    let last = match nm {
        2 if (ny % 4 == 0 && ny % 100 != 0) || ny % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (ny, nm, d.min(last))
}

/// A day the site answers, as ISO `YYYY-MM-DD`: `MM/DD/YYYY`, or ISO with
/// or without a time after it.
pub fn site_day(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(c) = dates::parse_mm_slash_dd_yyyy(raw) {
        return Some(dates::fmt_iso(c));
    }
    let head = raw.get(..10)?;
    dates::parse_iso(head).ok().map(dates::fmt_iso)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_print_as_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_767_225_600), "2026-01-01T00:00:00Z");
        assert_eq!(parse_rfc3339("2026-01-01T00:00:00Z"), Some(1_767_225_600));
        assert_eq!(parse_rfc3339(&rfc3339(1_767_229_265)), Some(1_767_229_265));
        assert_eq!(parse_rfc3339("2026-01-01"), None);
    }

    #[test]
    fn days_and_months() {
        assert_eq!(days_from_civil((1970, 1, 1)), 0);
        assert_eq!(days_from_civil((2026, 1, 1)), 20_454);
        assert_eq!(months_before((2026, 3, 31), 1), (2026, 2, 28));
        assert_eq!(months_before((2026, 1, 15), 24), (2024, 1, 15));
        assert_eq!(months_before((2026, 2, 29), 24), (2024, 2, 29));
        assert_eq!(site_day("01/02/2025").as_deref(), Some("2025-01-02"));
        assert_eq!(site_day("2025-01-02T10:00:00").as_deref(), Some("2025-01-02"));
        assert_eq!(site_day("soon"), None);
    }
}
