//! Dates for the prompts, in UTC. No clock-formatting OS API is involved.

/// Today as `YYYY-MM-DD`, for the Tier-1 `[Today: ...]` marker.
pub(super) fn today() -> String {
    day(crate::store::now_unix_seconds())
}

/// `YYYY-MM-DD HH:MM UTC`. It names the zone: a meeting in the evening can fall on another
/// day in UTC than on the calendar of whoever was there.
pub(super) fn minute(seconds: i64) -> String {
    let minutes = seconds.rem_euclid(86_400) / 60;
    let (hour, minute) = (minutes / 60, minutes % 60);
    format!("{} {hour:02}:{minute:02} UTC", day(seconds))
}

/// Civil-from-days conversion (Hinnant).
fn day(seconds: i64) -> String {
    let z = seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_become_utc_dates() {
        assert_eq!(minute(0), "1970-01-01 00:00 UTC");
        assert_eq!(minute(1_797_773_774), "2026-12-20 13:36 UTC");
        assert_eq!(minute(951_782_399), "2000-02-28 23:59 UTC");
        assert_eq!(minute(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(minute(-60), "1969-12-31 23:59 UTC");
        assert!(today().as_str() > "2026-12-01");
    }
}
