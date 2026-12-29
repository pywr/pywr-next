use crate::agg_funcs::AggFunc;
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::metric::Metric;
#[cfg(feature = "core")]
use crate::metric::{EdgeReference, ParameterReferenceBuilder, ParameterReturnValue, VirtualNodeAttrReference};
use crate::model::ScenarioGroupSubset;
#[cfg(feature = "core")]
use crate::network::LoadArgs;
#[cfg(feature = "core")]
use crate::parameters::{Parameter, PythonReturnType};
use crate::validation::MetricSetProblem;
use crate::visit::{Reference, ReferenceMut, VisitReferences};
use pywr_schema_macros::{PywrVisitAll, PywrVisitPaths, PywrVisitReferences, skip_serializing_none};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::num::NonZeroI64;
#[cfg(feature = "core")]
use std::path::Path;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

#[derive(
    serde::Deserialize,
    serde::Serialize,
    Debug,
    Copy,
    Clone,
    JsonSchema,
    PywrVisitPaths,
    PywrVisitReferences,
    Display,
    EnumDiscriminants,
)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(MetricAggFrequencyType))]
pub enum MetricAggFrequency {
    Monthly,
    Annual,
    Days { days: NonZeroI64 },
}

/// An attribute of a single core node, which is one of the nodes a node of the schema builds.
///
/// Flow attributes and bounds belong to input, output and link core nodes, volumes and their
/// bounds to storage core nodes; `Inflow`, `Outflow` and `Cost` to all of them. A core node
/// without the attribute gives no value for it.
#[derive(
    serde::Deserialize, serde::Serialize, Debug, Copy, Clone, JsonSchema, PywrVisitAll, PartialEq, Eq, Display, EnumIter,
)]
pub enum CoreNodeAttribute {
    Inflow,
    Outflow,
    /// The minimum flow constraint.
    MinFlow,
    /// The maximum flow constraint. An unconstrained core node gives the largest float.
    MaxFlow,
    Volume,
    ProportionalVolume,
    /// The minimum volume constraint.
    MinVolume,
    /// The maximum volume constraint.
    MaxVolume,
    /// The cost per unit of flow, or per unit of net increase in volume for a storage, including
    /// the costs of any virtual storage nodes.
    Cost,
}

#[cfg(feature = "core")]
impl From<CoreNodeAttribute> for pywr_core::node::CoreNodeAttribute {
    fn from(value: CoreNodeAttribute) -> Self {
        match value {
            CoreNodeAttribute::Inflow => Self::Inflow,
            CoreNodeAttribute::Outflow => Self::Outflow,
            CoreNodeAttribute::MinFlow => Self::MinFlow,
            CoreNodeAttribute::MaxFlow => Self::MaxFlow,
            CoreNodeAttribute::Volume => Self::Volume,
            CoreNodeAttribute::ProportionalVolume => Self::ProportionalVolume,
            CoreNodeAttribute::MinVolume => Self::MinVolume,
            CoreNodeAttribute::MaxVolume => Self::MaxVolume,
            CoreNodeAttribute::Cost => Self::Cost,
        }
    }
}

/// The attributes of each core node that a node builds.
///
/// This shows the parts of a node that its own attributes combine or leave out, such as the
/// spill of a reservoir or the steps of a piecewise link. Each core node gives a value named by
/// the node's name and its sub-name in brackets: the core node type for its main core node
/// (e.g. `reservoir1[storage]`) and the part's name for the others (e.g. `reservoir1[spill]`).
/// These sub-names come from how a node is built, so they may change between versions.
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct CoreNodesReference {
    /// The name of the node.
    pub node: String,
    /// The attributes to give for each of its core nodes.
    pub attributes: Vec<CoreNodeAttribute>,
}

/// Names a node without reading one of its attributes.
impl VisitReferences for CoreNodesReference {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        visitor(Reference::Node {
            name: &self.node,
            attribute: None,
            metric: None,
        });
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        visitor(ReferenceMut::Node(&mut self.node));
    }
}

#[cfg(feature = "core")]
impl From<MetricAggFrequency> for pywr_core::recorders::AggregationFrequency {
    fn from(value: MetricAggFrequency) -> Self {
        match value {
            MetricAggFrequency::Monthly => pywr_core::recorders::AggregationFrequency::Monthly,
            MetricAggFrequency::Annual => pywr_core::recorders::AggregationFrequency::Annual,
            MetricAggFrequency::Days { days } => pywr_core::recorders::AggregationFrequency::Days(days),
        }
    }
}

/// A set of metrics that can be output from a model run.
///
/// A metric set can optionally have an aggregator, which will apply an aggregation function
/// over the metrics in the set. If an aggregation frequency is provided then the aggregation
/// will be performed over each period implied by that frequency. For example, if the frequency
/// is monthly then the aggregation will be performed over each month in the model run.
///
/// If the metric set has a child aggregator then the aggregation will be performed over the
/// aggregated values of the child aggregator.
///
/// A `time_filter` limits the aggregation to some days, such as the summer months after a warm-up
/// year (see [`TimeFilter`]).
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitPaths, PywrVisitReferences)]
#[serde(deny_unknown_fields)]
pub struct MetricAggregator {
    /// Optional aggregation frequency.
    pub freq: Option<MetricAggFrequency>,
    /// Aggregation function to apply over metric values.
    pub func: AggFunc,
    /// Optional child aggregator.
    pub child: Option<Box<MetricAggregator>>,
    /// Optional filter of the days whose values are aggregated. It applies to the values this
    /// aggregator receives: those of the metrics, or those of its child aggregator.
    pub time_filter: Option<TimeFilter>,
}

impl MetricAggregator {
    /// Every problem with this aggregator and its children. `name` is the path to this
    /// aggregator, such as `aggregator.child`.
    fn problems(&self, name: &str) -> Vec<MetricSetProblem> {
        let mut problems: Vec<MetricSetProblem> = self
            .func
            .validate()
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|problem| MetricSetProblem::InvalidAggFunc {
                aggregator: name.to_string(),
                problem,
            })
            .collect();

        if let Some(time_filter) = &self.time_filter {
            problems.extend(time_filter.problems(name));
        }

        if let Some(child) = &self.child {
            let child_name = format!("{name}.child");
            problems.extend(child.problems(&child_name));
        }

        problems
    }
}

#[cfg(feature = "core")]
impl MetricAggregator {
    fn load(&self, data_path: Option<&Path>) -> Result<pywr_core::recorders::Aggregator, SchemaError> {
        let child = self.child.as_ref().map(|a| a.load(data_path)).transpose()?;

        let aggregator =
            pywr_core::recorders::Aggregator::new(self.freq.map(|p| p.into()), self.func.load(data_path)?, child);

        Ok(match &self.time_filter {
            Some(time_filter) => aggregator.with_time_filter(time_filter.into()),
            None => aggregator,
        })
    }
}

/// A day of every year, as a month and a day of the month.
///
/// 29 February is a day, which comes only in leap years.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct MonthDay {
    /// The month, from 1 (January) to 12 (December).
    pub month: u8,
    /// The day of the month, from 1.
    pub day: u8,
}

impl MonthDay {
    /// Whether this is a day of the year: one of a leap year, so that 29 February is.
    fn is_valid(&self) -> bool {
        match (i8::try_from(self.month), i8::try_from(self.day)) {
            (Ok(month), Ok(day)) => jiff::civil::Date::new(2016, month, day).is_ok(),
            _ => false,
        }
    }
}

#[cfg(feature = "core")]
impl From<MonthDay> for (i8, i8) {
    /// Validation keeps the month and day to those of a date; a value beyond them that reaches
    /// here is no date, and compares after every one.
    fn from(month_day: MonthDay) -> Self {
        (
            i8::try_from(month_day.month).unwrap_or(i8::MAX),
            i8::try_from(month_day.day).unwrap_or(i8::MAX),
        )
    }
}

/// Days, selected by a [`TimeFilter`].
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum TimeFilterPeriod {
    /// The days of the given months, from 1 (January) to 12 (December).
    Months { months: Vec<u8> },
    /// The ordinal days of the year from `start` to `end`, both included, from 1 to 366.
    ///
    /// If `start` is after `end`, the range wraps over the end of the year: a `start` of 335 and
    /// an `end` of 59 selects December, January and February in a year that is not a leap year.
    /// From March, the ordinal of a date in a leap year is one more than in other years.
    DayOfYearRange { start: u16, end: u16 },
    /// The days of every year from `start` to `end`, both included.
    ///
    /// If `start` is after `end`, the range wraps over the end of the year: a `start` of
    /// 1 November and an `end` of 29 February selects November to the end of February. A range
    /// that starts on 29 February starts on 1 March in a year that is not a leap year.
    MonthDayRange { start: MonthDay, end: MonthDay },
    /// The days from `start` to `end`, both included, such as a warm-up period to leave out.
    DateRange {
        start: jiff::civil::Date,
        end: jiff::civil::Date,
    },
}

/// Which days a [`MetricAggregator`] aggregates.
///
/// A value that covers days the filter excludes, such as one of a weekly time-step, is cut to the
/// days it includes. A period of the aggregator that the filter leaves without values, such as a
/// winter month of a filter of the summer months, gives no aggregated value. An aggregated value
/// starts with the first value of its period and ends with the last, so its duration includes any
/// days excluded between them.
///
/// A day is aggregated if it is in any of the `include` periods, or there are none, and in none of
/// the `exclude` periods. For example, this aggregates the summers after a warm-up year:
///
/// ```json
/// {
///   "include": [{"type": "Months", "months": [6, 7, 8]}],
///   "exclude": [{"type": "DateRange", "start": "2000-01-01", "end": "2000-12-31"}]
/// }
/// ```
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct TimeFilter {
    /// The days to aggregate: those in any of these periods. If there are none, every day not
    /// excluded is aggregated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<TimeFilterPeriod>,
    /// The days to leave out: those in any of these periods, whether included or not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<TimeFilterPeriod>,
}

impl TimeFilter {
    /// Every problem with this filter, of the aggregator `aggregator`.
    fn problems(&self, aggregator: &str) -> Vec<MetricSetProblem> {
        let aggregator = || aggregator.to_string();

        if self.include.is_empty() && self.exclude.is_empty() {
            return vec![MetricSetProblem::NoTimeFilterPeriods {
                aggregator: aggregator(),
            }];
        }

        let mut problems = Vec::new();
        for period in self.include.iter().chain(&self.exclude) {
            match period {
                TimeFilterPeriod::Months { months } => {
                    if months.is_empty() {
                        problems.push(MetricSetProblem::NoTimeFilterMonths {
                            aggregator: aggregator(),
                        });
                    }
                    problems.extend(months.iter().filter(|month| !(1..=12).contains(*month)).map(|&month| {
                        MetricSetProblem::InvalidMonth {
                            aggregator: aggregator(),
                            month,
                        }
                    }));
                }
                TimeFilterPeriod::DayOfYearRange { start, end } => {
                    problems.extend(
                        [start, end]
                            .into_iter()
                            .filter(|day| !(1..=366).contains(*day))
                            .map(|&day| MetricSetProblem::InvalidDayOfYear {
                                aggregator: aggregator(),
                                day,
                            }),
                    );
                }
                TimeFilterPeriod::MonthDayRange { start, end } => {
                    problems.extend([start, end].into_iter().filter(|month_day| !month_day.is_valid()).map(
                        |month_day| MetricSetProblem::InvalidMonthDay {
                            aggregator: aggregator(),
                            month: month_day.month,
                            day: month_day.day,
                        },
                    ));
                }
                TimeFilterPeriod::DateRange { start, end } => {
                    if start > end {
                        problems.push(MetricSetProblem::DateRangeEndBeforeStart {
                            aggregator: aggregator(),
                            start: *start,
                            end: *end,
                        });
                    }
                }
            }
        }
        problems
    }
}

#[cfg(feature = "core")]
impl From<&TimeFilterPeriod> for pywr_core::recorders::DaySelection {
    fn from(period: &TimeFilterPeriod) -> Self {
        // Validation keeps months to 1 to 12 and days to 1 to 366; a value beyond them that
        // reaches here selects no days.
        match period {
            TimeFilterPeriod::Months { months } => {
                Self::Months(months.iter().map(|&m| i8::try_from(m).unwrap_or(i8::MAX)).collect())
            }
            TimeFilterPeriod::DayOfYearRange { start, end } => Self::DayOfYearRange {
                start: i16::try_from(*start).unwrap_or(i16::MAX),
                end: i16::try_from(*end).unwrap_or(i16::MAX),
            },
            TimeFilterPeriod::MonthDayRange { start, end } => Self::MonthDayRange {
                start: (*start).into(),
                end: (*end).into(),
            },
            TimeFilterPeriod::DateRange { start, end } => Self::DateRange {
                start: *start,
                end: *end,
            },
        }
    }
}

#[cfg(feature = "core")]
impl From<&TimeFilter> for pywr_core::recorders::TimeFilter {
    fn from(filter: &TimeFilter) -> Self {
        Self::new(
            filter.include.iter().map(Into::into).collect(),
            filter.exclude.iter().map(Into::into).collect(),
        )
    }
}

/// Which attributes a filter adds for each node it selects.
#[derive(
    serde::Deserialize, serde::Serialize, Debug, Copy, Clone, JsonSchema, PywrVisitAll, PartialEq, Eq, Display, EnumIter,
)]
pub enum FilterAttributes {
    /// The node's default attribute.
    Default,
    /// Every attribute the node has, such as its flows, bounds and cost. An attribute that
    /// requires an optional field, such as `MaxFlow` requiring `max_flow`, is only added when that
    /// field is set.
    All,
}

/// Filters that allow multiple metrics to be added to a metric set.
///
/// The filters allow metrics for all nodes, virtual nodes, parameters and/or edges in a model to
/// be added to a metric set. The node filters add either the default attribute or every attribute
/// of each node (see [`FilterAttributes`]). A parameter adds each value it calculates, before
/// and/or after.
///
/// For example, `{"all_nodes": "All", "all_virtual_nodes": "Default"}` adds every attribute of
/// every node and the default attribute of every virtual node.
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, Default, PywrVisitPaths, PywrVisitReferences)]
#[serde(deny_unknown_fields)]
pub struct MetricSetFilters {
    /// The attributes to add for every node, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_nodes: Option<FilterAttributes>,
    /// The attributes to add for every virtual node, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_virtual_nodes: Option<FilterAttributes>,
    #[serde(default)]
    pub all_parameters: bool,
    #[serde(default)]
    pub all_edges: bool,
    /// The attributes to give for every core node of every node. See [`CoreNodesReference`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_core_nodes: Vec<CoreNodeAttribute>,
}

#[cfg(feature = "core")]
impl MetricSetFilters {
    fn create_metrics(&self, args: &LoadArgs) -> Vec<Metric> {
        use crate::metric::NodeAttrReference;

        let mut metrics = vec![];

        if let Some(selection) = self.all_nodes {
            for node in args.schema.nodes.iter() {
                let attributes = match selection {
                    FilterAttributes::Default => vec![None],
                    FilterAttributes::All => node.attributes().into_iter().map(Some).collect(),
                };
                for attribute in attributes {
                    metrics.push(Metric::Node(NodeAttrReference::new(node.name().to_string(), attribute)));
                }
            }
        }

        if let Some(selection) = self.all_virtual_nodes
            && let Some(virtual_nodes) = args.schema.virtual_nodes.as_ref()
        {
            for node in virtual_nodes.iter() {
                let attributes = match selection {
                    FilterAttributes::Default => vec![None],
                    FilterAttributes::All => node.attributes().into_iter().map(Some).collect(),
                };
                for attribute in attributes {
                    metrics.push(Metric::VirtualNode(VirtualNodeAttrReference::new(
                        node.name().to_string(),
                        attribute,
                    )));
                }
            }
        }

        if self.all_parameters
            && let Some(parameters) = args.schema.parameters.as_ref()
        {
            for parameter in parameters.iter() {
                // Skip Python parameters that return multiple values as the type or keys of these values is not
                // known at this point.
                if let Parameter::Python(param) = parameter
                    && matches!(param.return_type, PythonReturnType::Dict)
                {
                    continue;
                }

                // Which phases a parameter calculates is only known once it is built (e.g.
                // from a Python class's methods), so ask for both.
                for return_value in [ParameterReturnValue::Before, ParameterReturnValue::After] {
                    let mut p_ref_builder = ParameterReferenceBuilder::new(parameter.name());
                    p_ref_builder.return_value(return_value);
                    metrics.push(Metric::Parameter(p_ref_builder.build()));
                }
            }
        }

        if self.all_edges {
            for edge in args.schema.edges.iter() {
                metrics.push(Metric::Edge(EdgeReference { edge: edge.clone() }));
            }
        }

        metrics
    }
}

/// The scenarios of one scenario group that a metric set saves.
///
/// The `subset` chooses scenarios of the group as defined in the model's scenario domain: by
/// slice, index or label, in the same way as a scenario group's own subset.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MetricSetScenarios {
    /// The name of the scenario group.
    pub group: String,
    pub subset: ScenarioGroupSubset,
}

impl crate::visit::VisitPaths for MetricSetScenarios {}

impl VisitReferences for MetricSetScenarios {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        visitor(Reference::ScenarioGroup(&self.group));
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        visitor(ReferenceMut::ScenarioGroup(&mut self.group));
    }
}

#[cfg(feature = "core")]
impl From<&MetricSetScenarios> for pywr_core::scenario::ScenarioGroupSelection {
    fn from(value: &MetricSetScenarios) -> Self {
        match &value.subset {
            ScenarioGroupSubset::Slice(slice) => Self::Slice {
                start: slice.start,
                end: slice.end,
            },
            ScenarioGroupSubset::Indices(indices) => Self::Indices(indices.indices.clone()),
            ScenarioGroupSubset::Labels(labels) => Self::Labels(labels.labels.clone()),
        }
    }
}

/// A set of metrics that can be output from a model run.
///
/// A metric set can optionally have an aggregator, which will apply an aggregation function
/// over metrics set. If the aggregator has a defined frequency then the aggregation will result
/// in multiple values (i.e. per each period implied by the frequency).
///
/// Metrics added by the filters will be appended to any metrics specified for the metric attribute,
/// if they are not a duplication.
///
/// By default the metric set saves every simulated scenario. `scenarios` restricts it to some of
/// them, by filtering one or more scenario groups (see [`MetricSetScenarios`]); every output of
/// the metric set then has only those scenarios. A scenario is saved if it is chosen in each
/// group that is filtered. Choosing a scenario that is not simulated, for example because the
/// scenario group itself runs a subset, logs a warning; choosing none of the simulated scenarios
/// is an error.
#[skip_serializing_none]
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitPaths, PywrVisitReferences)]
#[serde(deny_unknown_fields)]
pub struct MetricSet {
    pub meta: NamedMeta,
    pub metrics: Option<Vec<Metric>>,
    /// The attributes of each core node of nodes, given after `metrics`.
    pub core_nodes: Option<Vec<CoreNodesReference>>,
    pub aggregator: Option<MetricAggregator>,
    #[serde(default)]
    pub filters: MetricSetFilters,
    /// Save only the scenarios chosen in each of these scenario groups. Every simulated scenario
    /// is saved if this is not given.
    pub scenarios: Option<Vec<MetricSetScenarios>>,
}

impl MetricSet {
    pub fn name(&self) -> &str {
        &self.meta.name
    }

    pub fn meta(&self) -> &NamedMeta {
        &self.meta
    }

    pub fn meta_mut(&mut self) -> &mut NamedMeta {
        &mut self.meta
    }

    /// Check the set's own fields and return every problem found. Whether it would be empty is
    /// not checked, since that depends on the network its filters read.
    pub fn validate(&self) -> Result<(), Vec<MetricSetProblem>> {
        let mut problems: Vec<MetricSetProblem> = self
            .metrics
            .iter()
            .flatten()
            .enumerate()
            .filter(|(_, metric)| matches!(metric, Metric::Literal { .. }))
            .map(|(index, _)| MetricSetProblem::Literal { index })
            .collect();

        // Each scenario group may be filtered once; a repeated group is named once.
        let mut seen: Vec<&str> = Vec::new();
        let mut repeated: Vec<&str> = Vec::new();
        for group in self.scenarios.iter().flatten().map(|s| s.group.as_str()) {
            if !seen.contains(&group) {
                seen.push(group);
            } else if !repeated.contains(&group) {
                repeated.push(group);
                problems.push(MetricSetProblem::DuplicateScenarioGroup {
                    group: group.to_string(),
                });
            }
        }

        problems.extend(
            self.aggregator
                .iter()
                .flat_map(|aggregator| aggregator.problems("aggregator")),
        );

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }

    #[cfg(feature = "core")]
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
    ) -> Result<(), SchemaError> {
        // Create metrics from filters and load them as output metrics
        let metrics_from_filters = self
            .filters
            .create_metrics(args)
            .iter()
            .map(|m| m.load_as_output(network, args, None))
            .collect::<Result<Vec<_>, _>>()?;

        let named_metrics = self
            .metrics
            .iter()
            .flatten()
            .map(|m| m.load_as_output(network, args, None))
            .collect::<Result<Vec<_>, _>>()?;

        let metrics_from_filters: Vec<_> = metrics_from_filters
            .into_iter()
            .filter(|m| !named_metrics.contains(m))
            .collect();

        // Every node's core nodes from the filter, after any named explicitly. A node named more
        // than once, or an attribute given more than once, is output once.
        let mut core_nodes: Vec<(&str, Vec<pywr_core::node::CoreNodeAttribute>)> = Vec::new();
        for r in self.core_nodes.iter().flatten() {
            let index = match core_nodes.iter().position(|(name, _)| *name == r.node) {
                Some(index) => index,
                None => {
                    core_nodes.push((r.node.as_str(), Vec::new()));
                    core_nodes.len() - 1
                }
            };
            let attributes = &mut core_nodes[index].1;
            for &attribute in &r.attributes {
                let attribute = attribute.into();
                if !attributes.contains(&attribute) {
                    attributes.push(attribute);
                }
            }
        }

        if !self.filters.all_core_nodes.is_empty() {
            let mut attributes: Vec<pywr_core::node::CoreNodeAttribute> = Vec::new();
            for &attribute in &self.filters.all_core_nodes {
                let attribute = attribute.into();
                if !attributes.contains(&attribute) {
                    attributes.push(attribute);
                }
            }
            for node in args.schema.nodes.iter().filter(|node| !node.is_placeholder()) {
                if !core_nodes.iter().any(|(name, _)| *name == node.name()) {
                    core_nodes.push((node.name(), attributes.clone()));
                }
            }
        }

        for (name, _) in &core_nodes {
            if args.schema.get_node_by_name(name).is_none() {
                return Err(SchemaError::NodeNotFound { name: name.to_string() });
            }
        }

        if named_metrics.is_empty() && metrics_from_filters.is_empty() && core_nodes.is_empty() {
            return Err(SchemaError::EmptyMetricSet(self.name().to_string()));
        }

        let mut metric_set = pywr_core::recorders::MetricSetBuilder::new(self.name());

        if let Some(aggregator) = &self.aggregator {
            metric_set.aggregator(aggregator.load(args.data_path)?);
        }

        if let Some(scenarios) = &self.scenarios {
            let filter = scenarios
                .iter()
                .fold(pywr_core::scenario::ScenarioFilter::new(), |filter, s| {
                    filter.group(&s.group, s.into())
                });
            metric_set.scenarios(filter);
        }

        for m in named_metrics {
            metric_set.metric(m);
        }

        // A filter's metric may ask for a phase its parameter does not calculate.
        for m in metrics_from_filters {
            metric_set.metric_if_calculated(m);
        }

        for (name, attributes) in core_nodes {
            metric_set.node_family(name, &attributes);
        }

        network.metric_set(metric_set);

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::MetricSet;
    use crate::validation::MetricSetProblem::{
        DateRangeEndBeforeStart, DuplicateScenarioGroup, InvalidAggFunc, InvalidDayOfYear, InvalidMonth,
        InvalidMonthDay, Literal, NoTimeFilterMonths, NoTimeFilterPeriods,
    };
    use crate::validation::ParameterProblem;
    use crate::validation::ParameterProblem::{NegativeTolerance, PercentileOutOfRange};
    #[cfg(feature = "core")]
    use crate::{FileSystem, ModelSchema};
    #[cfg(feature = "core")]
    use float_cmp::assert_approx_eq;
    #[cfg(feature = "core")]
    use pywr_core::solvers::ClpSolverSettings;
    use serde_json::json;
    #[cfg(feature = "core")]
    use std::str::FromStr;

    #[test]
    #[cfg(feature = "core")]
    /// Test running a model with metric sets whose aggregators filter the days of the year.
    ///
    /// The demand is the number of the month, 1 to 12, every day of 2021, and is always met.
    fn test_time_filter_run() {
        let data = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/time-filter1.json")).unwrap();
        let schema = ModelSchema::from_str(&data).unwrap();
        assert!(schema.validate().is_ok());

        let model = schema
            .create_model_builder(&FileSystem, None, None)
            .unwrap()
            .build()
            .unwrap();
        let result = model.run(&ClpSolverSettings::default()).unwrap();
        let value = |name: &str| {
            result
                .network_result
                .get(name)
                .expect("Output not found")
                .aggregated_value()
                .unwrap()
        };

        // June, July and August, weighted by their days.
        assert_approx_eq!(f64, value("summer-mean"), (30.0 * 6.0 + 31.0 * 7.0 + 31.0 * 8.0) / 92.0);
        // Days 335 to 31: December and January.
        assert_approx_eq!(f64, value("winter-mean"), 6.5);
        // Every day of the year but the 92 of the summer.
        assert_approx_eq!(f64, value("annual-count-not-summer"), 273.0);
        // 15 June to 15 September: 16, 31, 31 and 15 days of months 6 to 9.
        assert_approx_eq!(
            f64,
            value("mid-summer-mean"),
            (16.0 * 6.0 + 31.0 * 7.0 + 31.0 * 8.0 + 15.0 * 9.0) / 93.0
        );
        // January to March left out, so April is the lowest.
        assert_approx_eq!(f64, value("min-after-warm-up"), 4.0);
        // The summer months, but not those before July: July and August.
        assert_approx_eq!(f64, value("summer-mean-after-warm-up"), 7.5);
    }

    /// The run of `time-filter1.json` with `edit` applied to its JSON.
    #[cfg(feature = "core")]
    fn run_time_filter1(edit: impl FnOnce(&mut serde_json::Value)) -> pywr_core::models::ModelResult {
        let data = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/time-filter1.json")).unwrap();
        let mut data: serde_json::Value = serde_json::from_str(&data).unwrap();
        edit(&mut data);
        let schema: ModelSchema = serde_json::from_value(data).unwrap();

        let model = schema
            .create_model_builder(&FileSystem, None, None)
            .unwrap()
            .build()
            .unwrap();
        let Ok(result) = model.run(&ClpSolverSettings::default()) else {
            panic!("The run failed.");
        };
        result
    }

    #[test]
    #[cfg(feature = "core")]
    /// A time-step longer than the aggregation period gives a value of each period: here, of each
    /// month that a 40-day time-step of 2021 covers.
    fn test_time_step_longer_than_aggregation_period() {
        let result = run_time_filter1(|data| {
            data["time"]["timestep"] = json!({ "type": "Days", "days": 40 });
            data["network"]["metric_sets"][0]["aggregator"] =
                json!({ "freq": { "type": "Monthly" }, "func": { "type": "Sum" } });
        });

        let starts: Vec<_> = result
            .network_result
            .get("summer-mean")
            .expect("Output not found")
            .iter_long_fmt_records()
            .map(|record| (record.time_start.year(), record.time_start.month()))
            .collect();
        // The last time-step, from 27 December, ends in February 2022.
        let expected: Vec<_> = (1..=12)
            .map(|month| (2021, month))
            .chain([(2022, 1), (2022, 2)])
            .collect();
        assert_eq!(starts, expected);
    }

    #[test]
    #[cfg(feature = "core")]
    /// A memory output of a metric set whose time filter excludes the whole run has no values to
    /// aggregate, which is an error in either order of aggregation.
    fn test_time_filter_excludes_run() {
        for order in ["MetricTimeScenario", "TimeMetricScenario"] {
            let result = run_time_filter1(|data| {
                data["time"]["end"] = json!("2021-03-31");
                data["network"]["outputs"][0]["aggregation"] = json!({ "time": { "type": "Sum" } });
                data["network"]["outputs"][0]["order"] = json!(order);
            });

            let error = result
                .network_result
                .get("summer-mean")
                .expect("Output not found")
                .aggregated_value()
                .unwrap_err();
            let message = format!(
                "{error} {}",
                std::error::Error::source(&error).map_or(String::new(), |e| e.to_string())
            );
            assert!(message.contains("no values to aggregate"), "{order}: {message}");
        }
    }

    /// [`MetricSet::validate`] should report each problem of the aggregators' time filters and
    /// functions, naming the aggregator.
    #[test]
    fn test_validate_aggregator() {
        let metric_set = |aggregator: serde_json::Value| -> MetricSet {
            serde_json::from_value(json!({
                "meta": { "name": "outputs" },
                "metrics": [{ "type": "Node", "name": "supply" }],
                "aggregator": aggregator
            }))
            .unwrap()
        };
        let aggregator = |name: &str| name.to_string();

        let valid = metric_set(json!({
            "func": { "type": "Sum" },
            "time_filter": { "exclude": [
                { "type": "Months", "months": [1, 12] },
                { "type": "DayOfYearRange", "start": 366, "end": 1 },
                { "type": "MonthDayRange", "start": { "month": 11, "day": 1 }, "end": { "month": 2, "day": 29 } },
                { "type": "DateRange", "start": "2000-01-01", "end": "2000-01-01" }
            ]}
        }));
        assert_eq!(valid.validate(), Ok(()));

        let invalid = metric_set(json!({
            "func": { "type": "Sum" },
            "time_filter": { "include": [
                { "type": "Months", "months": [0, 6, 13] },
                { "type": "Months", "months": [] },
                { "type": "DayOfYearRange", "start": 0, "end": 367 },
                { "type": "MonthDayRange", "start": { "month": 4, "day": 31 }, "end": { "month": 13, "day": 1 } },
                { "type": "DateRange", "start": "2001-01-01", "end": "2000-12-31" }
            ]},
            "child": {
                "func": { "type": "AnyNonZero", "tolerance": -1.0 },
                "time_filter": {}
            }
        }));
        assert_eq!(
            invalid.validate(),
            Err(vec![
                InvalidMonth {
                    aggregator: aggregator("aggregator"),
                    month: 0
                },
                InvalidMonth {
                    aggregator: aggregator("aggregator"),
                    month: 13
                },
                NoTimeFilterMonths {
                    aggregator: aggregator("aggregator")
                },
                InvalidDayOfYear {
                    aggregator: aggregator("aggregator"),
                    day: 0
                },
                InvalidDayOfYear {
                    aggregator: aggregator("aggregator"),
                    day: 367
                },
                InvalidMonthDay {
                    aggregator: aggregator("aggregator"),
                    month: 4,
                    day: 31
                },
                InvalidMonthDay {
                    aggregator: aggregator("aggregator"),
                    month: 13,
                    day: 1
                },
                DateRangeEndBeforeStart {
                    aggregator: aggregator("aggregator"),
                    start: jiff::civil::date(2001, 1, 1),
                    end: jiff::civil::date(2000, 12, 31)
                },
                InvalidAggFunc {
                    aggregator: aggregator("aggregator.child"),
                    problem: ParameterProblem::NegativeTolerance
                },
                NoTimeFilterPeriods {
                    aggregator: aggregator("aggregator.child")
                },
            ])
        );
    }

    /// [`MetricSet::validate`] should refuse each literal in `metrics`, by its index.
    #[test]
    fn test_validate_refuses_each_literal() {
        let metric_set = |metrics: serde_json::Value| -> MetricSet {
            serde_json::from_value(json!({ "meta": { "name": "outputs" }, "metrics": metrics })).unwrap()
        };
        let literal = json!({ "type": "Literal", "value": 1.0 });
        let node = json!({ "type": "Node", "name": "supply" });

        assert_eq!(
            metric_set(json!([node, literal, node, literal])).validate(),
            Err(vec![Literal { index: 1 }, Literal { index: 3 }])
        );
        assert_eq!(metric_set(json!([node])).validate(), Ok(()));
    }

    /// [`MetricSet::validate`] should refuse a scenario group filtered more than once, naming it
    /// once.
    #[test]
    fn test_validate_refuses_repeated_scenario_group() {
        let filter = |group: &str| json!({ "group": group, "subset": { "type": "Indices", "indices": [0] } });
        let metric_set: MetricSet = serde_json::from_value(json!({
            "meta": { "name": "outputs" },
            "metrics": [{ "type": "Node", "name": "supply" }],
            "scenarios": [filter("a"), filter("b"), filter("a"), filter("a")]
        }))
        .unwrap();
        assert_eq!(
            metric_set.validate(),
            Err(vec![DuplicateScenarioGroup { group: "a".to_string() }])
        );
    }

    /// The demand is 10 or 20 for the "dry" and "wet" climates, plus 1, 2 or 3 for the replicates,
    /// of which only the first two are simulated. The metric set saves the replicates at indices 1
    /// and 2, so only the scenarios with the second replicate (demand 12 and 22) are output; the
    /// third is not simulated.
    #[cfg(feature = "core")]
    const SCENARIO_SUBSET_MODEL: &str = r#"
    {
      "metadata": { "title": "Metric set scenarios", "minimum_version": "0.1" },
      "scenarios": {
        "groups": [
          { "name": "climate", "size": 2, "labels": ["dry", "wet"] },
          { "name": "replicate", "size": 3, "subset": { "type": "Indices", "indices": [0, 1] } }
        ]
      },
      "time": { "start": "2015-01-01", "end": "2015-01-05", "timestep": { "type": "Days", "days": 1 } },
      "network": {
        "nodes": [
          { "meta": { "name": "supply" }, "type": "Input", "max_flow": { "type": "Literal", "value": 100.0 } },
          { "meta": { "name": "demand" }, "type": "Output", "max_flow": { "type": "Parameter", "name": "demand" }, "cost": { "type": "Literal", "value": -10.0 } }
        ],
        "edges": [{ "from_node": "supply", "to_node": "demand" }],
        "parameters": [
          { "meta": { "name": "climate-demand" }, "type": "ConstantScenario", "scenario_group": "climate", "values": { "type": "Literal", "values": [10.0, 20.0] } },
          { "meta": { "name": "replicate-demand" }, "type": "ConstantScenario", "scenario_group": "replicate", "values": { "type": "Literal", "values": [1.0, 2.0, 3.0] } },
          { "meta": { "name": "demand" }, "type": "Aggregated", "agg_func": { "type": "Sum" }, "phase": "Before", "metrics": [{ "type": "Parameter", "name": "climate-demand" }, { "type": "Parameter", "name": "replicate-demand" }] }
        ],
        "metric_sets": [{
          "meta": { "name": "nodes" },
          "metrics": [{ "type": "Node", "name": "demand" }],
          "scenarios": [{ "group": "replicate", "subset": { "type": "Indices", "indices": [1, 2] } }]
        }],
        "outputs": [
          { "meta": { "name": "arrow" }, "type": "ArrowStream", "filename": "outputs.arrow", "metric_set": "nodes", "batch_size": 2 },
          { "meta": { "name": "parquet" }, "type": "Parquet", "filename": "outputs.parquet", "metric_set": "nodes", "batch_size": 2 },
          { "meta": { "name": "long" }, "type": "CSV", "format": "Long", "filename": "long.csv", "metric_set": "nodes" },
          { "meta": { "name": "wide" }, "type": "CSV", "format": "Wide", "filename": "wide.csv", "metric_set": "nodes" },
          { "meta": { "name": "total" }, "type": "Memory", "metric_set": "nodes", "aggregation": { "time": { "type": "Mean" }, "scenario": { "type": "All", "func": { "type": "Sum" } } } }
        ]
      }
    }
    "#;

    /// Every output of a metric set with `scenarios` has only the scenarios it saves.
    #[test]
    #[cfg(feature = "core")]
    fn test_scenarios_restrict_every_output() {
        use arrow::array::AsArray;
        use arrow::datatypes::Float64Type;
        use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
        use pywr_output_metadata::{SCENARIOS_KEY, ScenarioMetadata};

        let mut model_str = SCENARIO_SUBSET_MODEL.to_string();
        if cfg!(feature = "hdf5") {
            model_str = model_str.replace(
                r#"{ "meta": { "name": "arrow" }"#,
                r#"{ "meta": { "name": "hdf" }, "type": "HDF5", "filename": "outputs.h5", "metric_set": "nodes" },
          { "meta": { "name": "arrow" }"#,
            );
        }
        let schema = ModelSchema::from_str(&model_str).unwrap();
        assert!(schema.validate().is_ok());

        let output_directory = tempfile::TempDir::new().unwrap();
        let model = schema
            .create_model_builder(&FileSystem, None, Some(output_directory.path()))
            .unwrap()
            .build()
            .unwrap();
        let result = model.run(&ClpSolverSettings::default()).unwrap();
        let path = |name: &str| output_directory.path().join(name);

        // The memory output sums the two saved scenarios.
        let total = result.network_result.get("total").unwrap().aggregated_value().unwrap();
        float_cmp::assert_approx_eq!(f64, total, 34.0);

        // The Arrow stream and Parquet file have a value for each saved scenario, which they describe.
        let check_arrow_schema = |schema: &arrow::datatypes::Schema| {
            let scenarios: Vec<ScenarioMetadata> = serde_json::from_str(&schema.metadata()[SCENARIOS_KEY]).unwrap();
            let ids: Vec<_> = scenarios.iter().map(|s| s.simulation_id).collect();
            assert_eq!(ids, [1, 3]);
            let labels: Vec<_> = scenarios.iter().map(|s| s.scenario_labels.join("-")).collect();
            assert_eq!(labels, ["dry-1", "wet-1"]);
        };
        let check_values = |batch: &arrow::record_batch::RecordBatch| {
            let values = batch.column(2).as_fixed_size_list();
            assert_eq!(values.value_length(), 2);
            for row in 0..batch.num_rows() {
                assert_eq!(values.value(row).as_primitive::<Float64Type>().values(), &[12.0, 22.0]);
            }
        };
        let stream =
            arrow::ipc::reader::StreamReader::try_new(std::fs::File::open(path("outputs.arrow")).unwrap(), None)
                .unwrap();
        check_arrow_schema(&stream.schema());
        for batch in stream {
            check_values(&batch.unwrap());
        }
        let builder =
            ParquetRecordBatchReaderBuilder::try_new(std::fs::File::open(path("outputs.parquet")).unwrap()).unwrap();
        check_arrow_schema(builder.schema());
        for batch in builder.build().unwrap() {
            check_values(&batch.unwrap());
        }

        // The long CSV has a row for each saved scenario at each of the five timesteps.
        let long = std::fs::read_to_string(path("long.csv")).unwrap();
        let rows: Vec<Vec<&str>> = long.lines().skip(1).map(|line| line.split(',').collect()).collect();
        assert_eq!(rows.len(), 10);
        for row in &rows {
            // simulation_id, label and value
            assert!(
                [["1", "dry-1", "12.0"], ["3", "wet-1", "22.0"]].contains(&[row[2], row[3], row[7]]),
                "{row:?}"
            );
        }

        // The wide CSV has a column for each saved scenario.
        let wide = std::fs::read_to_string(path("wide.csv")).unwrap();
        let lines: Vec<&str> = wide.lines().collect();
        assert_eq!(lines[2], "simulation_id,1,3");
        assert_eq!(lines[3], "label,dry-1,wet-1");
        assert_eq!(lines[4], "2015-01-01T00:00:00,12.00,22.00");

        #[cfg(feature = "hdf5")]
        {
            let file = hdf5_metno::File::open(path("outputs.h5")).unwrap();
            let values: ndarray::Array2<f64> = file.dataset("demand/Inflow").unwrap().read_2d().unwrap();
            assert_eq!(values.shape(), &[5, 2]);
            assert!(values.rows().into_iter().all(|row| row.to_vec() == [12.0, 22.0]));
            assert_eq!(file.dataset("scenarios/indices").unwrap().shape(), [2]);
        }
    }

    /// A filter that does not fit the scenario domain, or that keeps none of the simulated
    /// scenarios, fails the build.
    #[test]
    #[cfg(feature = "core")]
    fn test_scenarios_build_errors() {
        for filter in [
            r#"{ "group": "season", "subset": { "type": "Indices", "indices": [0] } }"#,
            r#"{ "group": "replicate", "subset": { "type": "Indices", "indices": [3] } }"#,
            r#"{ "group": "replicate", "subset": { "type": "Labels", "labels": ["one"] } }"#,
            r#"{ "group": "replicate", "subset": { "type": "Indices", "indices": [2] } }"#,
        ] {
            let model_str = SCENARIO_SUBSET_MODEL.replace(
                r#"{ "group": "replicate", "subset": { "type": "Indices", "indices": [1, 2] } }"#,
                filter,
            );
            let schema = ModelSchema::from_str(&model_str).unwrap();
            let output_directory = tempfile::TempDir::new().unwrap();
            let failed = match schema.create_model_builder(&FileSystem, None, Some(output_directory.path())) {
                Err(_) => true,
                Ok(builder) => builder.build().is_err(),
            };
            assert!(failed, "{filter}");
        }
    }

    /// [`MetricSet::validate`] should check the function of the aggregator and of each child.
    #[test]
    fn test_validate_checks_each_aggregator() {
        let metric_set = |aggregator: serde_json::Value| -> MetricSet {
            serde_json::from_value(json!({ "meta": { "name": "outputs" }, "aggregator": aggregator })).unwrap()
        };
        let percentile = |q: f64| json!({ "type": "Percentile", "q": q });

        assert_eq!(
            metric_set(json!({
                "func": percentile(150.0),
                "child": {
                    "func": percentile(50.0),
                    "child": { "func": { "type": "AnyNonZero", "tolerance": -1.0 } }
                }
            }))
            .validate(),
            Err(vec![
                InvalidAggFunc {
                    aggregator: "aggregator".to_string(),
                    problem: PercentileOutOfRange,
                },
                InvalidAggFunc {
                    aggregator: "aggregator.child.child".to_string(),
                    problem: NegativeTolerance,
                },
            ])
        );
        assert_eq!(metric_set(json!({ "func": percentile(95.0) })).validate(), Ok(()));
    }
}
