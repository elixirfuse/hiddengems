//! Meetings by id, or by when they were: `last`, `yesterday`, `last week's calls`.

use hiddengems_core::store::{EventRow, Store};

use super::now_ms;
use crate::Result;

/// More than anybody records.
const ALL: u32 = 100_000;
/// Words around a time that say nothing about it.
const NOISE: [&str; 14] = [
    "the", "my", "our", "from", "on", "in", "of", "meeting", "meetings", "call", "calls", "sync",
    "syncs", "1:1",
];
const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

/// The meetings that `which` means, the most recent first. It is one of
///
/// - an id
/// - `last`, or `the last meeting`: the most recent one
/// - `all`
/// - `today`, `yesterday`, `monday`, `last monday`, `2026-12-01`
/// - `this week`, `last week`, `this month`, `last month`. Weeks begin on Monday
/// - `last 3 days`, `past 2 weeks`, `last 6 months`: until now
/// - `since` before a time: until now
///
/// `None` when it is none of these. Times are those of this computer.
pub fn find(store: &Store, which: &str) -> Result<Option<Vec<EventRow>>> {
    if let Some(event) = store.event(which.trim())? {
        return Ok(Some(vec![event]));
    }
    let phrase = which.to_lowercase().replace('’', "'");
    let words: Vec<&str> = phrase
        .split_whitespace()
        .map(|word| word.strip_suffix("'s").unwrap_or(word))
        .filter(|word| !NOISE.contains(word))
        .collect();
    let mut events = match &*words {
        ["last" | "latest"] => return Ok(Some(store.recent_events(1)?)),
        ["all"] => return Ok(Some(store.recent_events(ALL)?)),
        _ => store.recent_events(ALL)?,
    };
    let Some((from, to)) = span(store, now_ms().div_euclid(1000), &words)? else {
        return Ok(None);
    };
    events.retain(|event| (from * 1000..to * 1000).contains(&event.started_at));
    Ok(Some(events))
}

/// The time that `words` mean, as unix seconds, without the last one.
fn span(store: &Store, now: i64, words: &[&str]) -> Result<Option<(i64, i64)>> {
    if let ["since", rest @ ..] = words {
        let since = span(store, now, rest)?;
        return Ok(since.map(|(from, _)| (from, now + 1)));
    }
    let weekday = |name: &str| {
        let day = WEEKDAYS.iter().position(|day| *day == name)?;
        Some(format!("weekday {day}"))
    };
    let day = "start of day";
    // To the Sunday that ends this week, and back to its Monday.
    let monday = ["weekday 0", "-6 days"];
    let (from, length): (Vec<&str>, &str) = match words {
        ["today"] => (vec![day], "+1 day"),
        ["yesterday"] => (vec![day, "-1 day"], "+1 day"),
        ["this", "week"] => ([&[day], &monday[..]].concat(), "+7 days"),
        ["last", "week"] => ([&[day], &monday[..], &["-7 days"]].concat(), "+7 days"),
        ["this", "month"] => (vec!["start of month"], "+1 month"),
        ["last", "month"] => (vec!["start of month", "-1 month"], "+1 month"),
        ["last" | "past", count, unit] => {
            let (Ok(count), Some(unit)) = (count.parse::<u16>(), unit_days(unit)) else {
                return Ok(None);
            };
            let back = match unit {
                Unit::Days(days) => format!("-{} days", u32::from(count) * days),
                Unit::Month => format!("-{count} months"),
            };
            return Ok(Some((store.local_time(now, &[day, &back])?, now + 1)));
        }
        [name] | ["last", name] => {
            if let Some(weekday) = weekday(name) {
                // The next such day from a week ago on, so "last" leaves out today.
                let back = if words.len() == 1 {
                    "-6 days"
                } else {
                    "-7 days"
                };
                let from = store.local_time(now, &[day, back, &weekday])?;
                return Ok(Some((from, store.local_time(from, &["+1 day"])?)));
            }
            let Some(from) = store.local_day(name)?.filter(|_| words.len() == 1) else {
                return Ok(None);
            };
            return Ok(Some((from, store.local_time(from, &["+1 day"])?)));
        }
        _ => return Ok(None),
    };
    let from = store.local_time(now, &from)?;
    Ok(Some((from, store.local_time(from, &[length])?)))
}

enum Unit {
    Days(u32),
    Month,
}

fn unit_days(name: &str) -> Option<Unit> {
    match name.strip_suffix('s').unwrap_or(name) {
        "day" => Some(Unit::Days(1)),
        "week" => Some(Unit::Days(7)),
        "month" => Some(Unit::Month),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_whole_local_days() {
        let store = Store::open_in_memory().unwrap();
        let at = |minute: &str| {
            let (day, time) = minute.split_once(' ').unwrap();
            let (hour, minute) = time.split_once(':').unwrap();
            let seconds: i64 = hour.parse::<i64>().unwrap() * 3600;
            store.local_day(day).unwrap().unwrap() + seconds + minute.parse::<i64>().unwrap() * 60
        };
        // A Wednesday.
        let now = at("2026-12-23 15:30");
        let means = |phrase: &str| {
            let words: Vec<&str> = phrase.split(' ').collect();
            let (from, to) = span(&store, now, &words).unwrap()?;
            let show = |at: i64| store.local_minute(at * 1000).unwrap();
            let to = if to == now + 1 {
                "now".into()
            } else {
                show(to)
            };
            Some(format!("{} {to}", show(from)).replace(" 00:00", ""))
        };
        for (phrase, expected) in [
            ("today", "2026-12-23 2026-12-24"),
            ("yesterday", "2026-12-22 2026-12-23"),
            ("this week", "2026-12-21 2026-12-28"),
            ("last week", "2026-12-14 2026-12-21"),
            ("this month", "2026-12-01 2027-01-01"),
            ("last month", "2026-11-01 2026-12-01"),
            ("last 3 days", "2026-12-20 now"),
            ("past 2 weeks", "2026-12-09 now"),
            ("last 1 month", "2026-11-23 now"),
            ("monday", "2026-12-21 2026-12-22"),
            ("wednesday", "2026-12-23 2026-12-24"),
            ("last wednesday", "2026-12-16 2026-12-17"),
            ("last thursday", "2026-12-17 2026-12-18"),
            ("2026-12-01", "2026-12-01 2026-12-02"),
            ("since 2026-12-01", "2026-12-01 now"),
            ("since last monday", "2026-12-21 now"),
        ] {
            assert_eq!(means(phrase).as_deref(), Some(expected), "{phrase}");
        }
        for unknown in ["", "soon", "next week", "last 2026-12-01", "last many days"] {
            assert_eq!(means(unknown), None, "{unknown}");
        }
        // On a Sunday, the week is the one that ends today.
        let sunday = at("2026-12-27 09:00");
        let (from, _) = span(&store, sunday, &["this", "week"]).unwrap().unwrap();
        assert_eq!(from, at("2026-12-21 00:00"));
    }

    #[test]
    fn meetings_are_found_by_id_and_by_time() {
        let store = Store::open_in_memory().unwrap();
        let day = 24 * 3600 * 1000;
        for (id, started_at) in [("old", now_ms() - 60 * day), ("new", now_ms() - 1)] {
            let event = EventRow {
                event_id: id.into(),
                name: id.into(),
                started_at,
                ended_at: None,
                attendees: Vec::new(),
            };
            store.upsert_event(&event).unwrap();
        }
        let ids = |which: &str| {
            let events = find(&store, which).unwrap()?;
            Some(events.into_iter().map(|e| e.event_id).collect::<Vec<_>>())
        };
        assert_eq!(ids("old").unwrap(), ["old"]);
        assert_eq!(ids("the last call").unwrap(), ["new"]);
        assert_eq!(ids("All my meetings").unwrap(), ["new", "old"]);
        assert_eq!(ids("this week’s sync").unwrap(), ["new"]);
        assert_eq!(ids("last 3 months").unwrap(), ["new", "old"]);
        assert_eq!(ids("gone"), None);
    }
}
