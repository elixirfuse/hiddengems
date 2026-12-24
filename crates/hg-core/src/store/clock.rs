//! Local time through SQLite, which knows the time zone of the computer.

use crate::error::Result;

use super::Store;

impl Store {
    /// `at` (unix seconds) after SQLite date modifiers such as `start of day` or `-7 days`,
    /// which work on local time.
    pub fn local_time(&self, at: i64, modifiers: &[&str]) -> Result<i64> {
        let places = ", ?".repeat(modifiers.len());
        let sql = format!("SELECT unixepoch(?, 'unixepoch', 'localtime'{places}, 'utc')");
        let at = at.to_string();
        let values = std::iter::once(&*at).chain(modifiers.iter().copied());
        let time = self
            .conn()
            .query_row(&sql, rusqlite::params_from_iter(values), |row| row.get(0))?;
        Ok(time)
    }

    /// When a day such as `2026-12-01` begins here. `None` when there is no such day.
    pub fn local_day(&self, day: &str) -> Result<Option<i64>> {
        // SQLite turns February 30 into March 2.
        let sql = "SELECT CASE WHEN date(?1, '+0 days') = ?1 THEN unixepoch(?1, 'utc') END";
        Ok(self.conn().query_row(sql, [day], |row| row.get(0))?)
    }

    /// Local date and time to the minute, `2026-12-01 09:30`.
    pub fn local_minute(&self, at_ms: i64) -> Result<String> {
        let sql = "SELECT coalesce(strftime('%Y-%m-%d %H:%M', ?1, 'unixepoch', 'localtime'), '')";
        let at = at_ms.div_euclid(1000);
        Ok(self.conn().query_row(sql, [at], |row| row.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_begin_at_local_midnight() {
        let store = Store::open_in_memory().unwrap();
        let day = store.local_day("2026-12-23").unwrap().unwrap();
        assert_eq!(store.local_minute(day * 1000).unwrap(), "2026-12-23 00:00");
        let noon = day + 12 * 3600;
        assert_eq!(store.local_time(noon, &[]).unwrap(), noon);
        assert_eq!(store.local_time(noon, &["start of day"]).unwrap(), day);
        for wrong in ["2026-02-30", "2026-13-01", "soon", "now"] {
            assert_eq!(store.local_day(wrong).unwrap(), None, "{wrong}");
        }
    }
}
