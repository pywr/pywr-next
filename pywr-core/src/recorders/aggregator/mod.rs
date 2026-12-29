use crate::agg_funcs::AggFuncF64;
use crate::timestep::PywrDuration;
use jiff::ToSpan;
use jiff::civil::DateTime;
use std::num::NonZeroI64;

mod time_filter;

/// Aggregated values, in order; stored inline for the usual none or one.
pub type AggValues = smallvec::SmallVec<[PeriodValue<f64>; 1]>;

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
    /// The start of the current aggregation period: of the first value received in it, whether
    /// or not a time filter includes that value. `None` before any value is received.
    period_start: Option<DateTime>,
    /// The values of the current period that are aggregated.
    values: Vec<PeriodValue<f64>>,
    /// The end of the last value in `values`. A value a time filter shortens ends after the end
    /// its duration gives (see [`TimeFilter::filter_value`]).
    values_end: Option<DateTime>,
}

impl PeriodicAggregatorState {
    /// Add a value to the current period, which ends at `end`.
    fn push(&mut self, value: PeriodValue<f64>, end: DateTime) {
        self.values.push(value);
        self.values_end = Some(end);
    }

    /// The aggregated value of the values of the current period, which starts with its first
    /// value and ends with the end of its last. `None` if the period has no values, or the
    /// function gives none.
    fn aggregate_period(&self, agg_func: &AggFuncF64) -> Option<PeriodValue<f64>> {
        let start = self.values.first()?.start;
        let end = self.values_end?;
        let agg_value = agg_func.calc_period_values(&self.values)?;
        Some(PeriodValue::new(start, end.duration_since(start).into(), agg_value))
    }

    /// Start a new period with `sub_value`, which lies within one aggregation period, if it is not
    /// in the current period. Returns the aggregated value of the period that ends, if any.
    fn start_period_if_new(
        &mut self,
        sub_value: &PeriodValue<f64>,
        agg_freq: &AggregationFrequency,
        agg_func: &AggFuncF64,
    ) -> Option<PeriodValue<f64>> {
        match self.period_start {
            Some(period_start) if agg_freq.is_date_in_period(&period_start, &sub_value.start) => None,
            Some(_) => {
                // The value is in a different period (assume the next one), so the current one ends.
                let agg_period = self.aggregate_period(agg_func);
                self.values.clear();
                self.values_end = None;
                self.period_start = Some(sub_value.start);
                agg_period
            }
            None => {
                self.period_start = Some(sub_value.start);
                None
            }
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

    /// Append a new value to the aggregator, returning the aggregated values of the periods it
    /// completes, in order.
    ///
    /// The new value should sequentially follow from the previously processed values. A value
    /// that spans several periods, such as one of a time-step longer than the aggregation period,
    /// can complete more than one.
    ///
    /// A period ends when a value of a later period arrives, whether or not the time filter
    /// includes that value. The filter only decides which values are aggregated.
    fn process_value(&self, current_state: &mut PeriodicAggregatorState, value: PeriodValue<f64>) -> AggValues {
        let mut agg_values = AggValues::new();

        let Some(period) = &self.frequency else {
            self.push_included(current_state, value);
            return agg_values;
        };

        // Split the given value into separate values that align with the aggregation period.
        for sub_value in period.split_value_into_periods(value) {
            agg_values.extend(current_state.start_period_if_new(&sub_value, period, &self.function));
            self.push_included(current_state, sub_value);
        }
        agg_values
    }

    /// Add the part of `value` the time filter includes, if any, to the current period: all of
    /// it if there is no filter.
    fn push_included(&self, current_state: &mut PeriodicAggregatorState, value: PeriodValue<f64>) {
        match &self.time_filter {
            Some(filter) => {
                if let Some((included, end)) = filter.filter_value(value) {
                    current_state.push(included, end);
                }
            }
            None => current_state.push(value, value.end()),
        }
    }

    fn calc_aggregation(&self, state: &PeriodicAggregatorState) -> Option<PeriodValue<f64>> {
        state.aggregate_period(&self.function)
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
    /// filter excludes is used once, for the time it covers on included days (see
    /// [`TimeFilter::filter_value`]).
    ///
    /// Periods start and end as they would without the filter: a period ends when a value of a
    /// later period arrives, whether or not the filter includes it. A period that the filter
    /// leaves without values gives no aggregated value. An aggregated value starts with the first
    /// value of its period and ends with the last, so its duration includes any days excluded
    /// between them.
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

    /// Append a new value to the aggregator, returning the aggregated values of the periods it
    /// completes, in order: none, one, or more than one if the value, or the values of the child
    /// aggregator it completes, span more than one period.
    pub fn append_value(&self, state: &mut AggregatorState, value: PeriodValue<f64>) -> AggValues {
        let values = match (&self.child, state.child.as_mut()) {
            (Some(child), Some(child_state)) => child.append_value(child_state, value),
            (None, None) => AggValues::from_iter([value]),
            (None, Some(_)) => panic!("Aggregator state contains a child state when none is expected."),
            (Some(_), None) => panic!("Aggregator state does not contain a child state when one is expected."),
        };

        values
            .into_iter()
            .flat_map(|value| self.agg.process_value(&mut state.state, value))
            .collect()
    }

    /// Compute the final aggregation value from the current state.
    ///
    /// This will also compute the final aggregation value from the child aggregators if any exists.
    /// This includes aggregation calculations over partial or unfinished periods.
    ///
    /// Returns the aggregated values in order: those of the periods that the final values of the
    /// child aggregators complete, and then that of the last period.
    pub fn finalise(&self, state: &mut AggregatorState) -> AggValues {
        let final_child_values = match (&self.child, state.child.as_mut()) {
            (Some(child), Some(child_state)) => child.finalise(child_state),
            (None, None) => AggValues::new(),
            (None, Some(_)) => panic!("Aggregator state contains a child state when none is expected."),
            (Some(_), None) => panic!("Aggregator state does not contain a child state when one is expected."),
        };

        // The final values of the child aggregator can complete periods of this one.
        let mut agg_values: AggValues = final_child_values
            .into_iter()
            .flat_map(|value| self.agg.process_value(&mut state.state, value))
            .collect();

        // Finally, compute the aggregation of the current state
        agg_values.extend(self.agg.calc_aggregation(&state.state));
        agg_values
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
    use std::num::NonZeroI64;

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
        assert!(agg_value.is_empty());

        let start = date(2023, 1, 31).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert!(agg_value.is_empty());

        let start = date(2023, 2, 1).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert_eq!(agg_value.len(), 1);

        let start = date(2023, 2, 2).at(0, 0, 0, 0);
        let agg_value = agg.process_value(&mut state, PeriodValue::new(start, PywrDuration::from_days(1), 1.0));
        assert!(agg_value.is_empty());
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

        let final_values = max_annual_min.finalise(&mut state);

        assert_eq!(final_values.len(), 1);
        assert_approx_eq!(f64, final_values[0].value, 2025.0);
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
        run_aggregator_with_index(aggregator, values)
            .into_iter()
            .map(|(_, value)| value)
            .collect()
    }

    /// Like [`run_aggregator`], with the index in `values` of the value that completed each
    /// aggregated value: `values.len()` for the final one.
    fn run_aggregator_with_index(
        aggregator: &Aggregator,
        values: &[PeriodValue<f64>],
    ) -> Vec<(usize, PeriodValue<f64>)> {
        let mut state = aggregator.default_state();
        let mut agg_values: Vec<_> = values
            .iter()
            .enumerate()
            .flat_map(|(index, value)| {
                aggregator
                    .append_value(&mut state, *value)
                    .into_iter()
                    .map(move |agg| (index, agg))
            })
            .collect();
        agg_values.extend(
            aggregator
                .finalise(&mut state)
                .into_iter()
                .map(|agg| (values.len(), agg)),
        );
        agg_values
    }

    /// Values of `days` days each from the start of 2021 to the end of `last_year`, each the
    /// number of the month it starts in.
    fn month_values(days: i64, last_year: i16) -> Vec<PeriodValue<f64>> {
        let mut values = Vec::new();
        let mut start = date(2021, 1, 1).at(0, 0, 0, 0);
        while start < date(last_year + 1, 1, 1).at(0, 0, 0, 0) {
            values.push(PeriodValue::new(
                start,
                PywrDuration::from_days(days),
                start.month() as f64,
            ));
            start += days.days();
        }
        values
    }

    #[test]
    /// A period ends when time passes it, not when the filter next includes a value: the August
    /// of a filter of the summer months is aggregated with the first value of September.
    fn test_time_filter_period_ends_with_time() {
        let aggregator = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Mean, None)
            .with_time_filter(TimeFilter::include(vec![DaySelection::Months(vec![6, 7, 8])]));

        let values = daily_month_values();
        let agg_values = run_aggregator_with_index(&aggregator, &values);

        let (index, august) = agg_values[2];
        assert_approx_eq!(f64, august.value, 8.0);
        assert_eq!(values[index].start, date(2021, 9, 1).at(0, 0, 0, 0));
    }

    #[test]
    /// With weekly values, a filter that leaves a gap before a week that crosses into the next
    /// month ends the period before the gap when time passes it, so the week completes only one
    /// period.
    fn test_time_filter_gap_before_crossing_week() {
        let aggregator = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Sum, None).with_time_filter(
            TimeFilter::include(vec![DaySelection::MonthDayRange {
                start: (3, 31),
                end: (4, 10),
            }]),
        );

        let agg_values = run_aggregator(&aggregator, &month_values(7, 2030));

        // Only March and April are aggregated. In 2023, the week from 31 March to 6 April is the
        // first included, after the April of 2022.
        assert!(agg_values.iter().all(|v| [3, 4].contains(&v.start.month())));
        let april_2023 = agg_values
            .iter()
            .find(|v| v.start.year() == 2023 && v.start.month() == 4)
            .unwrap();
        assert_eq!(april_2023.start, date(2023, 4, 1).at(0, 0, 0, 0));
        assert_eq!(april_2023.end(), date(2023, 4, 11).at(0, 0, 0, 0));
    }

    #[test]
    /// A value that completes two periods, as one of 40 days can with monthly periods, gives the
    /// aggregated value of each.
    fn test_value_completing_two_periods() {
        let aggregator = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Sum, None);
        let values = month_values(40, 2021);
        let agg_values = run_aggregator_with_index(&aggregator, &values);

        // 1 May to 10 June completes April, and then May.
        let completed: Vec<_> = agg_values
            .iter()
            .filter(|(index, _)| {
                values
                    .get(*index)
                    .is_some_and(|v| v.start == date(2021, 5, 1).at(0, 0, 0, 0))
            })
            .map(|(_, agg)| agg.start)
            .collect();
        assert_eq!(
            completed,
            vec![date(2021, 4, 1).at(0, 0, 0, 0), date(2021, 5, 1).at(0, 0, 0, 0)]
        );

        // Every month of 2021 has a value, and the 40 days from 27 December end in 2022.
        let months: Vec<_> = agg_values.iter().map(|(_, agg)| agg.start.month()).collect();
        assert_eq!(months, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 1, 2]);
    }

    #[test]
    /// The final value of a child aggregator can complete a period of its parent before the
    /// parent's last period; neither is lost. Here, an annual sum of the monthly means of
    /// December, with the filter on either aggregator.
    fn test_finalise_completes_parent_period() {
        let december = || TimeFilter::include(vec![DaySelection::Months(vec![12])]);
        let monthly = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Mean, None);
        let filtered_child = Aggregator::new(
            Some(AggregationFrequency::Annual),
            AggFuncF64::Sum,
            Some(monthly.clone().with_time_filter(december())),
        );
        let filtered_parent = Aggregator::new(Some(AggregationFrequency::Annual), AggFuncF64::Sum, Some(monthly))
            .with_time_filter(december());

        for aggregator in [filtered_child, filtered_parent] {
            let agg_values = run_aggregator(&aggregator, &month_values(1, 2023));
            let years: Vec<_> = agg_values.iter().map(|v| (v.start.year(), v.value)).collect();
            assert_eq!(years, vec![(2021, 12.0), (2022, 12.0), (2023, 12.0)]);
        }
    }

    #[test]
    /// The last period ends with the end of its last value, so a final period of one value has
    /// its duration, and a parent's filter keeps it.
    fn test_final_period_ends_with_last_value() {
        let monthly = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Mean, None);
        let mut values = daily_month_values();
        values.push(PeriodValue::new(
            date(2023, 1, 1).at(0, 0, 0, 0),
            PywrDuration::from_days(1),
            100.0,
        ));

        let agg_values = run_aggregator(&monthly, &values);
        let last = agg_values.last().unwrap();
        assert_eq!(last.start, date(2023, 1, 1).at(0, 0, 0, 0));
        assert_eq!(last.end(), date(2023, 1, 2).at(0, 0, 0, 0));

        let january_max = Aggregator::new(None, AggFuncF64::Max, Some(monthly))
            .with_time_filter(TimeFilter::include(vec![DaySelection::Months(vec![1])]));
        let agg_values = run_aggregator(&january_max, &values);
        assert_eq!(agg_values.len(), 1);
        assert_approx_eq!(f64, agg_values[0].value, 100.0);
    }

    #[test]
    /// A parent aggregator sees no values while its child's filter excludes them, so one child
    /// value after the gap can complete two of its periods. Here, monthly means of weekly means
    /// of 31 March to 10 April, on a daily time-step.
    fn test_nested_filter_gap() {
        let weekly = Aggregator::new(
            Some(AggregationFrequency::Days(NonZeroI64::new(7).unwrap())),
            AggFuncF64::Mean,
            None,
        )
        .with_time_filter(TimeFilter::include(vec![DaySelection::MonthDayRange {
            start: (3, 31),
            end: (4, 10),
        }]));
        let aggregator = Aggregator::new(Some(AggregationFrequency::Monthly), AggFuncF64::Mean, Some(weekly));

        let values: Vec<_> = month_values(1, 2030)
            .into_iter()
            .map(|v| PeriodValue { value: 1.0, ..v })
            .collect();
        let agg_values = run_aggregator(&aggregator, &values);

        // Each year, one March and one April.
        let expected: Vec<_> = (2021..=2030)
            .flat_map(|year| [(year, 3, 1.0), (year, 4, 1.0)])
            .collect();
        let found: Vec<_> = agg_values
            .iter()
            .map(|v| (v.start.year(), v.start.month(), v.value))
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    /// A value split by an excluded day is used once: two weekly values of 1 sum to 2, with or
    /// without a day excluded in the middle of the first.
    fn test_time_filter_split_value_used_once() {
        let values = [
            PeriodValue::new(date(2021, 1, 1).at(0, 0, 0, 0), PywrDuration::from_days(7), 1.0),
            PeriodValue::new(date(2021, 1, 8).at(0, 0, 0, 0), PywrDuration::from_days(7), 1.0),
        ];
        let sum = Aggregator::new(None, AggFuncF64::Sum, None).with_time_filter(TimeFilter::exclude(vec![
            DaySelection::DayOfYearRange { start: 3, end: 3 },
        ]));

        let agg_values = run_aggregator(&sum, &values);
        assert_eq!(agg_values.len(), 1);
        assert_approx_eq!(f64, agg_values[0].value, 2.0);
        assert_eq!(agg_values[0].end(), date(2021, 1, 15).at(0, 0, 0, 0));

        // A mean weights the first by its six included days.
        let values = [
            PeriodValue::new(date(2021, 1, 1).at(0, 0, 0, 0), PywrDuration::from_days(7), 1.0),
            PeriodValue::new(date(2021, 1, 8).at(0, 0, 0, 0), PywrDuration::from_days(7), 2.0),
        ];
        let mean = Aggregator::new(None, AggFuncF64::Mean, None).with_time_filter(TimeFilter::exclude(vec![
            DaySelection::DayOfYearRange { start: 3, end: 3 },
        ]));
        assert_approx_eq!(f64, run_aggregator(&mean, &values)[0].value, (6.0 + 14.0) / 13.0);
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
