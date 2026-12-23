//! When a commit was made, short enough for a column.

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// How long ago, for a week, and the date after that, without the year if it is this one. Days
/// are those of the time zone the commit was made in, as git shows them.
pub fn short(time: i64, offset: i32, now: i64) -> String {
    match now - time {
        // A clock a little ahead of this one is no reason to show a date.
        ago if (-HOUR..MINUTE).contains(&ago) => "just now".to_owned(),
        ago if (0..HOUR).contains(&ago) => format!("{} min ago", ago / MINUTE),
        ago if (0..DAY).contains(&ago) => format!("{} h ago", ago / HOUR),
        ago if (0..2 * DAY).contains(&ago) => "yesterday".to_owned(),
        ago if (0..7 * DAY).contains(&ago) => format!("{} days ago", ago / DAY),
        _ => {
            let date = |time: i64| civil(time.saturating_add(offset.into()).div_euclid(DAY));
            let (year, month, day) = date(time);
            let month = MONTHS[month as usize - 1];
            if year == date(now).0 {
                format!("{day} {month}")
            } else {
                format!("{day} {month} {year}")
            }
        }
    }
}

/// The year, month and day this many days after 1 January 1970.
fn civil(days: i64) -> (i64, i64, i64) {
    // Counted in eras of 400 years from 1 March of year 0, so that a leap day ends its year.
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_week_is_counted_and_older_is_dated() {
        // 2024-02-29 12:00:00 UTC, by `date -d`.
        let leap = 1_709_208_000;
        assert_eq!(short(leap, 0, leap + 5), "just now");
        assert_eq!(
            short(leap, 0, leap - 90),
            "just now",
            "a clock slightly ahead"
        );
        assert_eq!(short(leap, 0, leap + 61), "1 min ago");
        assert_eq!(short(leap, 0, leap + 5 * HOUR), "5 h ago");
        assert_eq!(short(leap, 0, leap + 30 * HOUR), "yesterday");
        assert_eq!(short(leap, 0, leap + 6 * DAY), "6 days ago");
        assert_eq!(short(leap, 0, leap + 8 * DAY), "29 Feb");
        assert_eq!(
            short(leap, 12 * 3600, leap + 8 * DAY),
            "1 Mar",
            "its own day"
        );
        assert_eq!(short(leap, 0, leap + 400 * DAY), "29 Feb 2024");
        assert_eq!(short(leap, 0, 0), "29 Feb 2024", "a date still to come");
    }

    #[test]
    fn dates_far_from_now_are_right_too() {
        assert_eq!(short(0, 0, 1_709_208_000), "1 Jan 1970");
        assert_eq!(short(-DAY, 0, 1_709_208_000), "31 Dec 1969");
        assert_eq!(short(951_782_400, 0, 1_709_208_000), "29 Feb 2000");
        assert_eq!(short(4_107_542_400, 0, 1_709_208_000), "1 Mar 2100");
    }
}
