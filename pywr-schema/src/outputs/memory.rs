#[cfg(feature = "core")]
use crate::SchemaError;
use crate::agg_funcs::AggFunc;
use crate::meta::NamedMeta;
use crate::util::duplicates;
use crate::validation::OutputProblem;
use crate::visit::{Reference, ReferenceMut, VisitReferences};
#[cfg(feature = "core")]
use pywr_core::recorders::MemoryRecorderBuilder;
use pywr_schema_macros::{PywrVisitPaths, skip_serializing_none};
use schemars::JsonSchema;
#[cfg(feature = "core")]
use std::path::Path;
use strum_macros::{Display, EnumIter};

/// One step of a [`MemoryScenarioAggregation::ByGroup`] aggregation, which aggregates over one
/// scenario group.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct ScenarioGroupAggregation {
    /// The name of the scenario group to aggregate over.
    pub group: String,
    /// The function that aggregates over the group.
    pub func: AggFunc,
}

/// How a [`MemoryOutput`] aggregates the value of each scenario, after the metrics and time.
///
/// # Aggregating by scenario group
///
/// Each step of a `ByGroup` aggregation aggregates over its group, leaving one value for each
/// combination of the groups not yet aggregated. Groups that no step names are not aggregated, so
/// the output has one value for each combination of them. The steps are applied in order, which
/// matters for functions such as `Max` and `Min` used together.
///
/// Unlike `All`, a step applies its function even when its group has only one scenario. This
/// matters for functions such as `CountNonZero` and `AnyNonZero`, which give 0 or 1 for a group of
/// one scenario rather than its value.
///
/// The example below takes the mean deficit over the "replicate" scenarios, and then the worst
/// case over the "climate" scenarios. Leaving out the "climate" step would give one value for each
/// climate scenario instead.
///
/// ```json
#[doc = include_str!("doc_examples/memory_scenario_groups.json")]
/// ```
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitPaths)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum MemoryScenarioAggregation {
    /// Aggregate the values of every scenario with one function, giving a single value.
    All { func: AggFunc },
    /// Aggregate over the named scenario groups one at a time, in the order of `steps`. Each group
    /// can be named at most once.
    ByGroup { steps: Vec<ScenarioGroupAggregation> },
}

impl MemoryScenarioAggregation {
    /// The steps of a `ByGroup` aggregation; empty for `All`.
    fn group_steps(&self) -> &[ScenarioGroupAggregation] {
        match self {
            Self::All { .. } => &[],
            Self::ByGroup { steps } => steps,
        }
    }

    fn group_steps_mut(&mut self) -> &mut [ScenarioGroupAggregation] {
        match self {
            Self::All { .. } => &mut [],
            Self::ByGroup { steps } => steps,
        }
    }
}

/// How a [`MemoryOutput`] aggregates its metrics to a value.
///
/// The metrics and time are aggregated first, in the output's `order`, and then the scenarios (see
/// [`MemoryScenarioAggregation`]).
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Default, Clone, JsonSchema, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct MemoryAggregation {
    pub time: Option<AggFunc>,
    /// How the value of each scenario is aggregated. It is not required if there is only one
    /// scenario.
    pub scenario: Option<MemoryScenarioAggregation>,
    pub metric: Option<AggFunc>,
}

impl MemoryAggregation {
    /// The steps of a `ByGroup` scenario aggregation; empty otherwise.
    fn group_steps(&self) -> &[ScenarioGroupAggregation] {
        self.scenario
            .as_ref()
            .map_or(&[], MemoryScenarioAggregation::group_steps)
    }

    /// Every function of the aggregation, with the name of its place in it.
    fn funcs(&self) -> Vec<(String, &AggFunc)> {
        let mut funcs = Vec::new();

        if let Some(func) = &self.time {
            funcs.push(("`time`".to_string(), func));
        }
        if let Some(func) = &self.metric {
            funcs.push(("`metric`".to_string(), func));
        }
        match &self.scenario {
            None => {}
            Some(MemoryScenarioAggregation::All { func }) => funcs.push(("`scenario`".to_string(), func)),
            Some(MemoryScenarioAggregation::ByGroup { steps }) => {
                for step in steps {
                    funcs.push((format!("scenario group `{}`", step.group), &step.func));
                }
            }
        }

        funcs
    }

    /// Every problem with the aggregation: each invalid function, and each scenario group named
    /// more than once.
    fn problems(&self) -> Vec<OutputProblem> {
        let func_problems = self.funcs().into_iter().flat_map(|(function, func)| {
            func.validate()
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(move |problem| OutputProblem::InvalidAggFunc {
                    function: function.clone(),
                    problem,
                })
        });

        let duplicate_problems = duplicates(self.group_steps(), |step| step.group.as_str())
            .into_iter()
            .map(|(group, count)| OutputProblem::DuplicateScenarioGroup {
                group: group.to_string(),
                count,
            });

        func_problems.chain(duplicate_problems).collect()
    }
}

#[cfg(feature = "core")]
impl MemoryAggregation {
    fn load(&self, data_path: Option<&Path>) -> Result<pywr_core::recorders::Aggregation, SchemaError> {
        let time = self.time.as_ref().map(|f| f.load(data_path)).transpose()?;
        let metric = self.metric.as_ref().map(|f| f.load(data_path)).transpose()?;

        match &self.scenario {
            None => Ok(pywr_core::recorders::Aggregation::new(None, time, metric)),
            Some(MemoryScenarioAggregation::All { func }) => Ok(pywr_core::recorders::Aggregation::new(
                Some(func.load(data_path)?),
                time,
                metric,
            )),
            Some(MemoryScenarioAggregation::ByGroup { steps }) => {
                let steps = steps
                    .iter()
                    .map(|step| {
                        Ok(pywr_core::recorders::ScenarioGroupAggregation::new(
                            &step.group,
                            step.func.load(data_path)?,
                        ))
                    })
                    .collect::<Result<_, SchemaError>>()?;

                Ok(pywr_core::recorders::Aggregation::new_by_group(steps, time, metric))
            }
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Copy, Clone, JsonSchema, PywrVisitPaths, Display, EnumIter)]
pub enum MemoryAggregationOrder {
    MetricTimeScenario,
    TimeMetricScenario,
}

#[cfg(feature = "core")]
impl From<MemoryAggregationOrder> for pywr_core::recorders::AggregationOrder {
    fn from(value: MemoryAggregationOrder) -> Self {
        match value {
            MemoryAggregationOrder::MetricTimeScenario => pywr_core::recorders::AggregationOrder::MetricTimeScenario,
            MemoryAggregationOrder::TimeMetricScenario => pywr_core::recorders::AggregationOrder::TimeMetricScenario,
        }
    }
}

#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, JsonSchema, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct MemoryOutput {
    pub meta: NamedMeta,
    pub metric_set: String,
    pub aggregation: Option<MemoryAggregation>,
    pub order: Option<MemoryAggregationOrder>,
}

impl MemoryOutput {
    pub const DEFAULT_ORDER: MemoryAggregationOrder = MemoryAggregationOrder::MetricTimeScenario;

    /// Validate the output's own fields, returning every problem found. See [`OutputProblem`].
    ///
    /// The scenario groups named by its aggregation are checked against the model's scenario
    /// domain by [`crate::ModelSchema::validate`].
    pub fn validate(&self) -> Result<(), Vec<OutputProblem>> {
        let problems = self
            .aggregation
            .as_ref()
            .map(MemoryAggregation::problems)
            .unwrap_or_default();

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

/// Written out rather than derived: a derive would walk `metric_set` and the scenario groups as
/// plain `String`s.
impl VisitReferences for MemoryOutput {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        visitor(Reference::MetricSet(&self.metric_set));

        for step in self.aggregation.iter().flat_map(MemoryAggregation::group_steps) {
            visitor(Reference::ScenarioGroup(&step.group));
        }
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        visitor(ReferenceMut::MetricSet(&mut self.metric_set));

        let steps = self
            .aggregation
            .iter_mut()
            .filter_map(|a| a.scenario.as_mut())
            .flat_map(MemoryScenarioAggregation::group_steps_mut);

        for step in steps {
            visitor(ReferenceMut::ScenarioGroup(&mut step.group));
        }
    }
}

#[cfg(feature = "core")]
impl MemoryOutput {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        data_path: Option<&Path>,
    ) -> Result<(), SchemaError> {
        let recorder = MemoryRecorderBuilder::new(
            &self.meta.name,
            &self.metric_set,
            self.aggregation.clone().unwrap_or_default().load(data_path)?,
            self.order.unwrap_or(Self::DEFAULT_ORDER).into(),
        );

        network.recorder(Box::new(recorder));

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MemoryAggregation, MemoryOutput, MemoryScenarioAggregation, ScenarioGroupAggregation};
    #[cfg(feature = "core")]
    use crate::FileSystem;
    use crate::ModelSchema;
    use crate::agg_funcs::{AggFunc, AnyNonZero, Percentile};
    use crate::outputs::Output;
    use crate::validation::{NetworkProblem, OutputProblem, ParameterProblem, ScenarioProblem};
    #[cfg(feature = "core")]
    use float_cmp::assert_approx_eq;
    #[cfg(feature = "core")]
    use pywr_core::solvers::ClpSolverSettings;
    use std::fs::read_to_string;
    use std::str::FromStr;
    #[cfg(feature = "core")]
    use tempfile::TempDir;

    fn memory1_str() -> String {
        read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/memory1.json")).expect("Failed to read memory1.json")
    }

    #[test]
    fn test_schema() {
        let data = memory1_str();
        let schema = ModelSchema::from_str(&data).unwrap();

        assert_eq!(schema.network.nodes.len(), 3);
        assert_eq!(schema.network.edges.len(), 2);
        assert!(schema.network.outputs.is_some_and(|o| o.len() == 1));
    }

    #[test]
    #[cfg(feature = "core")]
    fn test_run() {
        let data = memory1_str();
        let schema = ModelSchema::from_str(&data).unwrap();

        let temp_dir = TempDir::new().unwrap();

        let builder = schema
            .create_model_builder(&FileSystem, None, Some(temp_dir.path()))
            .unwrap();
        let model = builder.build().unwrap();

        let result = model.run(&ClpSolverSettings::default()).unwrap();

        let result = result
            .network_result
            .get("outputs")
            .expect("`outputs` not found")
            .aggregated_value()
            .expect("No results found");

        // 92 in each of the two scenarios, summed by the scenario function: 91 periods of 4 days
        // and the last, of 31 December.
        assert_approx_eq!(f64, result, 184.0);
    }

    fn memory2_str() -> String {
        read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/memory2.json")).expect("Failed to read memory2.json")
    }

    /// The memory output named `name` of a model.
    fn memory_output<'a>(schema: &'a mut ModelSchema, name: &str) -> &'a mut MemoryOutput {
        schema
            .network
            .outputs
            .iter_mut()
            .flatten()
            .find_map(|output| match output {
                Output::Memory(memory) if memory.meta.name == name => Some(memory.as_mut()),
                _ => None,
            })
            .expect("Memory output not found")
    }

    #[test]
    fn test_scenario_groups_doc_example() {
        let data = read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/outputs/doc_examples/memory_scenario_groups.json"
        ))
        .unwrap();
        let output: Output = serde_json::from_str(&data).unwrap();

        let Output::Memory(memory) = &output else {
            panic!("Expected a memory output");
        };
        let Some(MemoryScenarioAggregation::ByGroup { steps }) = &memory.aggregation.as_ref().unwrap().scenario else {
            panic!("Expected a `ByGroup` scenario aggregation");
        };
        let groups: Vec<_> = steps.iter().map(|step| step.group.as_str()).collect();
        assert_eq!(groups, vec!["replicate", "climate"]);
        assert!(output.validate().is_ok());
    }

    #[test]
    #[cfg(feature = "core")]
    /// Test running a model with memory outputs that aggregate by scenario group.
    ///
    /// The demand is 10 or 20 for the "dry" and "wet" climate scenarios, plus 1, 2 or 3 for the
    /// replicate scenarios, and is always met.
    fn test_scenario_groups_run() {
        let schema = ModelSchema::from_str(&memory2_str()).unwrap();
        assert!(schema.validate().is_ok());

        let model = schema
            .create_model_builder(&FileSystem, None, None)
            .unwrap()
            .build()
            .unwrap();
        let result = model.run(&ClpSolverSettings::default()).unwrap();
        let output = |name: &str| result.network_result.get(name).expect("Output not found");

        // The mean over the replicates is 12 for "dry" and 22 for "wet".
        let by_climate = output("by-climate").aggregated_values().unwrap();
        assert_eq!(by_climate.groups(), &["climate".to_string()]);
        let labels: Vec<_> = by_climate.values().iter().map(|v| v.labels().to_vec()).collect();
        let means: Vec<_> = by_climate.values().iter().map(|v| v.value()).collect();
        assert_eq!(labels, vec![vec!["dry".to_string()], vec!["wet".to_string()]]);
        assert_approx_eq!(&[f64], &means, &[12.0, 22.0]);
        assert!(output("by-climate").aggregated_value().is_err());

        // The worst case of those means.
        assert_approx_eq!(f64, output("worst-climate").aggregated_value().unwrap(), 22.0);

        // The sum over every scenario, unchanged by this feature: 3 * (10 + 20) + 2 * (1 + 2 + 3).
        assert_approx_eq!(f64, output("total").aggregated_value().unwrap(), 102.0);
    }

    /// The steps of the `ByGroup` scenario aggregation of the memory output named `name`.
    fn by_group_steps<'a>(schema: &'a mut ModelSchema, name: &str) -> &'a mut Vec<ScenarioGroupAggregation> {
        match memory_output(schema, name)
            .aggregation
            .as_mut()
            .unwrap()
            .scenario
            .as_mut()
        {
            Some(MemoryScenarioAggregation::ByGroup { steps }) => steps,
            _ => panic!("Expected a `ByGroup` scenario aggregation"),
        }
    }

    #[test]
    /// Test that validation reports a scenario group named twice.
    fn test_scenario_groups_validation() {
        let mut schema = ModelSchema::from_str(&memory2_str()).unwrap();

        let steps = by_group_steps(&mut schema, "worst-climate");
        steps.push(steps[0].clone());

        let error = schema.validate().unwrap_err();
        let problems: Vec<_> = error.networks.iter().flat_map(|n| n.problems.clone()).collect();
        assert_eq!(
            problems,
            vec![NetworkProblem::InvalidOutput {
                output: "worst-climate".to_string(),
                problem: OutputProblem::DuplicateScenarioGroup {
                    group: "replicate".to_string(),
                    count: 2,
                },
            }]
        );
    }

    #[test]
    /// Test that validation reports a negative `AnyNonZero` tolerance in any of the aggregation's
    /// functions, naming where it is.
    fn test_negative_tolerance_validation() {
        let mut schema = ModelSchema::from_str(&memory2_str()).unwrap();

        let negative = || AggFunc::AnyNonZero(AnyNonZero { tolerance: Some(-1.0) });
        let output = memory_output(&mut schema, "worst-climate");
        let aggregation = output.aggregation.as_mut().unwrap();
        aggregation.time = Some(negative());
        aggregation.metric = Some(negative());
        by_group_steps(&mut schema, "worst-climate")[0].func = negative();

        let error = schema.validate().unwrap_err();
        let problems: Vec<_> = error.networks.iter().flat_map(|n| n.problems.clone()).collect();
        let invalid = |function: &str| NetworkProblem::InvalidOutput {
            output: "worst-climate".to_string(),
            problem: OutputProblem::InvalidAggFunc {
                function: function.to_string(),
                problem: ParameterProblem::NegativeTolerance,
            },
        };
        assert_eq!(
            problems,
            vec![
                invalid("`time`"),
                invalid("`metric`"),
                invalid("scenario group `replicate`"),
            ]
        );
    }

    fn memory3_str() -> String {
        read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/memory3.json")).expect("Failed to read memory3.json")
    }

    #[test]
    #[cfg(feature = "core")]
    /// Test running a model with memory outputs that give percentiles of a flow over time.
    ///
    /// The demand is the number of the month, 1 to 12, every day of 2021, and is always met.
    fn test_percentile_run() {
        let schema = ModelSchema::from_str(&memory3_str()).unwrap();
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

        // Of the 365 days sorted by flow, the 5th percentile falls in January, the 50th in July and
        // the 90th in November.
        assert_approx_eq!(f64, value("q95"), 1.0);
        assert_approx_eq!(f64, value("q50"), 7.0);
        assert_approx_eq!(f64, value("q10"), 11.0);
        assert_approx_eq!(f64, value("max"), 12.0);
    }

    #[test]
    /// Test that validation reports a `Percentile` `q` outside 0 to 100, and accepts its ends.
    fn test_percentile_validation() {
        let mut schema = ModelSchema::from_str(&memory3_str()).unwrap();
        let percentile = |q: f64| AggFunc::Percentile(Percentile { q });

        memory_output(&mut schema, "q95").aggregation.as_mut().unwrap().time = Some(percentile(0.0));
        memory_output(&mut schema, "q50").aggregation.as_mut().unwrap().time = Some(percentile(-1.0));
        memory_output(&mut schema, "q10").aggregation.as_mut().unwrap().metric = Some(percentile(f64::NAN));
        memory_output(&mut schema, "max").aggregation.as_mut().unwrap().time = Some(percentile(100.5));

        let error = schema.validate().unwrap_err();
        let problems: Vec<_> = error.networks.iter().flat_map(|n| n.problems.clone()).collect();
        let invalid = |output: &str, function: &str| NetworkProblem::InvalidOutput {
            output: output.to_string(),
            problem: OutputProblem::InvalidAggFunc {
                function: function.to_string(),
                problem: ParameterProblem::PercentileOutOfRange,
            },
        };
        assert_eq!(
            problems,
            vec![
                invalid("q50", "`time`"),
                invalid("q10", "`metric`"),
                invalid("max", "`time`"),
            ]
        );
    }

    #[test]
    /// Test that a scenario aggregation must give its `type`, and that a bare function is rejected.
    fn test_scenario_aggregation_type() {
        let aggregation: MemoryAggregation =
            serde_json::from_str(r#"{"scenario": {"type": "All", "func": {"type": "Sum"}}}"#).unwrap();
        assert!(matches!(
            aggregation.scenario,
            Some(MemoryScenarioAggregation::All { func: AggFunc::Sum })
        ));

        let result: Result<MemoryAggregation, _> = serde_json::from_str(r#"{"scenario": {"type": "Sum"}}"#);
        assert!(result.is_err());
    }

    #[test]
    /// Test that validation reports a scenario group that the model's scenarios do not define.
    fn test_scenario_groups_unknown_group() {
        let mut schema = ModelSchema::from_str(&memory2_str()).unwrap();

        by_group_steps(&mut schema, "by-climate")[0].group = "missing".to_string();

        let error = schema.validate().unwrap_err();
        assert!(matches!(
            error.scenarios.as_slice(),
            [ScenarioProblem::UnknownGroupReference { group, .. }] if group == "missing"
        ));
    }
}
