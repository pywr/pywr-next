/// Utilities for unit tests.
/// TODO move this to its own local crate ("test-utilities") as part of a workspace.
///
use crate::agg_funcs::AggFuncF64;
use crate::metric::{UnresolvedMetricF64, UnresolvedMetricU64};
use crate::models::{Model, ModelBuilder, ModelDomain, ModelDomainBuilder};
use crate::network::NetworkBuilder;
use crate::node::{NodeBuilder, NodeType, UnresolvedNode, UnresolvedStorageInitialVolume};
use crate::parameters::{
    AggregatedParameterBuilder, Array2ParameterBuilder, ConstantParameterBuilder, ParameterBuilder, ParameterName,
};
use crate::recorders::{AssertionF64RecorderBuilder, AssertionU64RecorderBuilder};
use crate::scenario::{ScenarioDomainBuilder, ScenarioGroupBuilder};
#[cfg(feature = "cbc")]
use crate::solvers::CbcSolverSettings;
#[cfg(feature = "ipm-ocl")]
use crate::solvers::ClIpmF64Settings;
#[cfg(feature = "clp")]
use crate::solvers::ClpSolverSettings;
#[cfg(feature = "highs")]
use crate::solvers::HighsSolverSettings;
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
use crate::solvers::MultiStateSolverConfig;
#[cfg(feature = "ipm-simd")]
use crate::solvers::SimdIpmSolverSettings;
#[cfg(any(feature = "cbc", feature = "clp", feature = "highs", feature = "microlp"))]
use crate::solvers::SolverConfig;
use crate::timestep::{TimeDomainBuilder, TimestepDuration};
use arrow::array::{Float64Array, UInt64Array};
use csv::{Reader, ReaderBuilder};
use float_cmp::{F64Margin, approx_eq};
use jiff::ToSpan;
use jiff::civil::date;
use ndarray::Array2;
use rand::{Rng, RngExt};
use rand_distr::{Distribution, Normal};
use std::num::NonZeroU64;
use std::path::PathBuf;

pub fn default_time_domain_builder() -> TimeDomainBuilder {
    let start = date(2020, 1, 1).at(0, 0, 0, 0);
    let end = date(2020, 1, 15).at(0, 0, 0, 0);
    let duration = TimestepDuration::Days(NonZeroU64::new(1).unwrap());
    TimeDomainBuilder::new(start, end, duration)
}

pub fn default_domain_builder() -> ModelDomainBuilder {
    ModelDomainBuilder::new(default_time_domain_builder())
}

pub fn default_domain() -> ModelDomain {
    default_domain_builder().build().unwrap()
}

/// Add a simple test network with three nodes.
pub fn simple_network(builder: &mut NetworkBuilder, inflow_scenario: &str, num_inflow_scenarios: usize) {
    let mut input_node = NodeBuilder::input(("input", "input"));
    input_node.max_flow(UnresolvedMetricF64::new_parameter_before("inflow"));

    builder.node(input_node);
    builder.node(NodeBuilder::link(("link", "link")));

    let mut output_node = NodeBuilder::output(("output", "output"));
    output_node
        .max_flow(UnresolvedMetricF64::new_parameter_before("total-demand"))
        .cost(UnresolvedMetricF64::new_parameter_before("demand-cost"));
    builder.node(output_node);

    builder.connect(("input", "input"), ("link", "link"));
    builder.connect(("link", "link"), ("output", "output"));

    let mut inflow = Vec::with_capacity(num_inflow_scenarios);
    for j in 0..num_inflow_scenarios {
        let column = (0..366).map(|i| 1.0 + i as f64 + j as f64).collect::<Vec<_>>();
        inflow.push(Float64Array::from(column));
    }

    let inflow = Array2ParameterBuilder::from_primitive_arrays("inflow".into(), &inflow, inflow_scenario);

    builder.parameters().f64(Box::new(inflow));

    let base_demand = 10.0;
    let demand_factor = ConstantParameterBuilder::new("demand-factor".into(), 1.2);
    builder.parameters().f64(Box::new(demand_factor));

    let mut total_demand = AggregatedParameterBuilder::before("total-demand".into(), AggFuncF64::Product);
    total_demand.metric(base_demand.into());
    total_demand.metric(UnresolvedMetricF64::new_parameter_before("demand-factor"));

    builder.parameters().f64(Box::new(total_demand));

    let demand_cost = ConstantParameterBuilder::new("demand-cost".into(), -10.0);
    builder.parameters().f64(Box::new(demand_cost));
}

/// Create a simple test model builder
pub fn simple_model(num_scenarios: usize, time_builder: Option<TimeDomainBuilder>) -> ModelBuilder {
    let scenario = "test-scenario";

    let mut network_builder = NetworkBuilder::default();
    simple_network(&mut network_builder, scenario, num_scenarios);

    let mut scenario_builder = ScenarioDomainBuilder::default();
    let scenario_group = ScenarioGroupBuilder::new(scenario, num_scenarios);
    scenario_builder.with_group(scenario_group);

    let mut domain_builder = ModelDomainBuilder::new(time_builder.unwrap_or_else(default_time_domain_builder));
    domain_builder.scenario(scenario_builder);
    let domain = domain_builder.build().unwrap();

    ModelBuilder::new(domain, network_builder)
}

/// A test model with a single storage node.
pub fn simple_storage_network() -> NetworkBuilder {
    let mut builder = NetworkBuilder::default();

    let mut storage_node = NodeBuilder::storage(("reservoir", "storage"));
    storage_node.initial_volume(UnresolvedStorageInitialVolume::Absolute(100.0));
    storage_node.max_volume(100.0.into());
    builder.node(storage_node);

    let mut output_node = NodeBuilder::output(("output", "output"));
    output_node
        .max_flow(UnresolvedMetricF64::new_parameter_before("demand"))
        .cost(UnresolvedMetricF64::new_parameter_before("demand-cost"));
    builder.node(output_node);

    builder.connect(("reservoir", "storage"), ("output", "output"));

    // Apply demand to the model
    // TODO convenience function for adding a constant constraint.
    let demand = ConstantParameterBuilder::new("demand".into(), 10.0);
    builder.parameters().f64(Box::new(demand));

    let demand_cost = ConstantParameterBuilder::new("demand-cost".into(), -10.0);
    builder.parameters().f64(Box::new(demand_cost));

    builder
}

pub fn simple_storage_model() -> ModelBuilder {
    let network = simple_storage_network();
    ModelBuilder::new(default_domain(), network)
}

/// Add the given parameter to the given model along with an assertion recorder that asserts
/// whether the parameter returns the expected values when the model is run.
///
/// This function will run a number of time-steps equal to the number of rows in the expected
/// values array.
///
/// See [`AssertionF64Recorder`](crate::recorders::AssertionF64Recorder) for more information.
pub fn run_and_assert_parameter(
    mut model_builder: ModelBuilder,
    parameter: Box<dyn ParameterBuilder<f64>>,
    expected_values: Array2<f64>,
    ulps: Option<i64>,
    epsilon: Option<f64>,
) {
    let p_name = parameter.name().clone();
    model_builder.network_builder().parameters().f64(parameter);

    let start = date(2020, 1, 1).at(0, 0, 0, 0);

    let _end = start.checked_add((expected_values.nrows() as i64 - 1).days()).unwrap();

    let mut rec = AssertionF64RecorderBuilder::new(
        "assert",
        UnresolvedMetricF64::new_parameter_before(p_name),
        expected_values,
    );

    if let Some(ulps) = ulps {
        rec.ulps(ulps);
    }
    if let Some(eps) = epsilon {
        rec.epsilon(eps);
    }

    model_builder.network_builder().recorder(Box::new(rec));

    let model = model_builder.build().unwrap();
    run_all_solvers(&model, &[], &[], &[])
}

/// Add the given parameter to the given model along with an assertion recorder that asserts
/// whether the parameter returns the expected values when the model is run.
///
/// This function will run a number of time-steps equal to the number of rows in the expected
/// values array.
///
/// See [`AssertionU64Recorder`](crate::recorders::AssertionU64Recorder) for more information.
pub fn run_and_assert_parameter_u64(
    mut model_builder: ModelBuilder,
    parameter: Box<dyn ParameterBuilder<u64>>,
    expected_values: Array2<u64>,
) {
    let p_name = parameter.name().clone();
    model_builder.network_builder().parameters().u64(parameter);

    let start = date(2020, 1, 1).at(0, 0, 0, 0);
    let _end = start.checked_add((expected_values.nrows() as i64 - 1).days());

    let rec = AssertionU64RecorderBuilder::new(
        "assert",
        UnresolvedMetricU64::new_parameter_before(p_name),
        expected_values,
    );
    model_builder.network_builder().recorder(Box::new(rec));

    let model = model_builder.build().unwrap();
    run_all_solvers(&model, &[], &[], &[])
}

/// A trait with a verify method for checking model outputs.
///
/// The verify method should compare model outputs with expected results, raising
/// an error if they do not match.
pub trait VerifyExpected {
    fn verify(&self);
}

/// A struct representing an CSV output row in long format
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ExpectedRowLong {
    time_start: String,
    time_end: String,
    simulation_id: String,
    label: String,
    metric_set: String,
    name: String,
    attribute: String,
    value: f64,
}

impl PartialEq for ExpectedRowLong {
    fn eq(&self, other: &Self) -> bool {
        self.time_start == other.time_start
            && self.time_end == other.time_end
            && self.simulation_id == other.simulation_id
            && self.label == other.label
            && self.metric_set == other.metric_set
            && self.name == other.name
            && self.attribute == other.attribute
            && approx_eq!(f64, self.value, other.value, F64Margin { ulps: 2, epsilon: 1e-6 })
    }
}

/// A struct to hold the expected outputs in long format for a test.
pub struct ExpectedOutputsLong {
    output_path: PathBuf,
    expected_str: String,
}

impl ExpectedOutputsLong {
    pub fn new(output_path: PathBuf, expected_str: String) -> Self {
        Self {
            output_path,
            expected_str,
        }
    }
}

impl VerifyExpected for ExpectedOutputsLong {
    fn verify(&self) {
        assert!(
            self.output_path.exists(),
            "Output file does not exist: {:?}",
            self.output_path
        );
        let actual_str = std::fs::read_to_string(&self.output_path).unwrap();

        let mut expected_rdr = Reader::from_reader(self.expected_str.as_bytes());
        let mut actual_rdr = Reader::from_reader(actual_str.as_bytes());

        let expected_line_count = expected_rdr.records().count();
        let actual_line_count = actual_rdr.records().count();

        assert_eq!(
            expected_line_count, actual_line_count,
            "Row count mismatch (expected rows: {}, actual rows: {})",
            expected_line_count, actual_line_count
        );

        // Reset the readers to the beginning for actual comparison
        let mut expected_rdr = Reader::from_reader(self.expected_str.as_bytes());
        let mut actual_rdr = Reader::from_reader(actual_str.as_bytes());

        for (row_idx, (result, actual_result)) in expected_rdr
            .deserialize::<ExpectedRowLong>()
            .zip(actual_rdr.deserialize::<ExpectedRowLong>())
            .enumerate()
        {
            let record: ExpectedRowLong = result.unwrap();
            let actual_record: ExpectedRowLong = actual_result.unwrap();
            assert_eq!(record, actual_record, "Row {} differs", row_idx);
        }
    }
}
/// A struct to hold the expected outputs in wide format for a test.
pub struct ExpectedOutputsWide {
    output_path: PathBuf,
    expected_str: String,
}

impl ExpectedOutputsWide {
    pub fn new(output_path: PathBuf, expected_str: String) -> Self {
        Self {
            output_path,
            expected_str,
        }
    }
}

impl VerifyExpected for ExpectedOutputsWide {
    fn verify(&self) {
        assert!(
            self.output_path.exists(),
            "Output file does not exist: {:?}",
            self.output_path
        );
        let actual_str = std::fs::read_to_string(&self.output_path).unwrap();

        let mut expected_rdr = ReaderBuilder::new()
            .has_headers(false)
            .delimiter(b',')
            .from_reader(self.expected_str.as_bytes());
        let mut actual_rdr = ReaderBuilder::new()
            .has_headers(false)
            .delimiter(b',')
            .from_reader(actual_str.as_bytes());

        // first 4 lines are headers so compare line strings
        for i in 0..4 {
            let expected_line = expected_rdr.records().next().unwrap().unwrap();
            let actual_line = actual_rdr.records().next().unwrap().unwrap();
            assert_eq!(expected_line, actual_line, "Header line {} differs", i);
        }

        for (row_idx, (expected_result, actual_result)) in expected_rdr.records().zip(actual_rdr.records()).enumerate()
        {
            let expected_row = expected_result.unwrap();
            let actual_row = actual_result.unwrap();
            let mut expected_iter = expected_row.iter();
            let mut actual_iter = actual_row.iter();

            let expected_index = expected_iter.next().unwrap();
            let actual_index = actual_iter.next().unwrap();

            let expected_values: Vec<f64> = expected_iter
                .map(|s| s.trim().parse::<f64>().expect("Failed to parse expected value"))
                .collect();
            let actual_values: Vec<f64> = actual_iter
                .map(|s| s.trim().parse::<f64>().expect("Failed to parse actual value"))
                .collect();

            // Compare index values
            assert_eq!(
                expected_index.trim(),
                actual_index.trim(),
                "Row {}: index values differ",
                row_idx
            );

            // Compare the rest of the values
            for (col_idx, (expected, actual)) in expected_values.iter().zip(actual_values.iter()).enumerate() {
                if !approx_eq!(f64, *expected, *actual, F64Margin { ulps: 2, epsilon: 1e-6 }) {
                    panic!(
                        "Row {} with index {}: value at column {} differs (expected: {}, actual: {})",
                        row_idx, expected_index, col_idx, expected, actual
                    );
                }
            }
        }
    }
}

/// Run a model using each of the in-built solvers.
///
/// The model will only be run if the solver has the required solver features (and
/// is also enabled as a Cargo feature).
#[cfg(any(
    feature = "cbc",
    feature = "clp",
    feature = "highs",
    feature = "ipm-ocl",
    feature = "ipm-simd",
    feature = "microlp"
))]
pub fn run_all_solvers(
    model: &Model,
    solvers_without_features: &[&str],
    solvers_to_skip: &[&str],
    expected_outputs: &[Box<dyn VerifyExpected>],
) {
    #[cfg(feature = "clp")]
    {
        let solver_config = ClpSolverSettings::default();
        if !solvers_to_skip.contains(&solver_config.name()) {
            check_features_and_run(
                model,
                &solver_config,
                !solvers_without_features.contains(&solver_config.name()),
                expected_outputs,
            );
        }
    }

    #[cfg(feature = "cbc")]
    {
        let solver_config = CbcSolverSettings::default();
        if !solvers_to_skip.contains(&solver_config.name()) {
            check_features_and_run(
                model,
                &solver_config,
                !solvers_without_features.contains(&solver_config.name()),
                expected_outputs,
            );
        }
    }

    #[cfg(feature = "highs")]
    {
        let solver_config = HighsSolverSettings::default();
        if !solvers_to_skip.contains(&solver_config.name()) {
            check_features_and_run(
                model,
                &solver_config,
                !solvers_without_features.contains(&solver_config.name()),
                expected_outputs,
            );
        }
    }

    #[cfg(feature = "microlp")]
    {
        let solver_config = crate::solvers::MicroLpSolverSettings::default();
        if !solvers_to_skip.contains(&solver_config.name()) {
            check_features_and_run(
                model,
                &solver_config,
                !solvers_without_features.contains(&solver_config.name()),
                expected_outputs,
            );
        }
    }

    #[cfg(feature = "ipm-simd")]
    {
        let solver_config = SimdIpmSolverSettings::default();
        if !solvers_to_skip.contains(&solver_config.name()) {
            check_features_and_run_multi(
                model,
                &solver_config,
                !solvers_without_features.contains(&solver_config.name()),
                expected_outputs,
            );
        }
    }

    #[cfg(feature = "ipm-ocl")]
    {
        let solver_config = ClIpmF64Settings::default();
        if !solvers_to_skip.contains(&solver_config.name()) {
            check_features_and_run_multi(
                model,
                &solver_config,
                !solvers_without_features.contains(&solver_config.name()),
                expected_outputs,
            );
        }
    }
}

#[cfg(not(any(
    feature = "cbc",
    feature = "clp",
    feature = "highs",
    feature = "ipm-ocl",
    feature = "ipm-simd",
    feature = "microlp"
)))]
pub fn run_all_solvers(
    _model: &Model,
    _solvers_without_features: &[&str],
    _solvers_to_skip: &[&str],
    _expected_outputs: &[Box<dyn VerifyExpected>],
) {
    panic!("No solvers are enabled. Please enable at least one solver feature.");
}

/// Check features and
#[cfg(any(feature = "cbc", feature = "clp", feature = "highs", feature = "microlp"))]
fn check_features_and_run<C>(
    model: &Model,
    solver_config: &C,
    expect_features: bool,
    expected_outputs: &[Box<dyn VerifyExpected>],
) where
    C: SolverConfig + Default,
{
    let has_features = model.check_solver_features(solver_config);
    if expect_features {
        assert!(
            has_features,
            "Solver `{}` was expected to have the required features",
            solver_config.name()
        );
        model
            .run(solver_config)
            .unwrap_or_else(|e| panic!("Failed to solve with {}: {:?}", solver_config.name(), e));

        // Verify any expected outputs
        for expected_output in expected_outputs {
            expected_output.verify();
        }
    } else {
        assert!(
            !has_features,
            "Solver `{}` was not expected to have the required features",
            solver_config.name()
        );
    }
}

/// Check features and run with a multi-scenario solver
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
fn check_features_and_run_multi<C>(
    model: &Model,
    solver_config: &C,
    expect_features: bool,
    expected_outputs: &[Box<dyn VerifyExpected>],
) where
    C: MultiStateSolverConfig + Default,
{
    let has_features = model.check_multi_scenario_solver_features(solver_config);
    if expect_features {
        assert!(
            has_features,
            "Solver `{}` (with features: {:#?}) was expected to have the required features: {:?}",
            solver_config.name(),
            solver_config.features(),
            model.required_features()
        );
        model
            .run_multi_scenario(solver_config)
            .unwrap_or_else(|e| panic!("Failed to solve with {}: {:?}", solver_config.name(), e));

        // Verify any expected outputs
        for expected_output in expected_outputs {
            expected_output.verify();
        }
    } else {
        assert!(
            !has_features,
            "Solver `{}` was not expected to have the required features",
            solver_config.name()
        );
    }
}

/// Make a simple system with random inputs.
fn make_simple_system<R: Rng + ?Sized>(
    builder: &mut NetworkBuilder,
    suffix: &str,
    num_timesteps: usize,
    num_inflow_scenarios: usize,
    inflow_scenario: &str,
    rng: &mut R,
) {
    let inflow_parameter_name = ParameterName::new("inflow", Some(suffix));
    let input_cost = rng.random_range(-20.0..-5.00);
    let mut input_node = NodeBuilder::input(("input", "input"));
    input_node
        .sub_name(suffix)
        .max_flow(UnresolvedMetricF64::new_parameter_before(inflow_parameter_name.clone()))
        .cost(input_cost.into());

    builder.node(input_node);

    let mut link_node = NodeBuilder::link(("link", "link"));
    link_node.sub_name(suffix);
    builder.node(link_node);

    let outflow_distr = Normal::new(8.0, 3.0).unwrap();
    let mut outflow: f64 = outflow_distr.sample(rng);
    outflow = outflow.max(0.0);

    let mut output_node = NodeBuilder::output(("output", "output"));
    output_node
        .sub_name(suffix)
        .max_flow(outflow.into())
        .cost((-500.0).into());
    builder.node(output_node);

    builder.connect(
        UnresolvedNode::new("input", suffix),
        UnresolvedNode::new("link", suffix),
    );
    builder.connect(
        UnresolvedNode::new("link", suffix),
        UnresolvedNode::new("output", suffix),
    );

    let inflow_distr: Normal<f64> = Normal::new(9.0, 1.0).unwrap();

    let mut inflow: Vec<Float64Array> = Vec::with_capacity(num_inflow_scenarios);
    for _ in 0..num_inflow_scenarios {
        inflow.push(
            (0..num_timesteps)
                .map(|_| inflow_distr.sample(rng).max(0.0))
                .collect::<Float64Array>(),
        );
    }

    let inflow =
        Array2ParameterBuilder::from_primitive_arrays(inflow_parameter_name, inflow.as_slice(), inflow_scenario);

    builder.parameters().f64(Box::new(inflow));
}

/// Make a simple connections between random systems
///
///
fn make_simple_connections<R: Rng>(
    network_builder: &mut NetworkBuilder,
    num_systems: usize,
    density: usize,
    rng: &mut R,
) {
    let num_connections = (num_systems.pow(2) * density / 100 / 2).max(1);

    let mut connections_added: usize = 0;

    while connections_added < num_connections {
        let i = rng.random_range(0..num_systems);
        let j = rng.random_range(0..num_systems);

        if i == j {
            continue;
        }

        let sub_name = format!("{i:04}->{j:04}");
        let name = UnresolvedNode::new("transfer", &sub_name);

        let transfer_already_exists = network_builder.node_builder(&name).is_some();

        if !transfer_already_exists {
            // Add a new transfers if it doesn't already exist
            let transfer_cost = rng.random_range(0.0..1.0);

            let mut node_builder = NodeBuilder::new(("transfer", sub_name.as_str()), NodeType::Link);
            node_builder.cost(transfer_cost.into());

            network_builder.node(node_builder);

            network_builder.connect(
                UnresolvedNode::new("link", &format!("sys-{i:04}")),
                UnresolvedNode::new("transfer", &sub_name),
            );
            network_builder.connect(
                UnresolvedNode::new("transfer", &sub_name),
                UnresolvedNode::new("link", &format!("sys-{j:04}")),
            );

            connections_added += 1;
        }
    }
}

pub fn make_random_model_builder<R: Rng>(
    num_systems: usize,
    density: usize,
    num_scenarios: usize,
    rng: &mut R,
) -> ModelBuilder {
    let start = date(2020, 1, 1).at(0, 0, 0, 0);
    let end = date(2020, 4, 9).at(0, 0, 0, 0);
    let duration = TimestepDuration::Days(NonZeroU64::new(1).unwrap());
    let time_builder = TimeDomainBuilder::new(start, end, duration);

    let mut scenario_builder = ScenarioDomainBuilder::default();
    let scenario_group = ScenarioGroupBuilder::new("test-scenario", num_scenarios);
    scenario_builder.with_group(scenario_group);

    let mut domain_builder = ModelDomainBuilder::new(time_builder);
    domain_builder.scenario(scenario_builder);
    let domain = domain_builder.build().unwrap();

    // Quickly build the domain to determine its shape so we can setup the correct input data.
    let (num_timesteps, num_inflow_scenarios) = domain.shape();

    let mut network_builder = NetworkBuilder::default();
    for i in 0..num_systems {
        let suffix = format!("sys-{i:04}");
        make_simple_system(
            &mut network_builder,
            &suffix,
            num_timesteps,
            num_inflow_scenarios,
            "test-scenario",
            rng,
        );
    }

    make_simple_connections(&mut network_builder, num_systems, density, rng);

    ModelBuilder::new(domain, network_builder)
}

/// How closely a multi-scenario solver agrees with a reference solver on one model.
#[derive(Debug, Clone)]
pub struct MultiScenarioComparison {
    /// The largest absolute difference in objective over every time-step and scenario.
    pub max_objective_abs_diff: f64,
    /// The largest difference in objective relative to `max(1, |reference objective|)`.
    pub max_objective_rel_diff: f64,
    /// The largest absolute difference in the flow on one edge. This is not expected to be
    /// small where a linear program has more than one optimal solution.
    pub max_flow_abs_diff: f64,
    /// The number of linear programs compared (time-steps multiplied by scenarios).
    pub num_compared: usize,
    /// The timings and iteration counts of the multi-scenario solver.
    pub solver_timings: crate::solvers::SolverTimings,
}

/// The total cost of the flows in `state`, which is the objective the solvers minimise.
pub fn objective_value(model: &Model, timestep: &crate::timestep::Timestep, state: &crate::state::State) -> f64 {
    let network = model.network();
    network
        .edges()
        .iter()
        .map(|edge| {
            let cost = edge
                .cost(network.nodes(), network, timestep, state)
                .expect("Failed to get edge cost.");
            let flow = state
                .get_network_state()
                .get_edge_flow(&edge.index())
                .expect("Failed to get edge flow.");
            cost * flow
        })
        .sum()
}

/// Run a model with a multi-scenario solver and a reference solver, and compare the objective
/// they reach at every time-step and scenario.
///
/// The two runs are stepped together. Each solver's objective is computed from its own state,
/// so in a model with storage the two runs can drift apart over time.
pub fn compare_multi_scenario_with_reference<C, R>(
    model: &Model,
    solver_config: &C,
    reference_config: &R,
) -> MultiScenarioComparison
where
    C: crate::solvers::MultiStateSolverConfig,
    R: crate::solvers::SolverConfig,
{
    use crate::models::ModelTimings;

    let mut state = model
        .setup_multi_scenario(solver_config)
        .expect("Failed to setup the model with the multi-scenario solver.");
    let mut ref_state = model
        .setup(reference_config)
        .expect("Failed to setup the model with the reference solver.");

    let mut timings = ModelTimings::new_without_component_timings();
    let mut ref_timings = ModelTimings::new_without_component_timings();

    let num_threads = if solver_config.parallel() {
        solver_config.threads()
    } else {
        1
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(num_threads)
        .build()
        .expect("Failed to build thread pool.");
    // The reference run always uses every thread; its speed is not being measured.
    let ref_pool = rayon::ThreadPoolBuilder::new()
        .build()
        .expect("Failed to build thread pool.");

    let mut comparison = MultiScenarioComparison {
        max_objective_abs_diff: 0.0,
        max_objective_rel_diff: 0.0,
        max_flow_abs_diff: 0.0,
        num_compared: 0,
        solver_timings: Default::default(),
    };

    for timestep in model.domain().time().timesteps() {
        model
            .step_multi_scenario(&mut state, &pool, timings.network_timings_mut())
            .expect("Failed to step the model with the multi-scenario solver.");
        model
            .step(&mut ref_state, Some(&ref_pool), ref_timings.network_timings_mut())
            .expect("Failed to step the model with the reference solver.");

        for scenario_index in model.domain().scenarios().indices() {
            let scenario_state = state.network_state().state(scenario_index);
            let ref_scenario_state = ref_state.network_state().state(scenario_index);

            let objective = objective_value(model, timestep, scenario_state);
            let ref_objective = objective_value(model, timestep, ref_scenario_state);

            let abs_diff = (objective - ref_objective).abs();
            comparison.max_objective_abs_diff = comparison.max_objective_abs_diff.max(abs_diff);
            comparison.max_objective_rel_diff = comparison
                .max_objective_rel_diff
                .max(abs_diff / ref_objective.abs().max(1.0));

            for edge in model.network().edges() {
                let flow = scenario_state
                    .get_network_state()
                    .get_edge_flow(&edge.index())
                    .expect("Failed to get edge flow.");
                let ref_flow = ref_scenario_state
                    .get_network_state()
                    .get_edge_flow(&edge.index())
                    .expect("Failed to get edge flow.");
                comparison.max_flow_abs_diff = comparison.max_flow_abs_diff.max((flow - ref_flow).abs());
            }

            comparison.num_compared += 1;
        }
    }

    comparison.solver_timings = timings.network_timings().solver_timings().clone();
    comparison
}

pub fn arrow_linspace_f64(start: f64, end: f64, num: usize) -> Float64Array {
    let step = (end - start) / (num - 1) as f64;
    Float64Array::from_iter((0..num).map(|i| start + i as f64 * step))
}

pub fn arrow_linspace_u64(start: u64, end: u64, num: usize) -> UInt64Array {
    let step = (end - start) / (num - 1) as u64;
    UInt64Array::from_iter((0..num).map(|i| start + i as u64 * step))
}

/// Compare two arrays of f64
pub fn assert_approx_array_eq(calculated_values: &[f64], expected_values: &[f64]) {
    let margins = F64Margin {
        epsilon: 2.0,
        ulps: (f64::EPSILON * 2.0) as i64,
    };
    for (i, (calculated, expected)) in calculated_values.iter().zip(expected_values).enumerate() {
        if !approx_eq!(f64, *calculated, *expected, margins) {
            panic!(
                r#"assertion failed on item #{i:?}
                    actual: `{calculated:?}`,
                    expected: `{expected:?}`"#,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::arrow_linspace_f64;

    #[cfg(feature = "ipm-simd")]
    #[test]
    fn test_random_model() {
        use super::make_random_model_builder;
        use crate::solvers::SimdIpmSolverSettings;
        use rand::SeedableRng;
        use rand_chacha::ChaCha8Rng;

        let n_sys = 50;
        let density = 5;
        let n_sc = 12;

        // Make a consistent random number generator
        // ChaCha8 should be consistent across builds and platforms
        let mut rng = ChaCha8Rng::seed_from_u64(0);
        let model = make_random_model_builder(n_sys, density, n_sc, &mut rng)
            .build()
            .expect("Failed to builder random model.");

        let settings = SimdIpmSolverSettings::default();
        model.run_multi_scenario(&settings).expect("Failed to run model!");
    }

    /// The interior point method should reach the same objective as a simplex solver.
    #[cfg(all(feature = "ipm-simd", feature = "clp"))]
    #[test]
    fn test_random_model_matches_reference() {
        use super::{compare_multi_scenario_with_reference, make_random_model_builder};
        use crate::solvers::{ClpSolverSettings, SimdIpmSolverSettings};
        use rand::SeedableRng;
        use rand_chacha::ChaCha8Rng;

        // Ten scenarios do not divide into the four SIMD lanes, so this covers a padded chunk.
        let n_sc = 10;
        let mut rng = ChaCha8Rng::seed_from_u64(0);
        let model = make_random_model_builder(20, 5, n_sc, &mut rng)
            .build()
            .expect("Failed to build random model.");

        let comparison = compare_multi_scenario_with_reference(
            &model,
            &SimdIpmSolverSettings::default(),
            &ClpSolverSettings::default(),
        );

        let num_timesteps = model.domain().time().timesteps().len();
        assert_eq!(comparison.num_compared, num_timesteps * n_sc);
        assert_eq!(
            comparison.solver_timings.iterations.solves() as usize,
            num_timesteps * n_sc
        );
        assert!(
            comparison.max_objective_rel_diff < 1e-6,
            "Objective differs from the reference: {comparison:#?}"
        );
    }

    #[test]
    fn test_linspace_f64() {
        let start = 0.0;
        let end = 10.0;
        let num = 5;
        let array = arrow_linspace_f64(start, end, num);
        let expected = [0.0, 2.5, 5.0, 7.5, 10.0];
        assert_eq!(array.len(), expected.len());
        for (i, (value, expected)) in array.iter().zip(expected.iter()).enumerate() {
            let value = value.unwrap();
            let expected = *expected;
            assert!(
                (value - expected).abs() < f64::EPSILON,
                "Value at index {} is {}, expected {}",
                i,
                value,
                expected
            );
        }
    }
}
