//! New Zealand's national public holidays, for moving a card's due date to the next business day.
//!
//! Banks count business days without the regional anniversary days, so those are left out. Holidays on a weekend
//! are observed on the next working day, as the Holidays Act says ("Mondayisation"). Matariki has no rule: its dates
//! are listed in the schedule of the Te Kāhui o Matariki Public Holiday Act 2022, and copied below for the years up
//! to 2035. A later year has no Matariki here, and its answer says so.

use jiff::civil::{Date, Weekday, date};

/// Matariki, from the schedule of the Act. Every one is a Friday, which a test checks.
const MATARIKI: &[(i16, i8, i8)] = &[
    (2022, 6, 24),
    (2023, 7, 14),
    (2024, 6, 28),
    (2025, 6, 20),
    (2026, 7, 10),
    (2027, 6, 25),
    (2028, 7, 14),
    (2029, 7, 6),
    (2030, 6, 21),
    (2031, 7, 11),
    (2032, 7, 2),
    (2033, 6, 24),
    (2034, 7, 7),
    (2035, 6, 29),
];

/// Whether the table knows Matariki for this year.
pub fn knows_year(year: i16) -> bool {
    MATARIKI.iter().any(|(known, _, _)| *known == year)
}

fn is_weekend(day: Date) -> bool {
    matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
}

/// The holidays of one year, as observed.
pub fn holidays(year: i16) -> Vec<Date> {
    let mut days = Vec::new();
    // Two days in a row: each one on a weekend moves to the first working day that is not already a holiday.
    for (month, first) in [(1, 1), (12, 25)] {
        let pair = [date(year, month, first), date(year, month, first + 1)];
        days.extend(pair.iter().copied().filter(|day| !is_weekend(*day)));
        for day in pair.iter().copied().filter(|day| is_weekend(*day)) {
            let mut observed = day;
            while is_weekend(observed) || days.contains(&observed) {
                observed = observed.tomorrow().expect("within the year's range");
            }
            days.push(observed);
        }
    }
    // Waitangi Day and Anzac Day move to the Monday.
    for (month, day) in [(2, 6), (4, 25)] {
        let mut observed = date(year, month, day);
        while is_weekend(observed) {
            observed = observed.tomorrow().expect("within the year's range");
        }
        days.push(observed);
    }
    let easter = easter_sunday(year);
    days.push(easter.checked_sub(jiff::Span::new().days(2)).expect("Good Friday"));
    days.push(easter.tomorrow().expect("Easter Monday"));
    days.push(nth_weekday(year, 6, Weekday::Monday, 1)); // the King's Birthday
    days.push(nth_weekday(year, 10, Weekday::Monday, 4)); // Labour Day
    days.extend(MATARIKI.iter().filter(|(known, _, _)| *known == year).map(|(y, m, d)| date(*y, *m, *d)));
    days.sort();
    days
}

/// The first day on or after `day` that is neither a weekend nor a holiday.
pub fn business_day_from(day: Date) -> Date {
    let mut day = day;
    let mut year_days = (day.year(), holidays(day.year()));
    loop {
        if year_days.0 != day.year() {
            year_days = (day.year(), holidays(day.year()));
        }
        if !is_weekend(day) && !year_days.1.contains(&day) {
            return day;
        }
        day = day.tomorrow().expect("a date this side of 9999");
    }
}

fn nth_weekday(year: i16, month: i8, weekday: Weekday, nth: i8) -> Date {
    let first = date(year, month, 1);
    let offset = (weekday.to_monday_zero_offset() - first.weekday().to_monday_zero_offset()).rem_euclid(7);
    date(year, month, 1 + offset + 7 * (nth - 1))
}

/// The Gregorian Easter Sunday (the anonymous algorithm, as in Meeus).
fn easter_sunday(year: i16) -> Date {
    let y = i32::from(year);
    let (a, b, c) = (y % 19, y / 100, y % 100);
    let (d, e) = (b / 4, b % 4);
    let f = (b + 8) / 25;
    let g = (b - f + 1) / 3;
    let h = (19 * a + b - d - g + 15) % 30;
    let (i, k) = (c / 4, c % 4);
    let l = (32 + 2 * e + 2 * i - h - k) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let month = (h + l - 7 * m + 114) / 31;
    let day = (h + l - 7 * m + 114) % 31 + 1;
    date(year, month as i8, day as i8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Date {
        text.parse().unwrap()
    }

    #[test]
    fn easter_in_known_years() {
        assert_eq!(easter_sunday(2024), d("2024-03-31"));
        assert_eq!(easter_sunday(2025), d("2025-04-20"));
        assert_eq!(easter_sunday(2026), d("2026-04-05"));
        assert_eq!(easter_sunday(2027), d("2027-03-28"));
    }

    #[test]
    fn the_holidays_of_2026_and_2027() {
        let expected_2026 = [
            "2026-01-01",
            "2026-01-02",
            "2026-02-06",
            "2026-04-03",
            "2026-04-06",
            "2026-04-27",
            "2026-06-01",
            "2026-07-10",
            "2026-10-26",
            "2026-12-25",
            "2026-12-28",
        ];
        assert_eq!(holidays(2026), expected_2026.map(d));
        // New Year's Day on a Friday: the 2nd, a Saturday, is observed on Monday the 4th. Christmas on a Saturday.
        let expected_2027 = [
            "2027-01-01",
            "2027-01-04",
            "2027-02-08",
            "2027-03-26",
            "2027-03-29",
            "2027-04-26",
            "2027-06-07",
            "2027-06-25",
            "2027-10-25",
            "2027-12-27",
            "2027-12-28",
        ];
        assert_eq!(holidays(2027), expected_2027.map(d));
        // Christmas on a Sunday: Boxing Day stays Monday, Christmas moves to Tuesday.
        assert!(holidays(2022).contains(&d("2022-12-26")) && holidays(2022).contains(&d("2022-12-27")));
    }

    #[test]
    fn matariki_is_always_a_friday() {
        for (year, month, day) in MATARIKI {
            assert_eq!(date(*year, *month, *day).weekday(), Weekday::Friday);
        }
        assert!(knows_year(2035) && !knows_year(2036));
    }

    #[test]
    fn due_dates_move_past_weekends_and_holidays() {
        assert_eq!(business_day_from(d("2026-12-23")), d("2026-12-23"));
        // Christmas Friday, Boxing Day Saturday observed Monday the 28th.
        assert_eq!(business_day_from(d("2026-12-25")), d("2026-12-29"));
        // 1 January 2027 is a Friday, then a weekend, and the 2nd is observed on Monday the 4th.
        assert_eq!(business_day_from(d("2027-01-01")), d("2027-01-05"));
        assert_eq!(business_day_from(d("2026-04-03")), d("2026-04-07"));
        assert_eq!(business_day_from(d("2026-07-10")), d("2026-07-13"));
    }
}
