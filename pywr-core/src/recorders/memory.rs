use crate::agg_funcs::{AggFuncError, AggFuncF64};
use crate::network::{MetricSetIndex, Network, ResolutionMaps};
use crate::recorders::RecorderSetupContext;
use crate::recorders::aggregator::PeriodValue;
use crate::recorders::{
    LongFmtRecord, MetricSetState, Recorder, RecorderAggregationError, RecorderBuilder, RecorderBuilderError,
    RecorderFinalResult, RecorderFinaliseError, RecorderInternalState, RecorderMeta, RecorderSaveError,
    RecorderSetupError, downcast_internal_state, downcast_internal_state_mut,
};
use crate::scenario::{ScenarioDomain, ScenarioIndex};
use crate::state::State;
use crate::timestep::Timestep;
use log::warn;
use std::collections::HashMap;
use std::ops::Deref;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum AggregationError {
    #[error("Aggregation function not defined.")]
    AggregationFunctionNotDefined,
    #[error("Aggregation function failed.")]
    AggregationFunctionFailed,
    #[error("Aggregation function error.")]
    AggFuncError(#[from] AggFuncError),
    #[error(
        "The scenario groups {groups:?} are not aggregated, so there is no single value. Use the aggregated values of each group instead."
    )]
    ScenarioGroupsNotAggregated { groups: Vec<String> },
    #[error(
        "The metric set gave no values to aggregate. Its aggregator may give none for the period of the run, such as when its time filter excludes all of it."
    )]
    NoValues,
}

/// One step of a per-group scenario aggregation, which aggregates over one scenario group.
#[derive(Clone, Debug)]
pub struct ScenarioGroupAggregation {
    group: String,
    func: AggFuncF64,
}

impl ScenarioGroupAggregation {
    pub fn new(group: &str, func: AggFuncF64) -> Self {
        Self {
            group: group.to_string(),
            func,
        }
    }

    /// The name of the scenario group to aggregate over.
    pub fn group(&self) -> &str {
        &self.group
    }

    pub fn func(&self) -> &AggFuncF64 {
        &self.func
    }
}

/// How the value of each scenario is aggregated, after the metrics and time.
#[derive(Clone, Debug)]
pub enum ScenarioAggregation {
    /// Aggregate the values of every scenario with one function.
    ///
    /// The function is not required if there is only one scenario, whose value is used as it is.
    All(Option<AggFuncF64>),
    /// Aggregate over the named scenario groups, one at a time and in order.
    ///
    /// Each step aggregates over its group, leaving one value for each combination of the
    /// groups not yet aggregated. Groups that no step names are not aggregated, so the result
    /// has one value for each combination of them. Grouping is by each scenario's index in each
    /// group, so this also works for domains of specific combinations, where the groups do not
    /// form a full grid.
    ///
    /// Each step applies its function even to a single value. A step of `Sum`, `Min` or `Max`
    /// for every group gives the same value as [`ScenarioAggregation::All`] with that function.
    /// A step of `Mean` for every group gives the same value only when every combination of the
    /// groups is simulated.
    ByGroup(Vec<ScenarioGroupAggregation>),
}

/// A [`ScenarioAggregation`] with its scenario groups resolved against the model's scenario
/// domain.
#[derive(Clone, Debug)]
enum ResolvedScenarioAggregation {
    All(Option<AggFuncF64>),
    ByGroup {
        /// The names of the scenario groups, in the order of the model's scenario domain.
        group_names: Vec<String>,
        /// The index of each step's group in the scenario domain, with the step's function.
        steps: Vec<(usize, AggFuncF64)>,
    },
}

impl ResolvedScenarioAggregation {
    /// Resolve the groups of `aggregation` against `scenarios`. An unknown or repeated group is
    /// an error.
    fn resolve(aggregation: &ScenarioAggregation, scenarios: &ScenarioDomain) -> Result<Self, RecorderBuilderError> {
        let steps = match aggregation {
            ScenarioAggregation::All(func) => return Ok(Self::All(func.clone())),
            ScenarioAggregation::ByGroup(steps) => steps,
        };

        let mut resolved: Vec<(usize, AggFuncF64)> = Vec::with_capacity(steps.len());

        for step in steps {
            let index =
                scenarios
                    .group_index(&step.group)
                    .map_err(|_| RecorderBuilderError::ScenarioGroupNotFound {
                        group: step.group.clone(),
                    })?;

            if resolved.iter().any(|(i, _)| *i == index) {
                return Err(RecorderBuilderError::DuplicateScenarioGroup {
                    group: step.group.clone(),
                });
            }

            resolved.push((index, step.func.clone()));
        }

        Ok(Self::ByGroup {
            group_names: scenarios.groups().iter().map(|g| g.name().to_string()).collect(),
            steps: resolved,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Aggregation {
    scenario: ScenarioAggregation,
    time: Option<AggFuncF64>,
    metric: Option<AggFuncF64>,
}

impl Aggregation {
    /// An aggregation that aggregates every scenario's value with one function (see
    /// [`ScenarioAggregation::All`]).
    pub fn new(scenario: Option<AggFuncF64>, time: Option<AggFuncF64>, metric: Option<AggFuncF64>) -> Self {
        Self {
            scenario: ScenarioAggregation::All(scenario),
            time,
            metric,
        }
    }

    /// An aggregation that aggregates over the given scenario groups, in order (see
    /// [`ScenarioAggregation::ByGroup`]).
    pub fn new_by_group(
        scenario_groups: Vec<ScenarioGroupAggregation>,
        time: Option<AggFuncF64>,
        metric: Option<AggFuncF64>,
    ) -> Self {
        Self {
            scenario: ScenarioAggregation::ByGroup(scenario_groups),
            time,
            metric,
        }
    }

    pub fn scenario(&self) -> &ScenarioAggregation {
        &self.scenario
    }

    /// Apply the metric aggregation function to the provided data.
    ///
    /// If there is only one value in the data, the aggregation function is not required. If one
    /// is provided, a warning is logged.
    fn apply_metric_func_period_value(
        &self,
        values: &PeriodValue<Vec<f64>>,
    ) -> Result<PeriodValue<f64>, AggregationError> {
        let agg_value = if values.len() == 1 {
            if self.metric.is_some() {
                warn!("Aggregation function defined for metric, but not used.")
            }
            *values.value.first().expect("No values found in time series")
        } else {
            self.metric
                .as_ref()
                .ok_or(AggregationError::AggregationFunctionNotDefined)?
                .calc_iter_f64(&values.value)?
        };

        Ok(PeriodValue::new(values.start, values.duration, agg_value))
    }

    /// Apply the metric aggregation function to the provided data.
    ///
    /// If there is only one value in the data, the aggregation function is not required. If one
    /// is provided, a warning is logged.
    fn apply_metric_func_f64(&self, values: &[f64]) -> Result<f64, AggregationError> {
        let agg_value = if values.len() == 1 {
            if self.metric.is_some() {
                warn!("Aggregation function defined for metric, but not used.")
            }
            *values.first().expect("No values found in time series")
        } else {
            self.metric
                .as_ref()
                .ok_or(AggregationError::AggregationFunctionNotDefined)?
                .calc_iter_f64(values)?
        };

        Ok(agg_value)
    }

    /// Apply a single scenario aggregation function to the provided data.
    ///
    /// If there is only one value in the data, the aggregation function is not required. If one
    /// is provided, a warning is logged.
    fn apply_scenario_func(func: Option<&AggFuncF64>, values: &[f64]) -> Result<f64, AggregationError> {
        let agg_value = if values.len() == 1 {
            if func.is_some() {
                warn!("Aggregation function defined for scenario, but not used.")
            }
            *values.first().expect("No values found in time series")
        } else {
            func.ok_or(AggregationError::AggregationFunctionNotDefined)?
                .calc_iter_f64(values)?
        };

        Ok(agg_value)
    }

    /// Apply the time aggregation function to the provided data.
    ///
    /// If there is only one value in the data, the aggregation function is not required. If one
    /// is provided, a warning is logged.
    fn apply_time_func(&self, values: &[PeriodValue<f64>]) -> Result<f64, AggregationError> {
        let agg_value = if values.len() == 1 {
            if self.time.is_some() {
                warn!("Aggregation function defined for time, but not used.")
            }
            values.first().expect("No values found in time series").value
        } else {
            self.time
                .as_ref()
                .ok_or(AggregationError::AggregationFunctionNotDefined)?
                .calc_period_values(values)
                .ok_or(AggregationError::AggregationFunctionFailed)?
        };

        Ok(agg_value)
    }
}

/// One aggregated value, for one combination of the scenario groups left unaggregated.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupedValue {
    indices: Vec<usize>,
    labels: Vec<String>,
    value: f64,
}

impl GroupedValue {
    /// The scenario's index in each of the unaggregated groups, in the order of
    /// [`GroupedValues::groups`]. These are the indices in the full group, even when only a
    /// subset of the group is simulated.
    pub fn indices(&self) -> &[usize] {
        &self.indices
    }

    /// The scenario's label in each of the unaggregated groups, in the order of
    /// [`GroupedValues::groups`].
    pub fn labels(&self) -> &[String] {
        &self.labels
    }

    pub fn value(&self) -> f64 {
        self.value
    }
}

/// Aggregated values, one for each combination of the scenario groups left unaggregated.
///
/// When every scenario group is aggregated, there are no groups and a single value.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupedValues {
    groups: Vec<String>,
    values: Vec<GroupedValue>,
}

impl GroupedValues {
    /// A single value, with every scenario group aggregated.
    fn single(value: f64) -> Self {
        Self {
            groups: Vec::new(),
            values: vec![GroupedValue {
                indices: Vec::new(),
                labels: Vec::new(),
                value,
            }],
        }
    }

    /// The names of the scenario groups that are not aggregated, in the order of the model's
    /// scenario domain.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }

    /// The values, in the order their first scenario was simulated.
    pub fn values(&self) -> &[GroupedValue] {
        &self.values
    }

    /// The value, if every scenario group is aggregated.
    pub fn single_value(&self) -> Option<f64> {
        match (self.groups.is_empty(), self.values.as_slice()) {
            (true, [value]) => Some(value.value),
            _ => None,
        }
    }
}

/// Internal state for the memory recorder.
///
/// This is a 3D array, where the first dimension is the scenario, the second dimension is the time,
/// and the third dimension is the metric.
struct InternalState {
    data: Vec<Vec<PeriodValue<Vec<f64>>>>,
}

impl InternalState {
    fn new(num_scenarios: usize) -> Self {
        let mut data: Vec<Vec<PeriodValue<Vec<f64>>>> = Vec::with_capacity(num_scenarios);

        for _ in 0..num_scenarios {
            // We can't use `Vec::with_capacity` here because we don't know the number of
            // periods that will be recorded.
            data.push(Vec::new())
        }

        Self { data }
    }
}

/// Final results for the memory recorder.
///
/// This is a 3D array, where the first dimension is the scenario, the second dimension is the time,
/// and the third dimension is the metric.
pub struct MemoryRecorderResult {
    meta: RecorderMeta,
    scenario_indices: Vec<ScenarioIndex>,
    metric_names: Vec<String>,
    metric_attrs: Vec<String>,
    data: Vec<Vec<PeriodValue<Vec<f64>>>>,
    /// The metric and time aggregation. Its scenario aggregation is used as resolved in `scenario`.
    aggregation: Aggregation,
    scenario: ResolvedScenarioAggregation,
    order: AggregationOrder,
}

impl MemoryRecorderResult {
    /// Aggregate the saved data with the given order, leaving any scenario groups that the
    /// aggregation does not aggregate.
    fn aggregate(&self, order: AggregationOrder) -> Result<GroupedValues, AggregationError> {
        // Every scenario has the same periods, so either all or none of them have values.
        if self.data.iter().any(|time_data| time_data.is_empty()) {
            return Err(AggregationError::NoValues);
        }

        let scenario_values = match order {
            AggregationOrder::MetricTimeScenario => self.scenario_values_metric_time()?,
            AggregationOrder::TimeMetricScenario => self.scenario_values_time_metric()?,
        };

        match &self.scenario {
            ResolvedScenarioAggregation::All(func) => Ok(GroupedValues::single(Aggregation::apply_scenario_func(
                func.as_ref(),
                &scenario_values,
            )?)),
            ResolvedScenarioAggregation::ByGroup { group_names, steps } => {
                self.aggregate_by_group(scenario_values, group_names, steps)
            }
        }
    }

    /// Aggregate the value of each scenario over the groups of `steps`, in order. Each step is
    /// the index of its group in `group_names`, with its function.
    ///
    /// See [`ScenarioAggregation::ByGroup`].
    fn aggregate_by_group(
        &self,
        scenario_values: Vec<f64>,
        group_names: &[String],
        steps: &[(usize, AggFuncF64)],
    ) -> Result<GroupedValues, AggregationError> {
        let num_groups = group_names.len();

        // Each row is a scenario's index in every group, with `None` for the groups already
        // aggregated, and its value.
        let mut rows: Vec<(Vec<Option<usize>>, f64)> = self
            .scenario_indices
            .iter()
            .zip(scenario_values)
            .map(|(scenario_index, value)| {
                let key = (0..num_groups)
                    .map(|group| Some(scenario_index.schema_index_for_group(group)))
                    .collect();
                (key, value)
            })
            .collect();

        for &(group, ref func) in steps {
            // Gather the rows that differ only in this group, in the order they first appear.
            let mut keys: Vec<Vec<Option<usize>>> = Vec::new();
            let mut members: Vec<Vec<f64>> = Vec::new();
            let mut positions: HashMap<Vec<Option<usize>>, usize> = HashMap::new();

            for (mut key, value) in rows {
                key[group] = None;
                let position = match positions.get(&key) {
                    Some(&position) => position,
                    None => {
                        positions.insert(key.clone(), keys.len());
                        keys.push(key);
                        members.push(Vec::new());
                        keys.len() - 1
                    }
                };
                members[position].push(value);
            }

            rows = keys
                .into_iter()
                .zip(members)
                .map(|(key, values)| Ok((key, func.calc_iter_f64(&values)?)))
                .collect::<Result<_, AggregationError>>()?;
        }

        // The label of each scenario's index in each group.
        let mut labels: HashMap<(usize, usize), &str> = HashMap::new();
        for scenario_index in &self.scenario_indices {
            for (group, label) in scenario_index.labels().iter().enumerate() {
                labels.insert((group, scenario_index.schema_index_for_group(group)), label);
            }
        }

        let remaining: Vec<usize> = (0..num_groups)
            .filter(|group| !steps.iter().any(|(step_group, _)| step_group == group))
            .collect();

        let values = rows
            .into_iter()
            .map(|(key, value)| {
                let indices: Vec<usize> = remaining.iter().filter_map(|&group| key[group]).collect();
                let labels = remaining
                    .iter()
                    .zip(&indices)
                    .map(|(&group, &index)| {
                        labels
                            .get(&(group, index))
                            .map_or_else(|| index.to_string(), |label| label.to_string())
                    })
                    .collect();

                GroupedValue { indices, labels, value }
            })
            .collect();

        Ok(GroupedValues {
            groups: remaining.iter().map(|&group| group_names[group].clone()).collect(),
            values,
        })
    }

    /// The value of each scenario, aggregating first over the metrics and then over time.
    fn scenario_values_metric_time(&self) -> Result<Vec<f64>, AggregationError> {
        self.data
            .iter()
            .map(|time_data| {
                // Aggregate each metric at each time step;
                // this results in a time series iterator of aggregated values
                let ts: Vec<PeriodValue<f64>> = time_data
                    .iter()
                    .map(|metric_data| self.aggregation.apply_metric_func_period_value(metric_data))
                    .collect::<Result<_, _>>()?;

                self.aggregation.apply_time_func(&ts)
            })
            .collect()
    }

    /// The value of each scenario, aggregating first over time and then over the metrics.
    fn scenario_values_time_metric(&self) -> Result<Vec<f64>, AggregationError> {
        self.data
            .iter()
            .map(|time_data| {
                // We expect the same number of metrics in all the entries
                let num_metrics = time_data.first().expect("No metrics found in time data").len();

                // Aggregate each metric over time first. This requires transposing the saved data.
                let metric_ts: Vec<f64> = (0..num_metrics)
                    // TODO remove the collect allocation; requires `AggregationFunction.calc` to accept an iterator
                    .map(|metric_idx| time_data.iter().map(|t| t.index(metric_idx)).collect())
                    .map(|ts: Vec<PeriodValue<f64>>| self.aggregation.apply_time_func(&ts))
                    .collect::<Result<_, _>>()?;

                // Now aggregate over the metrics
                self.aggregation.apply_metric_func_f64(&metric_ts)
            })
            .collect()
    }

    fn iter_long_fmt_records(&self) -> impl Iterator<Item = LongFmtRecord> {
        self.scenario_indices
            .iter()
            .zip(self.data.iter())
            .flat_map(|(scenario_index, scenario_data)| {
                scenario_data.iter().flat_map(|pv| {
                    pv.value
                        .iter()
                        .zip(self.metric_names.iter())
                        .zip(self.metric_attrs.iter())
                        .map(|((v, name), attr)| LongFmtRecord {
                            time_start: pv.start,
                            time_end: pv.end(),
                            simulation_id: scenario_index.simulation_id(),
                            label: scenario_index.label(),
                            metric_set: self.meta.name.clone(),
                            name: name.clone(),
                            attribute: attr.clone(),
                            value: *v,
                        })
                })
            })
    }
}

impl RecorderFinalResult for MemoryRecorderResult {
    /// Aggregate the saved data to a single value using the provided aggregation functions.
    ///
    /// The metrics and time are aggregated in the recorder's order, and then the scenarios. This
    /// is an error if the scenario aggregation leaves any scenario group unaggregated.
    fn aggregated_value(&self) -> Result<f64, RecorderAggregationError> {
        let values = self.aggregated_values()?;

        values
            .single_value()
            .ok_or_else(|| RecorderAggregationError::AggregationError {
                name: self.meta.name.clone(),
                source: AggregationError::ScenarioGroupsNotAggregated {
                    groups: values.groups().to_vec(),
                },
            })
    }

    /// Aggregate the saved data using the provided aggregation functions, leaving any scenario
    /// groups that the scenario aggregation does not aggregate.
    fn aggregated_values(&self) -> Result<GroupedValues, RecorderAggregationError> {
        self.aggregate(self.order)
            .map_err(|source| RecorderAggregationError::AggregationError {
                name: self.meta.name.clone(),
                source,
            })
    }

    fn iter_long_fmt_records(&self) -> Box<dyn Iterator<Item = LongFmtRecord> + '_> {
        Box::new(self.iter_long_fmt_records())
    }
}

#[derive(Debug, Copy, Clone)]
pub enum AggregationOrder {
    MetricTimeScenario,
    TimeMetricScenario,
}

/// A recorder that saves the metric values to memory.
///
/// This recorder saves data into memory and can be used to provide aggregated data for external
/// analysis. The data is saved in a 3D array, where the first dimension is the scenario, the second
/// dimension is the time, and the third dimension is the metric.
///
/// Users should be aware that this recorder can consume a large amount of memory if the number of
/// scenarios, time steps, and metrics is large.
#[derive(Debug)]
pub struct MemoryRecorder {
    meta: RecorderMeta,
    metric_set_idx: MetricSetIndex,
    /// The metric and time aggregation. Its scenario aggregation is used as resolved in `scenario`.
    aggregation: Aggregation,
    scenario: ResolvedScenarioAggregation,
    order: AggregationOrder,
}

impl Recorder for MemoryRecorder {
    fn meta(&self) -> &RecorderMeta {
        &self.meta
    }

    fn setup(
        &self,
        context: RecorderSetupContext<'_>,
    ) -> Result<Option<Box<dyn RecorderInternalState>>, RecorderSetupError> {
        let metric_set =
            context
                .network
                .get_metric_set(self.metric_set_idx)
                .ok_or(RecorderSetupError::MetricSetIndexNotFound {
                    index: self.metric_set_idx,
                })?;
        // Only the scenarios the metric set saves are kept.
        let data = InternalState::new(metric_set.saved_scenario_count(context.domain.scenarios().len()));

        Ok(Some(Box::new(data)))
    }

    fn save(
        &self,
        _timestep: &Timestep,
        _scenario_indices: &[ScenarioIndex],
        network: &Network,
        _state: &[State],
        metric_set_states: &[Vec<MetricSetState>],
        internal_state: &mut Option<Box<dyn RecorderInternalState>>,
    ) -> Result<(), RecorderSaveError> {
        let internal_state = downcast_internal_state_mut::<InternalState>(internal_state);

        let metric_set =
            network
                .get_metric_set(self.metric_set_idx)
                .ok_or(RecorderSaveError::MetricSetIndexNotFound {
                    index: self.metric_set_idx,
                })?;

        // Iterate through the state of each scenario the metric set saves
        for (ms_scenario_states, scenario_data) in
            metric_set.saved(metric_set_states).zip(internal_state.data.iter_mut())
        {
            let metric_set_state = ms_scenario_states.get(*self.metric_set_idx.deref()).ok_or_else(|| {
                RecorderSaveError::MetricSetIndexNotFound {
                    index: self.metric_set_idx,
                }
            })?;

            for current_values in metric_set_state.current_rows() {
                scenario_data.push(current_values.as_slice().into());
            }
        }

        Ok(())
    }

    fn finalise(
        &self,
        network: &Network,
        scenario_indices: &[ScenarioIndex],
        metric_set_states: &[Vec<MetricSetState>],
        internal_state: Option<Box<dyn RecorderInternalState>>,
    ) -> Result<Option<Box<dyn RecorderFinalResult>>, RecorderFinaliseError> {
        let mut internal_state = downcast_internal_state::<InternalState>(internal_state);

        let metric_set =
            network
                .get_metric_set(self.metric_set_idx)
                .ok_or(RecorderFinaliseError::MetricSetIndexNotFound {
                    index: self.metric_set_idx,
                })?;

        // Iterate through the state of each scenario the metric set saves
        for (ms_scenario_states, scenario_data) in
            metric_set.saved(metric_set_states).zip(internal_state.data.iter_mut())
        {
            let metric_set_state = ms_scenario_states.get(*self.metric_set_idx.deref()).ok_or_else(|| {
                RecorderFinaliseError::MetricSetIndexNotFound {
                    index: self.metric_set_idx,
                }
            })?;

            for current_values in metric_set_state.current_rows() {
                scenario_data.push(current_values.as_slice().into());
            }
        }

        let result = MemoryRecorderResult {
            meta: self.meta.clone(),
            scenario_indices: metric_set.saved(scenario_indices).cloned().collect(),
            metric_names: metric_set.metrics().iter().map(|m| m.name().to_string()).collect(),
            metric_attrs: metric_set.metrics().iter().map(|m| m.attribute().to_string()).collect(),
            data: internal_state.data,
            aggregation: self.aggregation.clone(),
            scenario: self.scenario.clone(),
            order: self.order,
        };

        Ok(Some(Box::new(result)))
    }
}

#[derive(Debug)]
pub struct MemoryRecorderBuilder {
    meta: RecorderMeta,
    metric_set: String,
    aggregation: Aggregation,
    order: AggregationOrder,
}

impl MemoryRecorderBuilder {
    pub fn new(name: &str, metric_set: &str, aggregation: Aggregation, order: AggregationOrder) -> Self {
        Self {
            meta: RecorderMeta::new(name),
            metric_set: metric_set.to_string(),
            aggregation,
            order,
        }
    }
}

impl RecorderBuilder for MemoryRecorderBuilder {
    fn name(&self) -> &str {
        &self.meta.name
    }

    fn build(self: Box<Self>, resolution_maps: &ResolutionMaps) -> Result<Box<dyn Recorder>, RecorderBuilderError> {
        let metric_set_idx = resolution_maps.metric_sets.get(&self.metric_set).ok_or_else(|| {
            RecorderBuilderError::MetricSetNotFound {
                name: self.metric_set.clone(),
            }
        })?;

        let scenario =
            ResolvedScenarioAggregation::resolve(&self.aggregation.scenario, resolution_maps.domain.scenarios())?;

        let r = MemoryRecorder {
            meta: self.meta,
            metric_set_idx: *metric_set_idx,
            aggregation: self.aggregation,
            scenario,
            order: self.order,
        };

        Ok(Box::new(r))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Aggregation, AggregationError, AggregationOrder, GroupedValues, InternalState, MemoryRecorderResult,
        ResolvedScenarioAggregation, ScenarioGroupAggregation,
    };
    use crate::agg_funcs::AggFuncF64;
    use crate::models::{ModelDomain, ModelDomainBuilder};
    use crate::recorders::aggregator::PeriodValue;
    use crate::recorders::{RecorderAggregationError, RecorderFinalResult, RecorderMeta};
    use crate::scenario::{ScenarioDomainBuilder, ScenarioGroupBuilder, ScenarioIndex};
    use crate::test_utils::default_time_domain_builder;
    use float_cmp::assert_approx_eq;
    use rand::{RngExt, SeedableRng};
    use rand_chacha::ChaCha8Rng;
    use rand_distr::Normal;

    #[test]
    fn test_aggregation_orders() {
        let mut scenario_builder = ScenarioDomainBuilder::default();
        scenario_builder.with_group(ScenarioGroupBuilder::new("test-scenario", 2));

        let mut domain_builder = ModelDomainBuilder::new(default_time_domain_builder());
        domain_builder.scenario(scenario_builder);

        let domain = domain_builder.build().unwrap();

        let num_metrics = 3;
        let mut state = InternalState::new(domain.scenarios().len());

        let mut rng = ChaCha8Rng::seed_from_u64(0);
        let dist: Normal<f64> = Normal::new(0.0, 1.0).unwrap();

        // The expected values from this test
        let mut count_non_zero_max = 0.0;
        let mut count_non_zero_by_metric = vec![0.0; num_metrics];

        domain.time().timesteps().iter().for_each(|timestep| {
            state.data.iter_mut().for_each(|scenario_data| {
                let metric_data = (&mut rng).sample_iter(&dist).take(num_metrics).collect::<Vec<f64>>();

                // Compute the expected values
                if metric_data.iter().sum::<f64>() > 0.0 {
                    count_non_zero_max += 1.0;
                }
                // ... and by metric
                metric_data.iter().enumerate().for_each(|(i, v)| {
                    if *v > 0.0 {
                        count_non_zero_by_metric[i] += 1.0;
                    }
                });

                let metric_data = PeriodValue::new(timestep.date, timestep.duration, metric_data);

                scenario_data.push(metric_data);
            });
        });

        let agg = Aggregation::new(
            Some(AggFuncF64::Sum),
            Some(AggFuncF64::CountFunc { func: |v: f64| v > 0.0 }),
            Some(AggFuncF64::Sum),
        );

        let result = MemoryRecorderResult {
            meta: RecorderMeta::new("test"),
            scenario_indices: domain.scenarios().indices().to_vec(),
            metric_names: vec!["m1".to_string(), "m2".to_string(), "m3".to_string()],
            metric_attrs: vec!["a1".to_string(), "a2".to_string(), "a3".to_string()],
            data: state.data,
            scenario: ResolvedScenarioAggregation::resolve(agg.scenario(), domain.scenarios()).unwrap(),
            aggregation: agg,
            order: AggregationOrder::MetricTimeScenario,
        };

        let agg_value = result
            .aggregate(AggregationOrder::MetricTimeScenario)
            .expect("Aggregation failed")
            .single_value()
            .unwrap();
        assert_approx_eq!(f64, agg_value, count_non_zero_max);

        let agg_value = result
            .aggregate(AggregationOrder::TimeMetricScenario)
            .expect("Aggregation failed")
            .single_value()
            .unwrap();
        assert_approx_eq!(f64, agg_value, count_non_zero_by_metric.iter().sum());
    }

    /// A domain of the default time domain and the given scenario groups, optionally with
    /// specific combinations of them.
    fn domain(groups: Vec<ScenarioGroupBuilder>, combinations: Option<Vec<Vec<usize>>>) -> ModelDomain {
        let mut scenario_builder = ScenarioDomainBuilder::default();
        for group in groups {
            scenario_builder.with_group(group);
        }
        if let Some(combinations) = combinations {
            scenario_builder.with_combinations(combinations);
        }

        let mut domain_builder = ModelDomainBuilder::new(default_time_domain_builder());
        domain_builder.scenario(scenario_builder);
        domain_builder.build().unwrap()
    }

    /// A result with one metric and one timestep, where each scenario's value is given by `value`.
    ///
    /// With one metric and one timestep, the metric and time aggregation leave each value as it
    /// is, so only the scenario aggregation is tested.
    fn result(
        domain: &ModelDomain,
        aggregation: Aggregation,
        value: impl Fn(&ScenarioIndex) -> f64,
    ) -> MemoryRecorderResult {
        let timestep = &domain.time().timesteps()[0];
        let scenarios = domain.scenarios();

        MemoryRecorderResult {
            meta: RecorderMeta::new("test"),
            scenario_indices: scenarios.indices().to_vec(),
            metric_names: vec!["m".to_string()],
            metric_attrs: vec!["a".to_string()],
            data: scenarios
                .indices()
                .iter()
                .map(|scenario_index| {
                    vec![PeriodValue::new(
                        timestep.date,
                        timestep.duration,
                        vec![value(scenario_index)],
                    )]
                })
                .collect(),
            scenario: ResolvedScenarioAggregation::resolve(aggregation.scenario(), scenarios).unwrap(),
            aggregation,
            order: AggregationOrder::MetricTimeScenario,
        }
    }

    /// A distinct value for each scenario of groups "a" and "b": `10 * a + b + 1`.
    fn ab_value(scenario_index: &ScenarioIndex) -> f64 {
        (10 * scenario_index.schema_index_for_group(0) + scenario_index.schema_index_for_group(1) + 1) as f64
    }

    fn by_group(steps: &[(&str, AggFuncF64)]) -> Aggregation {
        Aggregation::new_by_group(
            steps
                .iter()
                .map(|(group, func)| ScenarioGroupAggregation::new(group, func.clone()))
                .collect(),
            None,
            None,
        )
    }

    fn single_value(values: GroupedValues) -> f64 {
        values.single_value().expect("Expected a single value")
    }

    #[test]
    /// Test that a step of `Sum`, `Min`, `Max` or `Mean` for every group of a full product gives
    /// the same value as aggregating every scenario with that function.
    fn test_by_group_matches_all_on_full_product() {
        let domain = domain(
            vec![ScenarioGroupBuilder::new("a", 3), ScenarioGroupBuilder::new("b", 2)],
            None,
        );

        for func in [AggFuncF64::Sum, AggFuncF64::Min, AggFuncF64::Max, AggFuncF64::Mean] {
            let all = result(&domain, Aggregation::new(Some(func.clone()), None, None), ab_value);
            let nested = result(&domain, by_group(&[("b", func.clone()), ("a", func.clone())]), ab_value);

            let all = single_value(all.aggregate(AggregationOrder::MetricTimeScenario).unwrap());
            let nested = single_value(nested.aggregate(AggregationOrder::MetricTimeScenario).unwrap());
            assert_approx_eq!(f64, all, nested);
        }
    }

    #[test]
    /// Test that the order of the steps matters for functions that do not commute.
    fn test_by_group_order_matters() {
        let domain = domain(
            vec![ScenarioGroupBuilder::new("a", 3), ScenarioGroupBuilder::new("b", 2)],
            None,
        );

        // The values, by a (rows) and b (columns).
        let table = [[1.0, 9.0], [5.0, 2.0], [3.0, 4.0]];
        let value = |scenario_index: &ScenarioIndex| {
            table[scenario_index.schema_index_for_group(0)][scenario_index.schema_index_for_group(1)]
        };

        // The maximum over "a" is 5 and 9, whose minimum is 5.
        let min_of_max = result(
            &domain,
            by_group(&[("a", AggFuncF64::Max), ("b", AggFuncF64::Min)]),
            value,
        );
        assert_approx_eq!(
            f64,
            single_value(min_of_max.aggregate(AggregationOrder::MetricTimeScenario).unwrap()),
            5.0
        );

        // The minimum over "b" is 1, 2 and 3, whose maximum is 3.
        let max_of_min = result(
            &domain,
            by_group(&[("b", AggFuncF64::Min), ("a", AggFuncF64::Max)]),
            value,
        );
        assert_approx_eq!(
            f64,
            single_value(max_of_min.aggregate(AggregationOrder::MetricTimeScenario).unwrap()),
            3.0
        );
    }

    #[test]
    /// Test that grouping works for a domain of specific combinations, where the mean of the
    /// means differs from the mean of every scenario.
    fn test_by_group_combinations() {
        let domain = domain(
            vec![ScenarioGroupBuilder::new("a", 3), ScenarioGroupBuilder::new("b", 2)],
            Some(vec![vec![0, 0], vec![0, 1], vec![1, 0], vec![2, 1]]),
        );

        // The values are 1 and 2 for a = 0, 11 for a = 1, and 22 for a = 2.
        let nested = result(
            &domain,
            by_group(&[("b", AggFuncF64::Mean), ("a", AggFuncF64::Mean)]),
            ab_value,
        );
        assert_approx_eq!(
            f64,
            single_value(nested.aggregate(AggregationOrder::MetricTimeScenario).unwrap()),
            (1.5 + 11.0 + 22.0) / 3.0
        );

        let all = result(&domain, Aggregation::new(Some(AggFuncF64::Mean), None, None), ab_value);
        assert_approx_eq!(
            f64,
            single_value(all.aggregate(AggregationOrder::MetricTimeScenario).unwrap()),
            (1.0 + 2.0 + 11.0 + 22.0) / 4.0
        );
    }

    #[test]
    /// Test that groups not named by a step are left, with one value for each of their
    /// scenarios, labelled from the domain.
    fn test_by_group_leaves_groups() {
        let mut a = ScenarioGroupBuilder::new("a", 3);
        a.with_labels(&["low", "mid", "high"]);
        let domain = domain(vec![a, ScenarioGroupBuilder::new("b", 2)], None);

        let values = result(&domain, by_group(&[("b", AggFuncF64::Max)]), ab_value)
            .aggregate(AggregationOrder::MetricTimeScenario)
            .unwrap();

        assert_eq!(values.groups(), &["a".to_string()]);
        assert_eq!(values.single_value(), None);

        let indices: Vec<_> = values.values().iter().map(|v| v.indices().to_vec()).collect();
        let labels: Vec<_> = values.values().iter().map(|v| v.labels().to_vec()).collect();
        let maxima: Vec<_> = values.values().iter().map(|v| v.value()).collect();

        assert_eq!(indices, vec![vec![0], vec![1], vec![2]]);
        assert_eq!(
            labels,
            vec![
                vec!["low".to_string()],
                vec!["mid".to_string()],
                vec!["high".to_string()]
            ]
        );
        assert_approx_eq!(&[f64], &maxima, &[2.0, 12.0, 22.0]);

        // With no steps, every scenario has its own value.
        let values = result(&domain, by_group(&[]), ab_value)
            .aggregate(AggregationOrder::MetricTimeScenario)
            .unwrap();
        assert_eq!(values.groups(), &["a".to_string(), "b".to_string()]);
        assert_eq!(values.values().len(), 6);
    }

    #[test]
    /// Test that the indices of a subset group are its indices in the full group.
    fn test_by_group_subset_indices() {
        let mut a = ScenarioGroupBuilder::new("a", 5);
        a.with_subset_indices(vec![1, 3]);
        let domain = domain(vec![a, ScenarioGroupBuilder::new("b", 2)], None);

        let values = result(&domain, by_group(&[("b", AggFuncF64::Sum)]), ab_value)
            .aggregate(AggregationOrder::MetricTimeScenario)
            .unwrap();

        let indices: Vec<_> = values.values().iter().map(|v| v.indices().to_vec()).collect();
        let sums: Vec<_> = values.values().iter().map(|v| v.value()).collect();

        assert_eq!(indices, vec![vec![1], vec![3]]);
        // The values for a = 1 are 11 and 12, and for a = 3 are 31 and 32.
        assert_approx_eq!(&[f64], &sums, &[23.0, 63.0]);
    }

    #[test]
    /// Test that the single aggregated value is an error when groups are left unaggregated.
    fn test_aggregated_value_with_groups_left() {
        let domain = domain(
            vec![ScenarioGroupBuilder::new("a", 3), ScenarioGroupBuilder::new("b", 2)],
            None,
        );

        let partial = result(&domain, by_group(&[("b", AggFuncF64::Max)]), ab_value);
        assert!(matches!(
            partial.aggregated_value(),
            Err(RecorderAggregationError::AggregationError {
                source: AggregationError::ScenarioGroupsNotAggregated { ref groups },
                ..
            }) if groups == &["a".to_string()]
        ));
        assert_eq!(partial.aggregated_values().unwrap().values().len(), 3);

        let full = result(
            &domain,
            by_group(&[("b", AggFuncF64::Max), ("a", AggFuncF64::Sum)]),
            ab_value,
        );
        // The maximum over "b" is 2, 12 and 22, which sum to 36.
        assert_approx_eq!(f64, full.aggregated_value().unwrap(), 36.0);
    }
    /// A simple model with three inflow scenarios, and a memory output of the mean inflow over time
    /// with the given scenario aggregation steps.
    ///
    /// The inflow of scenario `j` at timestep `i` is `1 + i + j`.
    fn simple_model_with_memory_output(
        steps: &[(&str, AggFuncF64)],
    ) -> Result<crate::models::Model, crate::models::ModelBuilderError> {
        use crate::metric::UnresolvedMetricF64;
        use crate::recorders::{MemoryRecorderBuilder, MetricSetBuilder, UnresolvedOutputMetric};
        use crate::test_utils::simple_model;

        let mut model_builder = simple_model(3, None);

        let mut metric_set = MetricSetBuilder::new("inflow");
        let source = pywr_output_metadata::MetricSource::Parameter {
            name: "inflow".to_string(),
            parent: None,
            parameter_type: "Array2".to_string(),
        };
        metric_set.metric(UnresolvedOutputMetric::new(
            source,
            "value",
            UnresolvedMetricF64::new_parameter_before("inflow"),
        ));
        model_builder.network_builder().metric_set(metric_set);

        let aggregation = Aggregation::new_by_group(
            steps
                .iter()
                .map(|(group, func)| ScenarioGroupAggregation::new(group, func.clone()))
                .collect(),
            Some(AggFuncF64::Mean),
            None,
        );
        let recorder = MemoryRecorderBuilder::new(
            "mean-inflow",
            "inflow",
            aggregation,
            AggregationOrder::MetricTimeScenario,
        );
        model_builder.network_builder().recorder(Box::new(recorder));

        model_builder.build()
    }

    #[test]
    /// Test that a scenario group that is not in the domain, or is named twice, is an error when
    /// the model is built.
    fn test_by_group_build_errors() {
        let error = simple_model_with_memory_output(&[("missing", AggFuncF64::Sum)])
            .err()
            .expect("Expected the model build to fail");
        assert!(
            format!("{error:?}").contains("ScenarioGroupNotFound"),
            "Unexpected error: {error:?}"
        );

        let error =
            simple_model_with_memory_output(&[("test-scenario", AggFuncF64::Sum), ("test-scenario", AggFuncF64::Max)])
                .err()
                .expect("Expected the model build to fail");
        assert!(
            format!("{error:?}").contains("DuplicateScenarioGroup"),
            "Unexpected error: {error:?}"
        );
    }

    #[test]
    #[cfg(feature = "clp")]
    /// Test running a model with a memory output that aggregates by scenario group.
    fn test_by_group_run() {
        use crate::solvers::ClpSolverSettings;

        // With no steps, there is one value for each scenario.
        let model = simple_model_with_memory_output(&[]).unwrap();
        let num_timesteps = model.domain().time().timesteps().len() as f64;
        let result = model.run(&ClpSolverSettings::default()).unwrap();
        let values = result
            .network_result
            .get("mean-inflow")
            .unwrap()
            .aggregated_values()
            .unwrap();

        // The mean inflow of scenario `j` over the timesteps is `1 + j + (T - 1) / 2`.
        let mean = |j: f64| 1.0 + j + (num_timesteps - 1.0) / 2.0;
        assert_eq!(values.groups(), &["test-scenario".to_string()]);
        let means: Vec<_> = values.values().iter().map(|v| v.value()).collect();
        assert_approx_eq!(&[f64], &means, &[mean(0.0), mean(1.0), mean(2.0)]);

        // Aggregating over the group gives a single value.
        let model = simple_model_with_memory_output(&[("test-scenario", AggFuncF64::Max)]).unwrap();
        let result = model.run(&ClpSolverSettings::default()).unwrap();
        let value = result
            .network_result
            .get("mean-inflow")
            .unwrap()
            .aggregated_value()
            .unwrap();
        assert_approx_eq!(f64, value, mean(2.0));
    }
}
