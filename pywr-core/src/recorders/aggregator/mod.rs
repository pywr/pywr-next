use crate::agg_funcs::AggFuncF64;
use crate::timestep::PywrDuration;
use jiff::ToSpan;
use jiff::civil::DateTime;
use std::num::NonZeroI64;

mod time_filter;

pub use time_filter::{DaySelection, TimeFilter};

#[derive(Clone, Debug)]
pub enum AggregationFrequency {
    Monthly,
    Annual,
    Days(NonZeroI64),
}

impl AggregationFrequency {
    fn is_date_in_period(&self, period_start: &DateTime, date: &DateTime) -> bool {
        match self {
            Self::Monthly => (period_start.year() == date.year()) && (period_start.month() == date.month()),
            Self::Annual => period_start.year() == date.year(),
            Self::Days(days) => {
                let period_end = period_start
                    .checked_add(days.get().days())
                    .expect("Date overflowed when calculating period end.");
                (period_start <= date) && (date < &period_end)
            }
        }
    }

    fn start_of_next_period(&self, current_date: &DateTime) -> DateTime {
        match self {
            Self::Monthly => {
                let next_month = current_date
                    .checked_add(1.months())
                    .expect("Date overflowed when calculating next month.");
                next_month.first_of_month().start_of_day()
            }
            Self::Annual => {
                let next_year = current_date
                    .checked_add(1.years())
                    .expect("Date overflowed when calculating next year.");
                next_year.first_of_year().start_of_day()
            }
            Self::Days(days) => current_date
                .checked_add(days.get().days())
                .expect("Date overflowed when calculating next period."),
        }
    }

    /// Split the value representing a period into multiple ['PeriodValue'] that do not cross the
    /// boundary of the given period.
    fn split_value_into_periods(&self, value: PeriodValue<f64>) -> Vec<PeriodValue<f64>> {
        let mut sub_values = Vec::new();

        let mut current_date = value.start;
        let end_date = value.duration + value.start;

        while current_date < end_date {
            let start_of_next_period = self.start_of_next_period(&current_date);

            let current_duration = if start_of_next_period <= end_date {
                start_of_next_period.duration_since(current_date)
            } else {
                end_date.duration_since(current_date)
            };

            sub_values.push(PeriodValue {
                start: current_date,
                duration: current_duration.into(),
                value: value.value,
            });

            current_date = start_of_next_period;
        }

        sub_values
    }
}

#[derive(Default, Debug, Clone)]
struct PeriodicAggregatorState {
    current_values: Option<Vec<PeriodValue<f64>>>,
}

impl PeriodicAggregatorState {
    fn process_value(
        &mut self,
        value: PeriodValue<f64>,
        agg_freq: &AggregationFrequency,
        agg_func: &AggFuncF64,
    ) -> Option<PeriodValue<f64>> {
        if let Some(current_values) = self.current_values.as_mut() {
            // SAFETY: The current_values vector is guaranteed to contain at least one value.
            let current_period_start = current_values
                .first()
                .expect("Aggregation state contains no values when at least one is expected.")
                .start;

            // Determine if the value is in the current period
            if agg_freq.is_date_in_period(&current_period_start, &value.start) {
                // New value in the current aggregation period; just append it.
                current_values.push(value);

                None
            } else {
                // New value is part of a different period (assume the next one).

                // Calculate the aggregated value of the previous period, which ends with its last
                // value. That is the start of the new value, unless a time filter left a gap.
                let agg_period = if let Some(agg_value) = agg_func.calc_period_values(current_values) {
                    let current_period_end = current_values
                        .last()
                        .expect("Aggregation state contains no values when at least one is expected.")
                        .end();
                    let agg_duration = current_period_end.duration_since(current_period_start);
                    Some(PeriodValue::new(current_period_start, agg_duration.into(), agg_value))
                } else {
                    None
                };

                // Reset the state for the next period
                current_values.clear();
                current_values.push(value);

                // Finally return the aggregated value from the previous period
                agg_period
            }
        } else {
            // No previous values defined; just append the value
            self.current_values = Some(vec![value]);

            None
        }
    }

    fn process_value_no_period(&mut self, value: PeriodValue<f64>) {
        if let Some(current_values) = self.current_values.as_mut() {
            current_values.push(value);
        } else {
            self.current_values = Some(vec![value]);
        }
    }

    fn calc_aggregation(&self, agg_func: &AggFuncF64) -> Option<PeriodValue<f64>> {
        if let Some(current_values) = &self.current_values {
            if let Some(agg_value) = agg_func.calc_period_values(current_values) {
                // SAFETY: The current_values vector is guaranteed to contain at least one value.
                let current_period_start = current_values
                    .first()
                    .expect("Aggregation state contains no values when at least one is expected.")
                    .start;

                let current_period_end = current_values
                    .last()
                    .expect("Aggregation state contains no values when at least one is expected.")
                    .start;
                let current_period_duration = current_period_end.duration_since(current_period_start);
                Some(PeriodValue::new(
                    current_period_start,
                    current_period_duration.into(),
                    agg_value,
                ))
            } else {
                None
            }
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
struct PeriodicAggregator {
    frequency: Option<AggregationFrequency>,
    function: AggFuncF64,
    time_filter: Option<TimeFilter>,
}

#[derive(Debug, Copy, Clone)]
pub struct PeriodValue<T> {
    pub start: DateTime,
    pub duration: PywrDuration,
    pub value: T,
}

impl<T> PeriodValue<T> {
    pub fn new(start: DateTime, duration: PywrDuration, value: T) -> Self {
        Self { start, duration, value }
    }

    /// The end of the period.
    pub fn end(&self) -> DateTime {
        self.duration + self.start
    }
}

impl<T> PeriodValue<Vec<T>> {
    pub fn index(&self, index: usize) -> PeriodValue<T>
    where
        T: Copy,
    {
        PeriodValue {
            start: self.start,
            duration: self.duration,
            value: self.value[index],
        }
    }
    pub fn len(&self) -> usize {
        self.value.len()
    }

    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }
}

impl<T> From<&[PeriodValue<T>]> for PeriodValue<Vec<T>>
where
    T: Copy,
{
    fn from(values: &[PeriodValue<T>]) -> Self {
        let start = values.first().expect("Empty vector of period values.").start;
        let duration = values.last().expect("Empty vector of period values.").duration;

        let value = values.iter().map(|v| v.value).collect();
        Self { start, duration, value }
    }
}

impl PeriodicAggregator {
    fn setup(&self) -> PeriodicAggregatorState {
        PeriodicAggregatorState::default()
    }

    /// Append a new value to the aggregator.
    ///
    /// The new value should sequentially follow from the previously processed values. If the
    /// value completes a new aggregation period then a value representing that aggregation is
    /// returned.
    fn process_value(
        &self,
        current_state: &mut PeriodicAggregatorState,
        value: PeriodValue<f64>,
    ) -> Option<PeriodValue<f64>> {
        match &self.time_filter {
            None => self.process_included_value(current_state, value),
            Some(filter) => {
                let mut agg_value = None;
                for part in filter.filter_value(value) {
                    let av = self.process_included_value(current_state, part);
                    if av.is_some() {
                        if agg_value.is_some() {
                            panic!(
                                "Multiple aggregated values yielded from aggregator. This indicates that the given value spans multiple aggregation periods which is not supported."
                            )
                        }
                        agg_value = av;
                    }
                }
                agg_value
            }
        }
    }

    /// Append a value that the time filter, if any, includes.
    fn process_included_value(
        &self,
        current_state: &mut PeriodicAggregatorState,
        value: PeriodValue<f64>,
    ) -> Option<PeriodValue<f64>> {
        // Split the given period into separate periods that align with the aggregation period.
        let mut agg_value = None;

        if let Some(period) = &self.frequency {
            for v in period.split_value_into_periods(value) {
                let av = current_state.process_value(v, period, &self.function);
                if av.is_some() {
                    if agg_value.is_some() {
                        panic!(
                            "Multiple aggregated values yielded from aggregator. This indicates that the given value spans multiple aggregation periods which is not supported."
                        )
                    }
                    agg_value = av;
                }
            }
        } else {
            current_state.process_value_no_period(value);
        }
        agg_value
    }

    fn calc_aggregation(&self, state: &PeriodicAggregatorState) -> Option<PeriodValue<f64>> {
        state.calc_aggregation(&self.function)
    }
}

#[derive(Debug, Clone)]
pub struct AggregatorState {
    state: PeriodicAggregatorState,
    child: Option<Box<AggregatorState>>,
}

#[derive(Clone, Debug)]
pub struct Aggregator {
    agg: PeriodicAggregator,
    child: Option<Box<Aggregator>>,
}

impl Aggregator {
    pub fn new(period: Option<AggregationFrequency>, function: AggFuncF64, child: Option<Aggregator>) -> Self {
        Self {
            agg: PeriodicAggregator {
                frequency: period,
                function,
                time_filter: None,
            },
            child: child.map(Box::new),
        }
    }

    /// Aggregate only the values on the days `time_filter` includes.
    ///
    /// The filter applies to the values this aggregator receives: those of the metrics, or the
    /// aggregated values of its child aggregator, if it has one. A value that covers days the
    /// filter excludes is cut to the days it includes (see [`TimeFilter::filter_value`]).
    ///
    /// A period that the filter leaves without values gives no aggregated value. An aggregated
    /// value starts with the first value of its period and ends with the last, so its duration
    /// includes any days excluded between them. A `Days` period starts with its first value, so
    /// periods start again after a gap.
    pub fn with_time_filter(mut self, time_filter: TimeFilter) -> Self {
        self.agg.time_filter = Some(time_filter);
        self
    }

    pub fn setup(&self) -> AggregatorState {
        AggregatorState {
            state: self.agg.setup(),
            child: self.child.as_ref().map(|c| Box::new(c.setup())),
        }
    }

    /// Append a new value to the aggregator.
    pub fn append_value(&self, state: &mut AggregatorState, value: PeriodValue<f64>) -> Option<PeriodValue<f64>> {
        let agg_value = match (&self.child, state.child.as_mut()) {
            (Some(child), Some(child_state)) => child.append_value(child_state, value),
            (None, None) => Some(value),
            (None, Some(_)) => panic!("Aggregator state contains a child state when none is expected."),
            (Some(_), None) => panic!("Aggregator state does not contain a child state when one is expected."),
        };

        if let Some(agg_value) = agg_value {
            self.agg.process_value(&mut state.state, agg_value)
        } else {
            None
        }
    }

    /// Compute the final aggregation value from the current state.
    ///
    /// This will also compute the final aggregation value from the child aggregators if any exists.
    /// This includes aggregation calculations over partial or unfinished periods.
    pub fn finalise(&self, state: &mut AggregatorState) -> Option<PeriodValue<f64>> {
        let final_child_value = match (&self.child, state.child.as_mut()) {
            (Some(child), Some(child_state)) => child.finalise(child_state),
            (None, None) => None,
            (None, Some(_)) => panic!("Aggregator state contains a child state when none is expected."),
            (Some(_), None) => panic!("Aggregator state does not contain a child state when one is expected."),
        };

        // If there is a final value from the child aggregator then process it
        if let Some(final_child_value) = final_child_value {
            let _ = self.agg.process_value(&mut state.state, final_child_value);
        }

        // Finally, compute the aggregation of the current state
        self.agg.calc_aggregation(&state.state)
    }

    /// Create the initial default state for the aggregator.
    pub fn default_state(&self) -> AggregatorState {
        let state = PeriodicAggregatorState::default();
        let child = self.child.as_ref().map(|c| Box::new(c.default_state()));
        AggregatorState { state, child }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AggFuncF64, AggregationFrequency, Aggregator, DaySelection, PeriodicAggregator, PeriodicAggregatorState,
        TimeFilter,
    };
    use crate::recorders::aggregator::PeriodValue;
    use crate::timestep::PywrDuration;
    use float_cmp::assert_approx_eq;
    use jiff::ToSpan;
    use jiff::civil::date;

    #[test]
    fn test_periodic_aggregator() {
        let agg = PeriodicAggregator {
            frequency: Some(AggregationFrequency::Monthly),
            function: AggFuncF64::Sum,
            time_filter: None,
        };

        let mut state = PeriodicAggregatorState::default();

        let start = date(2023, 1, 30).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert!(agg_value.is_none());

        let start = date(2023, 1, 31).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert!(agg_value.is_none());

        let start = date(2023, 2, 1).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert!(agg_value.is_some());

        let start = date(2023, 2, 2).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert!(agg_value.is_none());
    }

    #[test]
    fn test_nested_aggregator() {
        let model_agg = PeriodicAggregator {
            frequency: None,
            function: AggFuncF64::Max,
            time_filter: None,
        };

        let annual_agg = PeriodicAggregator {
            frequency: Some(AggregationFrequency::Annual),
            function: AggFuncF64::Min,
            time_filter: None,
        };

        // Setup an aggregator to calculate the max of the annual minimum values
        let max_annual_min = Aggregator {
            agg: model_agg,
            child: Some(Box::new(Aggregator {
                agg: annual_agg,
                child: None,
            })),
        };

        let mut state = max_annual_min.default_state();

        let mut date = date(2023, 1, 1).at(0, 0, 0, 0);
        for _i in 0..365 * 3 {
            let value = PeriodValue::new(date, PywrDuration::from_days(1), date.year() as f64);
            let _agg_value = max_annual_min.append_value(&mut state, value);
            date += 1.days();
        }

        let final_value = max_annual_min.finalise(&mut state);

        if let Some(final_value) = final_value {
            assert_approx_eq!(f64, final_value.value, 2025.0);
        } else {
            panic!("Final value is None!")
        }
    }

    /// Daily values from 2021 to 2022, each the number of its month.
    fn daily_month_values() -> Vec<PeriodValue<f64>> {
        let mut values = Vec::new();
        let mut day = date(2021, 1, 1).at(0, 0, 0, 0);
        while day < date(2023, 1, 1).at(0, 0, 0, 0) {
            values.push(PeriodValue::new(day, PywrDuration::from_days(1), day.month() as f64));
            day += 1.days();
        }
        values
    }

    /// Append `values` to `aggregator`, returning every aggregated value and then the final one.
    fn run_aggregator(aggregator: &Aggregator, values: &[PeriodValue<f64>]) -> Vec<PeriodValue<f64>> {
        let mut state = aggregator.default_state();
        let mut agg_values: Vec<_> = values
            .iter()
            .filter_map(|value| aggregator.append_value(&mut state, *value))
            .collect();
        agg_values.extend(aggregator.finalise(&mut state));
        agg_values
    }

    #[test]
    /// An annual count that leaves out the summer months, as v1's
    /// `AnnualCountIndexThresholdRecorder` can.
    fn test_time_filter_annual_count() {
        let aggregator = Aggregator::new(
            Some(AggregationFrequency::Annual),
            AggFuncF64::CountFunc { func: |v| v >= 5.0 },
            None,
        )
        .with_time_filter(TimeFilter::exclude(vec![DaySelection::Months(vec![6, 7, 8])]));

        let agg_values = run_aggregator(&aggregator, &daily_month_values());

        // May and September to December: 31 + 30 + 31 + 30 + 31 days, in each year.
        let counts: Vec<f64> = agg_values.iter().map(|v| v.value).collect();
        assert_eq!(counts, vec![153.0, 153.0]);
        assert_eq!(agg_values[0].start, date(2021, 1, 1).at(0, 0, 0, 0));
        assert_eq!(agg_values[0].end(), date(2022, 1, 1).at(0, 0, 0, 0));
    }

    #[test]
    /// Monthly values of only the summer months: their periods end with their last value, not
    /// with the next value after the gap.
    fn test_time_filter_period_durations() {
        let aggregator = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Mean, None)
            .with_time_filter(TimeFilter::include(vec![DaySelection::Months(vec![6, 7, 8])]));

        let agg_values = run_aggregator(&aggregator, &daily_month_values());

        let means: Vec<f64> = agg_values.iter().map(|v| v.value).collect();
        assert_eq!(means, vec![6.0, 7.0, 8.0, 6.0, 7.0, 8.0]);

        // The August of 2021 ends on 1 September, although the next value is in June 2022.
        assert_eq!(agg_values[2].start, date(2021, 8, 1).at(0, 0, 0, 0));
        assert_eq!(agg_values[2].end(), date(2021, 9, 1).at(0, 0, 0, 0));
    }

    #[test]
    /// A filter on a parent aggregator applies to the aggregated values of its child.
    fn test_time_filter_on_parent() {
        let monthly = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Mean, None);
        let aggregator =
            Aggregator::new(None, AggFuncF64::Max, Some(monthly)).with_time_filter(TimeFilter::include(vec![
                DaySelection::DayOfYearRange { start: 1, end: 120 },
            ]));

        let agg_values = run_aggregator(&aggregator, &daily_month_values());

        // Day 120 is 30 April, so the monthly means of January to April are kept.
        assert_eq!(agg_values.len(), 1);
        assert_approx_eq!(f64, agg_values[0].value, 4.0);
    }

    #[test]
    /// A filter that excludes every value gives no aggregated value.
    fn test_time_filter_excludes_everything() {
        let aggregator = Aggregator::new(Some(AggregationFrequency::Annual), AggFuncF64::Sum, None).with_time_filter(
            TimeFilter::new(vec![DaySelection::Months(vec![6])], vec![DaySelection::Months(vec![6])]),
        );

        assert!(run_aggregator(&aggregator, &daily_month_values()).is_empty());
    }

    #[test]
    fn test_sub_daily_aggregation() {
        let values = vec![
            PeriodValue::new(date(2023, 1, 1).at(0, 0, 0, 0), PywrDuration::from_hours(1), 2.0),
            PeriodValue::new(date(2023, 1, 1).at(1, 0, 0, 0), PywrDuration::from_hours(2), 1.0),
            PeriodValue::new(date(2023, 1, 1).at(3, 0, 0, 0), PywrDuration::from_hours(1), 3.0),
        ];

        let agg_value = AggFuncF64::Mean.calc_period_values(values.as_slice()).unwrap();
        assert_approx_eq!(f64, agg_value, 7.0 / 4.0);

        let agg_value = AggFuncF64::Sum.calc_period_values(values.as_slice()).unwrap();
        let expected = 2.0 + 1.0 + 3.0;
        assert_approx_eq!(f64, agg_value, expected);
    }
}
