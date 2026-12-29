use super::PeriodValue;
use jiff::SignedDuration;
use jiff::civil::{Date, DateTime};

/// A selection of days, used by a [`TimeFilter`].
#[derive(Clone, Debug)]
pub enum DaySelection {
    /// The days of the given months, from 1 (January) to 12 (December).
    Months(Vec<i8>),
    /// The ordinal days of the year from `start` to `end`, both included, from 1 to 366.
    ///
    /// If `start` is after `end`, the range wraps over the end of the year: a `start` of 335
    /// and an `end` of 59 selects December, January and February in a year that is not a leap
    /// year. The ordinal of a date depends on whether its year is a leap year: from March, a
    /// day of a leap year is one more than the same date of other years.
    DayOfYearRange { start: i16, end: i16 },
    /// The days of every year from `start` to `end`, both included, each a `(month, day)` pair.
    ///
    /// If `start` is after `end`, the range wraps over the end of the year. Pairs are compared
    /// rather than made into dates, so a range that starts or ends on 29 February needs no leap
    /// year: in other years, it starts on 1 March, or ends on 28 February.
    MonthDayRange { start: (i8, i8), end: (i8, i8) },
    /// The days from `start` to `end`, both included.
    DateRange { start: Date, end: Date },
}

impl DaySelection {
    fn contains(&self, date: Date) -> bool {
        match self {
            Self::Months(months) => months.contains(&date.month()),
            Self::DayOfYearRange { start, end } => in_annual_range(date.day_of_year(), *start, *end),
            Self::MonthDayRange { start, end } => in_annual_range((date.month(), date.day()), *start, *end),
            Self::DateRange { start, end } => (*start..=*end).contains(&date),
        }
    }
}

/// Whether `value` is from `start` to `end`, both included, wrapping over the end of the year if
/// `start` is after `end`.
fn in_annual_range<T: PartialOrd>(value: T, start: T, end: T) -> bool {
    if start <= end {
        start <= value && value <= end
    } else {
        value >= start || value <= end
    }
}

/// Which days an [`Aggregator`](super::Aggregator) aggregates.
///
/// A day is aggregated if it is in any of the `include` selections, or there are none, and in
/// none of the `exclude` selections. For example, including the summer months and excluding a
/// warm-up period aggregates the summers after the warm-up.
///
/// Days are selected whole. A value that covers days the filter excludes is used once, for the time
/// it covers on included days (see [`TimeFilter::filter_value`]).
#[derive(Clone, Debug, Default)]
pub struct TimeFilter {
    include: Vec<DaySelection>,
    exclude: Vec<DaySelection>,
}

impl TimeFilter {
    pub fn new(include: Vec<DaySelection>, exclude: Vec<DaySelection>) -> Self {
        Self { include, exclude }
    }

    /// A filter of only the days in any of `selections`.
    pub fn include(selections: Vec<DaySelection>) -> Self {
        Self::new(selections, Vec::new())
    }

    /// A filter of every day but those in any of `selections`.
    pub fn exclude(selections: Vec<DaySelection>) -> Self {
        Self::new(Vec::new(), selections)
    }

    /// Whether the values of the given day are aggregated.
    pub fn includes(&self, date: Date) -> bool {
        let included = self.include.is_empty() || self.include.iter().any(|s| s.contains(date));
        included && !self.exclude.iter().any(|s| s.contains(date))
    }

    /// The part of `value` on the days this filter includes, with the end of the last of them;
    /// `None` if it includes none.
    ///
    /// The part starts with the first included day and has the value of `value`. Its duration is
    /// the time `value` covers on included days, so that a value split by an excluded day is used
    /// once and weighted by the time it is included. It then ends before the returned end, by the
    /// excluded time between its included days. A value that lies within included days is
    /// returned unchanged.
    pub fn filter_value(&self, value: PeriodValue<f64>) -> Option<(PeriodValue<f64>, DateTime)> {
        let end = value.end();
        let mut included: Option<(DateTime, SignedDuration, DateTime)> = None;
        let mut current = value.start;

        while current < end {
            let day_end = start_of_next_day(&current).min(end);

            if self.includes(current.date()) {
                let day_duration = day_end.duration_since(current);
                included = Some(match included {
                    Some((start, duration, _)) => (start, duration + day_duration, day_end),
                    None => (current, day_duration, day_end),
                });
            }

            current = day_end;
        }

        included.map(|(start, duration, end)| (PeriodValue::new(start, duration.into(), value.value), end))
    }
}

fn start_of_next_day(date_time: &DateTime) -> DateTime {
    date_time
        .date()
        .tomorrow()
        .expect("Date overflowed when calculating the next day.")
        .to_datetime(jiff::civil::Time::midnight())
}

#[cfg(test)]
mod tests {
    use super::{DaySelection, TimeFilter};
    use crate::recorders::PeriodValue;
    use crate::timestep::PywrDuration;
    use jiff::civil::date;

    #[test]
    fn test_months() {
        let filter = TimeFilter::include(vec![DaySelection::Months(vec![6, 7, 8])]);
        assert!(!filter.includes(date(2021, 5, 31)));
        assert!(filter.includes(date(2021, 6, 1)));
        assert!(filter.includes(date(2021, 8, 31)));
        assert!(!filter.includes(date(2021, 9, 1)));

        let filter = TimeFilter::exclude(vec![DaySelection::Months(vec![6, 7, 8])]);
        assert!(filter.includes(date(2021, 5, 31)));
        assert!(!filter.includes(date(2021, 6, 1)));
    }

    #[test]
    fn test_day_of_year_range() {
        // Days 32 to 59 are February in a year that is not a leap year.
        let filter = TimeFilter::include(vec![DaySelection::DayOfYearRange { start: 32, end: 59 }]);
        assert!(!filter.includes(date(2021, 1, 31)));
        assert!(filter.includes(date(2021, 2, 1)));
        assert!(filter.includes(date(2021, 2, 28)));
        assert!(!filter.includes(date(2021, 3, 1)));
        // In a leap year, day 59 is 28 February, and 29 February is day 60.
        assert!(!filter.includes(date(2024, 2, 29)));
    }

    #[test]
    fn test_day_of_year_range_wraps() {
        // December and January in a year that is not a leap year.
        let filter = TimeFilter::include(vec![DaySelection::DayOfYearRange { start: 335, end: 31 }]);
        assert!(filter.includes(date(2021, 12, 1)));
        assert!(filter.includes(date(2021, 12, 31)));
        assert!(filter.includes(date(2022, 1, 1)));
        assert!(filter.includes(date(2022, 1, 31)));
        assert!(!filter.includes(date(2022, 2, 1)));
        assert!(!filter.includes(date(2021, 11, 30)));
    }

    #[test]
    fn test_month_day_range() {
        // 15 June to 15 September.
        let filter = TimeFilter::include(vec![DaySelection::MonthDayRange {
            start: (6, 15),
            end: (9, 15),
        }]);
        assert!(!filter.includes(date(2021, 6, 14)));
        assert!(filter.includes(date(2021, 6, 15)));
        assert!(filter.includes(date(2021, 7, 31)));
        assert!(filter.includes(date(2021, 9, 15)));
        assert!(!filter.includes(date(2021, 9, 16)));
        // The same dates in a leap year, unlike a range of days of the year.
        assert!(!filter.includes(date(2024, 6, 14)));
        assert!(filter.includes(date(2024, 6, 15)));
        assert!(filter.includes(date(2024, 9, 15)));
        assert!(!filter.includes(date(2024, 9, 16)));
    }

    #[test]
    fn test_month_day_range_wraps_and_leap_day() {
        // November to 29 February: the end of February in every year.
        let filter = TimeFilter::include(vec![DaySelection::MonthDayRange {
            start: (11, 1),
            end: (2, 29),
        }]);
        assert!(!filter.includes(date(2021, 10, 31)));
        assert!(filter.includes(date(2021, 11, 1)));
        assert!(filter.includes(date(2022, 1, 1)));
        assert!(filter.includes(date(2022, 2, 28)));
        assert!(!filter.includes(date(2022, 3, 1)));
        assert!(filter.includes(date(2024, 2, 29)));
        assert!(!filter.includes(date(2024, 3, 1)));

        // From 29 February: from 1 March in other years.
        let filter = TimeFilter::include(vec![DaySelection::MonthDayRange {
            start: (2, 29),
            end: (3, 31),
        }]);
        assert!(!filter.includes(date(2021, 2, 28)));
        assert!(filter.includes(date(2021, 3, 1)));
        assert!(filter.includes(date(2024, 2, 29)));
    }

    #[test]
    fn test_date_range() {
        // A first year of warm-up, left out.
        let filter = TimeFilter::exclude(vec![DaySelection::DateRange {
            start: date(2000, 1, 1),
            end: date(2000, 12, 31),
        }]);
        assert!(!filter.includes(date(2000, 1, 1)));
        assert!(!filter.includes(date(2000, 12, 31)));
        assert!(filter.includes(date(2001, 1, 1)));
        assert!(filter.includes(date(1999, 12, 31)));
    }

    #[test]
    fn test_include_and_exclude() {
        // The summers after a warm-up year.
        let filter = TimeFilter::new(
            vec![DaySelection::Months(vec![6, 7, 8])],
            vec![DaySelection::DateRange {
                start: date(2000, 1, 1),
                end: date(2000, 12, 31),
            }],
        );
        assert!(!filter.includes(date(2000, 7, 1)));
        assert!(!filter.includes(date(2001, 5, 31)));
        assert!(filter.includes(date(2001, 7, 1)));

        // With neither, every day.
        assert!(TimeFilter::default().includes(date(2000, 7, 1)));
    }

    #[test]
    fn test_selections_combine() {
        let selections = || {
            vec![
                DaySelection::Months(vec![1]),
                DaySelection::DayOfYearRange { start: 365, end: 365 },
            ]
        };
        let include = TimeFilter::include(selections());
        let exclude = TimeFilter::exclude(selections());
        for (day, in_either) in [
            (date(2021, 1, 15), true),
            (date(2021, 12, 31), true),
            (date(2021, 6, 1), false),
        ] {
            assert_eq!(include.includes(day), in_either);
            assert_eq!(exclude.includes(day), !in_either);
        }
    }

    #[test]
    fn test_filter_value() {
        let filter = TimeFilter::include(vec![DaySelection::Months(vec![6])]);
        let week = |start| PeriodValue::new(start, PywrDuration::from_days(7), 2.0);

        // Within June: unchanged.
        let (part, end) = filter.filter_value(week(date(2021, 6, 10).at(0, 0, 0, 0))).unwrap();
        assert_eq!(part.start, date(2021, 6, 10).at(0, 0, 0, 0));
        assert_eq!(part.end(), date(2021, 6, 17).at(0, 0, 0, 0));
        assert_eq!(end, part.end());

        // Across the start and end of June: cut to the June days.
        let (part, end) = filter.filter_value(week(date(2021, 5, 29).at(0, 0, 0, 0))).unwrap();
        assert_eq!(part.start, date(2021, 6, 1).at(0, 0, 0, 0));
        assert_eq!(part.end(), date(2021, 6, 5).at(0, 0, 0, 0));
        assert_eq!(end, part.end());
        assert_eq!(part.value, 2.0);

        let (part, end) = filter.filter_value(week(date(2021, 6, 28).at(0, 0, 0, 0))).unwrap();
        assert_eq!(part.start, date(2021, 6, 28).at(0, 0, 0, 0));
        assert_eq!(end, date(2021, 7, 1).at(0, 0, 0, 0));

        // Outside June: nothing.
        assert!(filter.filter_value(week(date(2021, 7, 10).at(0, 0, 0, 0))).is_none());
    }

    #[test]
    fn test_filter_value_with_gap() {
        // Excluding one day in the middle of a week leaves one value, of the six days included,
        // which ends with the last of them.
        let filter = TimeFilter::exclude(vec![DaySelection::DayOfYearRange { start: 3, end: 3 }]);
        let value = PeriodValue::new(date(2021, 1, 1).at(0, 0, 0, 0), PywrDuration::from_days(7), 1.0);
        let (part, end) = filter.filter_value(value).unwrap();
        assert_eq!(part.start, date(2021, 1, 1).at(0, 0, 0, 0));
        assert_eq!(part.duration, PywrDuration::from_days(6));
        assert_eq!(end, date(2021, 1, 8).at(0, 0, 0, 0));
    }

    #[test]
    fn test_filter_value_sub_daily() {
        // A value of a few hours is kept or dropped by its day.
        let filter = TimeFilter::include(vec![DaySelection::Months(vec![6])]);
        let value = PeriodValue::new(date(2021, 6, 30).at(6, 0, 0, 0), PywrDuration::from_hours(6), 1.0);
        let (part, _) = filter.filter_value(value).unwrap();
        assert_eq!(part.duration, PywrDuration::from_hours(6));

        let value = PeriodValue::new(date(2021, 7, 1).at(6, 0, 0, 0), PywrDuration::from_hours(6), 1.0);
        assert!(filter.filter_value(value).is_none());
    }
}
