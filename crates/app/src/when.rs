//! When something happened, as a person reads it: how long ago, and the exact time in the
//! user's own time zone.

use jiff::{Timestamp, tz::TimeZone};

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    Timestamp::now().as_second()
}

/// How long before `now` it was, such as `3 hours ago`. A time still to come, as a wrong clock
/// writes one, is given as its date.
pub fn relative(seconds: i64, now: i64) -> String {
    let count = |n: i64, unit: &str| match n {
        1 => format!("1 {unit} ago"),
        n => format!("{n} {unit}s ago"),
    };
    match now.saturating_sub(seconds) {
        ago if ago < -MINUTE => format(seconds, "%-d %B %Y"),
        ago if ago < MINUTE => "just now".to_owned(),
        ago if ago < HOUR => count(ago / MINUTE, "minute"),
        ago if ago < DAY => count(ago / HOUR, "hour"),
        ago if ago < 2 * DAY => "yesterday".to_owned(),
        ago if ago < 30 * DAY => count(ago / DAY, "day"),
        ago if ago < 365 * DAY => count(ago / (30 * DAY), "month"),
        ago => count(ago / (365 * DAY), "year"),
    }
}

/// The exact moment, in the user's time zone.
pub fn exact(seconds: i64) -> String {
    format(seconds, "%A, %-d %B %Y, %H:%M:%S (UTC%:z)")
}

fn format(seconds: i64, format: &str) -> String {
    Timestamp::from_second(seconds)
        .map(|time| {
            time.to_zoned(TimeZone::system())
                .strftime(format)
                .to_string()
        })
        // Outside the years jiff knows, which a hand-written commit can be.
        .unwrap_or_else(|_| format!("{seconds} seconds after 1970"))
}
