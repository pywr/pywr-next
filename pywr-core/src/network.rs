use crate::aggregated_node::{AggregatedNode, AggregatedNodeBuilder, AggregatedNodeBuilderError};
use crate::aggregated_storage_node::{
    AggregatedStorageNode, AggregatedStorageNodeBuilder, AggregatedStorageNodeBuilderError,
};
use crate::clock::Instant;
use crate::edge::Edge;
use crate::metric::{CalculationPhase, MetricConsumerPhase, MetricF64ResolutionError, UnresolvedMetricF64};
use crate::models::{ModelDomain, MultiNetworkTransferCounts, MultiNetworkTransferRef, RunMetadata};
use crate::network_variable_config::{NetworkVariableConfig, NetworkVariableConfigError};
use crate::node::{Node, NodeBuilder, NodeBuilderError, NodeError, UnresolvedNode};
use crate::parameters::{
    BeforeMetricParameterBuilder, GeneralParameterIndex, GeneralParameterType, ParameterCollection,
    ParameterCollectionBuilder, ParameterCollectionBuilderError, ParameterCollectionConstCalculationError,
    ParameterCollectionError, ParameterCollectionGeneralCalculationError, ParameterCollectionIdMismatchError,
    ParameterCollectionSetupError, ParameterCollectionSimpleCalculationError, ParameterIndex, ParameterName,
    ParameterStates, ParameterTiming, ParameterTimings,
};
use crate::recorders::{
    MetricSet, MetricSetBuilder, MetricSetBuilderError, MetricSetSaveError, MetricSetState, RecorderAggregationError,
    RecorderBuilder, RecorderBuilderError, RecorderFinalResult, RecorderFinaliseError, RecorderInternalState,
    RecorderSaveError, RecorderSetupContext, RecorderSetupError,
};
use crate::scenario::ScenarioIndex;
use crate::solvers::{
    MultiStateSolver, MultiStateSolverConfig, Solver, SolverConfig, SolverFeatures, SolverSetupError, SolverSolveError,
    SolverTimings,
};
use crate::state::{MultiValue, State, StateBuilder};
use crate::timestep::Timestep;
use crate::virtual_storage::{
    VirtualStorageError, VirtualStorageNode, VirtualStorageNodeBuilder, VirtualStorageNodeBuilderError,
};
use crate::{parameters, recorders};
use log::info;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fmt::{Display, Formatter};
use std::ops::Deref;
use std::slice::{Iter, IterMut};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;
use thiserror::Error;

#[derive(Copy, Clone)]
pub enum RunDuration {
    Running {
        /// The instant the run was started.
        started: Instant,
    },
    Finished {
        /// The total duration of the run.
        duration: Duration,
    },
}

impl RunDuration {
    /// Start the global timer for this timing instance.
    pub fn start() -> Self {
        RunDuration::Running {
            started: Instant::now(),
        }
    }

    /// End the global timer for this timing instance.
    ///
    /// If the timer has already finished this method has no effect.
    pub fn finish(self) -> Self {
        if let RunDuration::Running { started } = self {
            RunDuration::Finished {
                duration: started.elapsed(),
            }
        } else {
            self
        }
    }

    /// Returns the total duration of the run, whether it is still running or has finished.
    pub fn total_duration(&self) -> Duration {
        match self {
            RunDuration::Running { started, .. } => started.elapsed(),
            RunDuration::Finished { duration, .. } => *duration,
        }
    }

    /// Returns the speed of the run in terms of time steps per second.
    pub fn speed(&self, timesteps_completed: usize) -> f64 {
        match self {
            RunDuration::Running { started, .. } => timesteps_completed as f64 / started.elapsed().as_secs_f64(),
            RunDuration::Finished { duration } => timesteps_completed as f64 / duration.as_secs_f64(),
        }
    }

    /// Prints a summary of the run duration and speed to the log.
    pub fn print_table(&self, timesteps_completed: usize) {
        info!("{: <24} | {: <10.5} s", "Total", self.total_duration().as_secs_f64());
        info!("{: <24} | {: <10.5} ts/s", "Speed", self.speed(timesteps_completed));
    }
}

/// Collect timing information for component of a network.
pub struct ComponentTimings {
    /// Timing information for parameters, if it is being collected.
    ///
    /// There is one entry for each thread that steps the network, which only that thread uses,
    /// so the locks are never contended.
    parameters: Option<Vec<Mutex<ParameterTimings>>>,
    /// Total time spent in component calculations.
    total: Duration,
}

impl Clone for ComponentTimings {
    fn clone(&self) -> Self {
        Self {
            parameters: self.parameters.as_ref().map(|slots| {
                slots
                    .iter()
                    .map(|slot| Mutex::new(slot.lock().unwrap_or_else(PoisonError::into_inner).clone()))
                    .collect()
            }),
            total: self.total,
        }
    }
}

impl ComponentTimings {
    pub fn new(parameters: Option<ParameterTimings>) -> Self {
        Self {
            parameters: parameters.map(|p| vec![Mutex::new(p)]),
            total: Default::default(),
        }
    }

    /// Ensure there is an entry of parameter timings for each of `num_threads` threads.
    ///
    /// This has no effect if parameter timings are not being collected.
    fn reserve_parameter_slots(&mut self, num_threads: usize, collection: &ParameterCollection) {
        if let Some(slots) = self.parameters.as_mut() {
            while slots.len() < num_threads {
                slots.push(Mutex::new(ParameterTimings::from_collection(collection)));
            }
        }
    }

    /// The parameter timings for a network being stepped on a single thread.
    fn first_parameter_slot(&mut self) -> Option<&mut ParameterTimings> {
        self.parameters
            .as_mut()
            .and_then(|slots| slots.first_mut())
            .map(|slot| slot.get_mut().unwrap_or_else(PoisonError::into_inner))
    }

    /// The parameter timings of all threads added together.
    pub fn parameters(&self) -> Result<Option<ParameterTimings>, ParameterCollectionIdMismatchError> {
        let Some(slots) = self.parameters.as_ref() else {
            return Ok(None);
        };

        let mut slots = slots
            .iter()
            .map(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(first) = slots.next() else {
            return Ok(None);
        };

        let mut combined = first.clone();
        for slot in slots {
            combined.accumulate(&slot)?;
        }
        Ok(Some(combined))
    }

    /// Returns the slowest `n` components and their duration, if timing information is available.
    ///
    /// This includes both "calculation" and "after" duration.
    pub fn slowest_components(
        &self,
        n: usize,
        collection: &ParameterCollection,
    ) -> Result<Option<Vec<(ParameterName, ParameterTiming)>>, ParameterCollectionIdMismatchError> {
        self.parameters()?
            .map(|p| p.slowest_parameters_named(n, collection))
            .transpose()
    }
}

/// Lock the parameter timings for the current Rayon thread, if they are being collected.
///
/// Returns `None` if the timings are already in use, which can only happen if a parameter
/// calculation itself uses Rayon and this thread picks up another scenario while waiting. That
/// calculation is then not timed rather than deadlocking.
fn lock_parameter_slot(slots: Option<&[Mutex<ParameterTimings>]>) -> Option<MutexGuard<'_, ParameterTimings>> {
    let slots = slots.filter(|s| !s.is_empty())?;
    let slot = &slots[rayon::current_thread_index().unwrap_or(0) % slots.len()];
    match slot.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Collects timing information for a network
#[derive(Clone)]
pub struct NetworkTimings {
    total_step_duration: Duration,
    timesteps_completed: usize,
    /// Timing information for component calculations.
    component_timings: ComponentTimings,
    recorder_saving: Duration,
    solve: SolverTimings,
    /// Whether the component and solver timings are CPU time summed over several threads rather
    /// than wall-clock time.
    summed_over_threads: bool,
}

impl NetworkTimings {
    /// Timings that include the time spent in each component.
    ///
    /// Collecting these adds overhead to every component calculation, so only use them to
    /// profile a model.
    pub fn new_with_component_timings(network: &Network) -> Self {
        let parameter_timings = ParameterTimings::from_collection(&network.parameters);
        Self {
            total_step_duration: Duration::ZERO,
            timesteps_completed: 0,
            component_timings: ComponentTimings::new(Some(parameter_timings)),
            recorder_saving: Duration::ZERO,
            solve: SolverTimings::default(),
            summed_over_threads: false,
        }
    }

    pub fn new_without_component_timings() -> Self {
        Self {
            total_step_duration: Duration::ZERO,
            timesteps_completed: 0,
            component_timings: ComponentTimings::new(None),
            recorder_saving: Duration::ZERO,
            solve: SolverTimings::default(),
            summed_over_threads: false,
        }
    }

    pub fn complete_step(&mut self, step_duration: Duration, num_timesteps: usize) {
        self.total_step_duration += step_duration;
        self.timesteps_completed += num_timesteps;
    }

    pub fn timesteps_completed(&self) -> usize {
        self.timesteps_completed
    }

    pub fn total_duration(&self) -> Duration {
        self.total_step_duration
    }

    pub fn speed(&self) -> f64 {
        self.timesteps_completed as f64 / self.total_step_duration.as_secs_f64()
    }

    /// Timing information for component calculations.
    pub fn component_timings(&self) -> &ComponentTimings {
        &self.component_timings
    }

    /// Whether the component and solver timings are CPU time summed over several threads rather
    /// than wall-clock time.
    pub fn summed_over_threads(&self) -> bool {
        self.summed_over_threads
    }

    /// Print a summary of the timings to the log.
    pub fn print_table(&self, network: &Network) -> Result<(), ParameterCollectionIdMismatchError> {
        let total_duration = self.total_step_duration.as_secs_f64();

        info!("{: <24} | {: <10.5} s", "Stepping total", total_duration);
        info!("{: <24} | {: <10.5} ts/s", "Stepping speed", self.speed());

        // When the component and solver timings are summed over threads they can't be compared
        // with the wall-clock total, so give them as a share of their own sum instead.
        let (calc_total, calc_unit) = if self.summed_over_threads {
            info!("Component and solver times are CPU time summed over all threads.");
            (
                self.component_timings.total.as_secs_f64() + self.solve.total().as_secs_f64(),
                "% CPU",
            )
        } else {
            (total_duration, "%")
        };

        let row = |name: &str, duration: Duration, total: f64, unit: &str| {
            info!(
                "{: <24} | {: <10.5}s ({:5.2}{})",
                name,
                duration.as_secs_f64(),
                100.0 * duration.as_secs_f64() / total,
                unit,
            );
        };

        row("Components calcs", self.component_timings.total, calc_total, calc_unit);
        row("Recorder save", self.recorder_saving, total_duration, "%");
        row("Solver::obj update", self.solve.update_objective, calc_total, calc_unit);
        row(
            "Solver::const update",
            self.solve.update_constraints,
            calc_total,
            calc_unit,
        );
        row("Solver::solve", self.solve.solve, calc_total, calc_unit);
        row("Solver::result update", self.solve.save_solution, calc_total, calc_unit);

        // Difference between total and the parts counted in the timings. This is meaningless
        // when the parts are summed over threads.
        if !self.summed_over_threads {
            let not_counted = total_duration
                - self.component_timings.total.as_secs_f64()
                - self.recorder_saving.as_secs_f64()
                - self.solve.total().as_secs_f64();

            info!(
                "{: <24} | {: <10.5}s ({:5.2}%)",
                "Residual",
                not_counted,
                100.0 * not_counted / total_duration,
            );
        }

        if let Some(parameter_timings) = self.component_timings.parameters()? {
            // Parameter timings are summed over threads in parallel runs, so give each as a
            // share of the time spent in all parameters.
            let parameters_total = parameter_timings.total().as_secs_f64();
            let slowest = parameter_timings.slowest_parameters_named(10, &network.parameters)?;
            if slowest.is_empty() {
                return Ok(());
            }

            info!("Slowest components:");
            info!(
                "  {: <24} | {: <10}  | {: <10}  | {: <10}  | {:5}",
                "Component", "before", "after", "total", "% of all parameters"
            );
            for (name, duration) in slowest {
                info!(
                    "  {: <24} | {: <10.5}s | {: <10.5}s | {: <10.5}s | {:5.2}%",
                    name.to_string(),
                    duration.before().as_secs_f64(),
                    duration.after().as_secs_f64(),
                    duration.total().as_secs_f64(),
                    100.0 * duration.total().as_secs_f64() / parameters_total,
                );
            }
        }

        Ok(())
    }
}

#[derive(Hash, PartialEq, Eq, Copy, Clone)]
pub enum ComponentType {
    Node(NodeIndex),
    VirtualStorageNode(VirtualStorageIndex),
    Parameter(GeneralParameterType),
}

impl ComponentType {
    pub fn name(&self, network: &Network) -> String {
        match self {
            ComponentType::Node(idx) => network.get_node(idx).unwrap().name().to_string(),
            ComponentType::VirtualStorageNode(idx) => network.get_virtual_storage_node(idx).unwrap().name().to_string(),
            ComponentType::Parameter(p_type) => match p_type {
                GeneralParameterType::Parameter(idx) => {
                    network.parameters.get_general_f64(*idx).unwrap().name().to_string()
                }
                GeneralParameterType::Index(idx) => {
                    network.parameters.get_general_u64(*idx).unwrap().name().to_string()
                }
                GeneralParameterType::Multi(idx) => {
                    network.parameters.get_general_multi(idx).unwrap().name().to_string()
                }
            },
        }
    }
}

/// Internal states for each scenario and recorder.
pub struct NetworkState {
    // State by scenario
    states: Vec<State>,
    // Parameter state by scenario
    parameter_internal_states: Vec<ParameterStates>,
    // Metric set states by scenario
    metric_set_internal_states: Vec<Vec<MetricSetState>>,
}

impl NetworkState {
    pub fn state(&self, scenario_index: &ScenarioIndex) -> &State {
        &self.states[scenario_index.simulation_id()]
    }

    pub fn state_mut(&mut self, scenario_index: &ScenarioIndex) -> &mut State {
        &mut self.states[scenario_index.simulation_id()]
    }

    pub fn parameter_states(&self, scenario_index: &ScenarioIndex) -> &ParameterStates {
        &self.parameter_internal_states[scenario_index.simulation_id()]
    }

    pub fn parameter_states_mut(&mut self, scenario_index: &ScenarioIndex) -> &mut ParameterStates {
        &mut self.parameter_internal_states[scenario_index.simulation_id()]
    }

    /// Returns an iterator of immutable parameter states for each scenario.
    pub fn iter_parameter_states(&self) -> Iter<'_, ParameterStates> {
        self.parameter_internal_states.iter()
    }

    /// Returns an iterator that allows modifying the parameter states for each scenario.
    pub fn iter_parameter_states_mut(&mut self) -> IterMut<'_, ParameterStates> {
        self.parameter_internal_states.iter_mut()
    }

    pub fn all_metric_set_internal_states_mut(&mut self) -> &mut [Vec<MetricSetState>] {
        &mut self.metric_set_internal_states
    }
}

#[derive(Debug, Error)]
pub enum NetworkSetupError {
    #[error(transparent)]
    RecorderSetupError(#[from] NetworkRecorderSetupError),
    #[error(transparent)]
    ParameterSetupError(#[from] ParameterCollectionSetupError),
    #[error("Error computing constant parameters.")]
    ConstantParameterCalculationError(#[from] ParameterCollectionConstCalculationError),
    #[error("Error applying variable values.")]
    VariableApplyError(#[from] NetworkVariableConfigError),
}

#[derive(Debug, Error)]
pub enum NetworkStepError {
    #[error("Aggregated node index not found: {0}")]
    AggregatedNodeIndexNotFound(AggregatedNodeIndex),
    #[error("Error saving recorder.")]
    RecorderSaveError(#[from] NetworkRecorderSaveError),
    #[error("Error solving time-step.")]
    SolverError(#[from] SolverSolveError),
    #[error("Error computing simple parameters.")]
    SimpleParameterCalculationError(#[from] ParameterCollectionSimpleCalculationError),
    #[error("Node index not found: {0}")]
    NodeIndexNotFound(NodeIndex),
    #[error("Error performing `before` method on node `{name}` and sub-name `{sub_name}`.")]
    NodeBeforeError {
        name: String,
        sub_name: String,
        #[source]
        source: NodeError,
    },
    #[error("Virtual storage index not found: {0}")]
    VirtualStorageIndexNotFound(VirtualStorageIndex),
    #[error("Error performing `before` method on virtual storage `{name}` and sub-name `{sub_name}`.")]
    VirtualStorageBeforeError {
        name: String,
        sub_name: String,
        #[source]
        source: VirtualStorageError,
    },
    #[error("General parameter F64 index '{0}' not found.")]
    ParameterF64IndexNotFound(GeneralParameterIndex<f64>),
    #[error("General parameter U64 index '{0}' not found.")]
    ParameterU64IndexNotFound(GeneralParameterIndex<u64>),
    #[error("General parameter Multi index '{0}' not found.")]
    ParameterMultiIndexNotFound(GeneralParameterIndex<MultiValue>),
    #[error("Error computing general parameters.")]
    GeneralParameterCalculationError(#[from] Box<ParameterCollectionGeneralCalculationError>),
    #[error("Error saving metric set `{name}`.")]
    MetricSetSaveError {
        name: String,
        #[source]
        source: MetricSetSaveError,
    },
}

#[derive(Debug, Error)]
pub enum NetworkFinaliseError {
    #[error("Error finalising recorder.")]
    RecorderFinaliseError(#[from] NetworkRecorderFinaliseError),
}

#[derive(Error, Debug)]
#[error("Error setting up recorder `{name}`.")]
pub struct NetworkRecorderSetupError {
    name: String,
    #[source]
    source: RecorderSetupError,
}

#[derive(Error, Debug)]
#[error("Error saving recorder `{name}`.")]
pub struct NetworkRecorderSaveError {
    name: String,
    #[source]
    source: RecorderSaveError,
}

#[derive(Error, Debug)]
#[error("Error finalising recorder `{name}`.")]
pub struct NetworkRecorderFinaliseError {
    name: String,
    #[source]
    source: RecorderFinaliseError,
}

#[derive(Error, Debug)]
pub enum NetworkSolverSetupError {
    #[error("Missing solver features required to run this network.")]
    MissingSolverFeatures,
    #[error("Error setting up solver.")]
    SolverSetupError(#[from] SolverSetupError),
}

#[derive(Error, Debug)]
pub enum NetworkError {
    #[error("Node with name `{name}` and sub-name `{sub_name}` not found")]
    NodeNotFound { name: String, sub_name: String },
    #[error("Node with index `{index}` not found")]
    NodeIndexNotFound { index: NodeIndex },
    #[error("Error setting attribute `{attribute}` for node `{name}` and sub-name `{sub_name}`.")]
    NodeSetAttributeError {
        name: String,
        sub_name: String,
        attribute: String,
        #[source]
        source: Box<NodeError>,
    },
    #[error("Node with name `{name}` and sub-name `{sub_name}` already exists.")]
    NodeAlreadyExists { name: String, sub_name: String },
    #[error("Error in parameter collection.")]
    ParameterCollectionError(#[from] ParameterCollectionError),
    #[error("Metric set `{0}` already exists")]
    MetricSetNameAlreadyExists(String),
    #[error("Metric set `{0}` not found")]
    MetricSetNotFound(String),
}

#[derive(Error, Debug)]
pub enum NetworkRecorderAggregationError {
    #[error("Recorder `{name}` not found in network")]
    NotFound { name: String },
    #[error("Error aggregating recorder `{name}`.")]
    AggregationError {
        name: String,
        #[source]
        source: RecorderAggregationError,
    },
}

/// The results of a model run.
///
/// Only recorders which produced a result will be present.
#[derive(Clone)]
pub struct NetworkResult {
    pub results: Arc<HashMap<String, Box<dyn RecorderFinalResult>>>,
}

impl NetworkResult {
    pub fn len(&self) -> usize {
        self.results.len()
    }

    pub fn is_empty(&self) -> bool {
        self.results.is_empty()
    }

    /// Get the results of a recorder by name.
    pub fn get(&self, name: &str) -> Option<&dyn RecorderFinalResult> {
        self.results.get(name).map(|r| r.as_ref())
    }

    /// Get the aggregated value of a recorder by name, if it exists and can be aggregated.
    pub fn get_aggregated_value(&self, name: &str) -> Option<f64> {
        self.results.get(name).and_then(|r| r.aggregated_value().ok())
    }
}

/// A Pywr network containing nodes, edges, parameters, metric sets, etc.
///
/// This struct is the main entry point for constructing a Pywr network and should be used
/// to represent a discrete system. A network can be simulated using a model and a solver. The
/// network is translated into a linear program using the [`Solver`] trait.
///
#[derive(Debug, Default)]
pub struct Network {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    aggregated_nodes: Vec<AggregatedNode>,
    aggregated_storage_nodes: Vec<AggregatedStorageNode>,
    virtual_storage_nodes: Vec<VirtualStorageNode>,
    parameters: ParameterCollection,
    metric_sets: Vec<MetricSet>,
    recorders: Vec<Box<dyn recorders::Recorder>>,
    name: Option<String>,
}

impl Network {
    /// The network's name within a multi-network model, or `None` for a model's only network.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub(crate) fn set_name(&mut self, name: String) {
        self.name = Some(name);
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    pub fn parameters(&self) -> &ParameterCollection {
        &self.parameters
    }
    pub fn metric_sets(&self) -> &[MetricSet] {
        &self.metric_sets
    }

    pub fn recorders(&self) -> &[Box<dyn recorders::Recorder>] {
        &self.recorders
    }

    pub fn aggregated_nodes(&self) -> &[AggregatedNode] {
        &self.aggregated_nodes
    }

    pub fn aggregated_storage_nodes(&self) -> &[AggregatedStorageNode] {
        &self.aggregated_storage_nodes
    }

    pub fn virtual_storage_nodes(&self) -> &[VirtualStorageNode] {
        &self.virtual_storage_nodes
    }

    /// Setup the network and create the initial state for each scenario.
    pub fn setup_network(
        &self,
        timesteps: &[Timestep],
        scenario_indices: &[ScenarioIndex],
        num_inter_network_transfers: MultiNetworkTransferCounts,
    ) -> Result<NetworkState, NetworkSetupError> {
        self.setup_network_impl(timesteps, scenario_indices, num_inter_network_transfers, None)
    }

    /// Setup the network and create the initial state for each scenario, applying the
    /// given variable values to every scenario.
    ///
    /// The variable values are applied before the constant parameters are computed, so
    /// variable constant parameters are reflected in the constant values (and any solver
    /// subsequently created from them).
    pub fn setup_network_with_variables(
        &self,
        timesteps: &[Timestep],
        scenario_indices: &[ScenarioIndex],
        num_inter_network_transfers: MultiNetworkTransferCounts,
        variable_config: &NetworkVariableConfig,
        values_f64: &[f64],
        values_u64: &[u64],
    ) -> Result<NetworkState, NetworkSetupError> {
        self.setup_network_impl(
            timesteps,
            scenario_indices,
            num_inter_network_transfers,
            Some((variable_config, values_f64, values_u64)),
        )
    }

    fn setup_network_impl(
        &self,
        timesteps: &[Timestep],
        scenario_indices: &[ScenarioIndex],
        num_inter_network_transfers: MultiNetworkTransferCounts,
        variables: Option<(&NetworkVariableConfig, &[f64], &[u64])>,
    ) -> Result<NetworkState, NetworkSetupError> {
        let mut states: Vec<State> = Vec::with_capacity(scenario_indices.len());
        let mut parameter_internal_states: Vec<ParameterStates> = Vec::with_capacity(scenario_indices.len());
        let mut metric_set_internal_states: Vec<_> = Vec::with_capacity(scenario_indices.len());

        for scenario_index in scenario_indices {
            // Initialise node states. Note that storage nodes will have a zero volume at this point.
            let initial_node_states = self.nodes.iter().map(|n| n.default_state()).collect();

            let initial_virtual_storage_states = self.virtual_storage_nodes.iter().map(|n| n.default_state()).collect();

            let state_builder = StateBuilder::new(initial_node_states, self.edges.len())
                .with_virtual_storage_states(initial_virtual_storage_states)
                .with_parameters(&self.parameters)
                .with_inter_network_transfers(num_inter_network_transfers);

            let mut state = state_builder.build();
            // A metric can read this state before the network calculates its first time-step,
            // such as a transfer to an earlier network in a multi-network model. It reads the
            // initial values, at the first time-step.
            if let Some(first) = timesteps.first() {
                state.set_timestep(*first);
            }

            let mut internal_states = ParameterStates::from_collection(&self.parameters, timesteps, scenario_index)?;

            metric_set_internal_states.push(self.metric_sets.iter().map(|p| p.setup()).collect::<Vec<_>>());

            // Apply any variable values before the constant parameters are computed
            if let Some((variable_config, values_f64, values_u64)) = variables {
                variable_config.apply_to_parameter_states(self, values_f64, values_u64, &mut internal_states)?;
            }

            // Calculate parameters that implement `ConstParameter`
            // First we update the simple parameters
            self.parameters
                .compute_const(scenario_index, &mut state, &mut internal_states)?;

            states.push(state);
            parameter_internal_states.push(internal_states);
        }

        Ok(NetworkState {
            states,
            parameter_internal_states,
            metric_set_internal_states,
        })
    }

    pub fn setup_recorders(
        &self,
        domain: &ModelDomain,
        run_metadata: Option<&RunMetadata>,
    ) -> Result<Vec<Option<Box<dyn RecorderInternalState>>>, NetworkRecorderSetupError> {
        let context = RecorderSetupContext {
            domain,
            network: self,
            run_metadata,
        };
        // Setup recorders
        let mut recorder_internal_states = Vec::new();
        for recorder in &self.recorders {
            let initial_state = recorder.setup(context).map_err(|source| NetworkRecorderSetupError {
                name: recorder.name().to_string(),
                source,
            })?;
            recorder_internal_states.push(initial_state);
        }

        Ok(recorder_internal_states)
    }

    /// Check whether a solver config has the required features to run this network.
    pub fn check_solver_features<C>(&self, solver_config: &C) -> bool
    where
        C: SolverConfig,
    {
        let required_features = self.required_features();

        required_features.iter().all(|f| solver_config.features().contains(f))
    }

    /// Check whether a multi-scenario solver config has the required features to run this network.
    pub fn check_multi_scenario_solver_features<C>(&self, solver_config: &C) -> bool
    where
        C: MultiStateSolverConfig,
    {
        let required_features = self.required_features();

        required_features.iter().all(|f| solver_config.features().contains(f))
    }

    pub fn setup_solver<C>(
        &self,
        scenario_indices: &[ScenarioIndex],
        state: &NetworkState,
        solver_config: &C,
    ) -> Result<Vec<Box<C::Solver>>, NetworkSolverSetupError>
    where
        C: SolverConfig,
    {
        if !solver_config.ignore_feature_requirements() && !self.check_solver_features(solver_config) {
            return Err(NetworkSolverSetupError::MissingSolverFeatures);
        }

        let mut solvers = Vec::with_capacity(scenario_indices.len());

        for scenario_index in scenario_indices {
            // Create a solver for each scenario
            let const_values = state.state(scenario_index).get_const_parameter_values();
            let solver = solver_config.setup(self, &const_values)?;
            solvers.push(solver);
        }

        Ok(solvers)
    }

    pub fn setup_multi_scenario_solver<C>(
        &self,
        scenario_indices: &[ScenarioIndex],
        solver_config: &C,
    ) -> Result<Box<C::Solver>, NetworkSolverSetupError>
    where
        C: MultiStateSolverConfig,
    {
        if !solver_config.ignore_feature_requirements() && !self.check_multi_scenario_solver_features(solver_config) {
            return Err(NetworkSolverSetupError::MissingSolverFeatures);
        }
        Ok(solver_config.setup(self, scenario_indices.len())?)
    }

    /// Finalise the run of the network, performing any final calculations and returning
    /// the results from the recorders.
    ///
    /// This method consumes the recorder internal states as they are no longer needed.
    ///
    /// Only recorders which produce a final result will be included in the returned HashMap.
    pub fn finalise(
        &self,
        scenario_indices: &[ScenarioIndex],
        metric_set_states: &mut [Vec<MetricSetState>],
        recorder_internal_states: Vec<Option<Box<dyn RecorderInternalState>>>,
    ) -> Result<NetworkResult, NetworkFinaliseError> {
        // Finally, save new data to the metric set

        for ms_states in metric_set_states.iter_mut() {
            for (metric_set, ms_state) in self.metric_sets.iter().zip(ms_states.iter_mut()) {
                metric_set.finalise(ms_state);
            }
        }

        // Finalise recorders and return results
        let recorder_results = self
            .recorders
            .iter()
            .zip(recorder_internal_states)
            .filter_map(|(recorder, internal_state)| {
                let result = recorder
                    .finalise(self, scenario_indices, metric_set_states, internal_state)
                    .map_err(|source| NetworkRecorderFinaliseError {
                        name: recorder.name().to_string(),
                        source,
                    });

                match result {
                    Err(e) => Some(Err(e)),
                    Ok(None) => None, // No final result
                    Ok(Some(r)) => Some(Ok((recorder.name().to_string(), r))),
                }
            })
            .collect::<Result<HashMap<_, _>, _>>()?;

        Ok(NetworkResult {
            results: Arc::new(recorder_results),
        })
    }

    /// Perform a single timestep mutating the current state.
    pub fn step<S>(
        &self,
        timestep: &Timestep,
        scenario_indices: &[ScenarioIndex],
        solvers: &mut [Box<S>],
        state: &mut NetworkState,
        timings: &mut NetworkTimings,
    ) -> Result<(), NetworkStepError>
    where
        S: Solver,
    {
        scenario_indices
            .iter()
            .zip(state.states.iter_mut())
            .zip(state.parameter_internal_states.iter_mut())
            .zip(state.metric_set_internal_states.iter_mut())
            .zip(solvers)
            .try_for_each(
                |((((scenario_index, current_state), p_internal_states), ms_internal_states), solver)| {
                    let start_p_calc = Instant::now();
                    self.before(
                        timestep,
                        scenario_index,
                        current_state,
                        p_internal_states,
                        timings.component_timings.first_parameter_slot(),
                    )?;

                    // State now contains updated parameter values BUT original network state
                    timings.component_timings.total += start_p_calc.elapsed();

                    // Solve determines the new network state
                    let solve_timings = solver.solve(self, timestep, current_state)?;
                    // State now contains updated parameter values AND updated network state
                    timings.solve += solve_timings;

                    // Now run the "after" method on all components
                    let start_p_after = Instant::now();
                    self.after(
                        timestep,
                        scenario_index,
                        current_state,
                        p_internal_states,
                        ms_internal_states,
                        timings.component_timings.first_parameter_slot(),
                    )?;

                    timings.component_timings.total += start_p_after.elapsed();

                    Ok::<(), NetworkStepError>(())
                },
            )?;

        Ok(())
    }

    /// Perform a single timestep in parallel using Rayon mutating the current state.
    ///
    /// Each scenario's components and solve run together on one thread, so their timings can't
    /// be separated in wall-clock time. If more than one thread is used the `timings` struct is
    /// incremented with the timing information from each scenario, and therefore contains the
    /// total CPU time across all threads rather than wall-clock time. This is recorded in
    /// [`NetworkTimings::summed_over_threads`].
    pub fn step_par<S>(
        &self,
        timestep: &Timestep,
        scenario_indices: &[ScenarioIndex],
        solvers: &mut [Box<S>],
        state: &mut NetworkState,
        timings: &mut NetworkTimings,
    ) -> Result<(), NetworkStepError>
    where
        S: Solver,
    {
        let num_threads = rayon::current_num_threads();
        timings.summed_over_threads |= num_threads > 1;
        timings
            .component_timings
            .reserve_parameter_slots(num_threads, &self.parameters);
        let parameter_slots = timings.component_timings.parameters.as_deref();

        // Collect all the timings from each parallel solve
        let step_times: Vec<_> = scenario_indices
            .par_iter()
            .zip(&mut state.states)
            .zip(&mut state.parameter_internal_states)
            .zip(&mut state.metric_set_internal_states)
            .zip(solvers)
            .map(
                |((((scenario_index, current_state), p_internal_state), ms_internal_state), solver)| {
                    let start_p_calc = Instant::now();
                    self.before(
                        timestep,
                        scenario_index,
                        current_state,
                        p_internal_state,
                        lock_parameter_slot(parameter_slots).as_deref_mut(),
                    )
                    .unwrap();

                    // State now contains updated parameter values BUT original network state
                    let mut parameter_calculation = start_p_calc.elapsed();

                    // Solve determines the new network state
                    let solve_timings = solver.solve(self, timestep, current_state).unwrap();
                    // State now contains updated parameter values AND updated network state

                    // Now run the "after" method on all components
                    let start_p_after = Instant::now();
                    self.after(
                        timestep,
                        scenario_index,
                        current_state,
                        p_internal_state,
                        ms_internal_state,
                        lock_parameter_slot(parameter_slots).as_deref_mut(),
                    )
                    .unwrap();

                    parameter_calculation += start_p_after.elapsed();

                    (parameter_calculation, solve_timings)
                },
            )
            .collect();

        // Add them all together
        for (parameter_calculation, solve_timings) in step_times.into_iter() {
            timings.component_timings.total += parameter_calculation;
            timings.solve += solve_timings;
        }

        Ok(())
    }

    /// Perform a single timestep with a multi1-state solver mutating the current state.
    ///
    /// The component calculations of all scenarios run in parallel before and after the solve,
    /// and their total timings are the wall-clock time of each parallel phase.
    pub(crate) fn step_multi_scenario<S>(
        &self,
        timestep: &Timestep,
        scenario_indices: &[ScenarioIndex],
        solver: &mut Box<S>,
        state: &mut NetworkState,
        timings: &mut NetworkTimings,
    ) -> Result<(), NetworkStepError>
    where
        S: MultiStateSolver,
    {
        timings
            .component_timings
            .reserve_parameter_slots(rayon::current_num_threads(), &self.parameters);

        // First compute all the updated state
        let start_p_calc = Instant::now();
        let parameter_slots = timings.component_timings.parameters.as_deref();
        scenario_indices
            .par_iter()
            .zip(&mut state.states)
            .zip(&mut state.parameter_internal_states)
            .for_each(|((scenario_index, current_state), p_internal_states)| {
                self.before(
                    timestep,
                    scenario_index,
                    current_state,
                    p_internal_states,
                    lock_parameter_slot(parameter_slots).as_deref_mut(),
                )
                .unwrap();
                // State now contains updated parameter values BUT original network state
            });
        timings.component_timings.total += start_p_calc.elapsed();

        // Now solve all the LPs simultaneously

        let solve_timings = solver.solve(self, timestep, &mut state.states).unwrap();
        // State now contains updated parameter values AND updated network state
        timings.solve += solve_timings;

        // Now run the "after" method on all components
        let start_p_after = Instant::now();
        let parameter_slots = timings.component_timings.parameters.as_deref();
        scenario_indices
            .par_iter()
            .zip(&mut state.states)
            .zip(&mut state.parameter_internal_states)
            .zip(&mut state.metric_set_internal_states)
            .for_each(
                |(((scenario_index, current_state), p_internal_states), ms_internal_states)| {
                    self.after(
                        timestep,
                        scenario_index,
                        current_state,
                        p_internal_states,
                        ms_internal_states,
                        lock_parameter_slot(parameter_slots).as_deref_mut(),
                    )
                    .unwrap();
                },
            );
        timings.component_timings.total += start_p_after.elapsed();

        Ok(())
    }

    /// Calculate the set of [`SolverFeatures`] required to correctly run this network.
    pub fn required_features(&self) -> HashSet<SolverFeatures> {
        let mut features = HashSet::new();

        // Aggregated node feature required if there are any aggregated nodes
        if !self.aggregated_nodes.is_empty() {
            features.insert(SolverFeatures::AggregatedNode);
        }

        // Aggregated node factors required if any aggregated node has factors defined.
        if self.aggregated_nodes.iter().any(|n| n.has_factors()) {
            features.insert(SolverFeatures::AggregatedNodeFactors);
        }

        // Aggregated node dynamic factors required if any aggregated node has dynamic factors defined.
        if self
            .aggregated_nodes
            .iter()
            .any(|n| n.has_factors() && !n.has_const_factors())
        {
            features.insert(SolverFeatures::AggregatedNodeDynamicFactors);
        }

        // Aggregated nodes with exclusivities require the MutualExclusivity feature.
        if self.aggregated_nodes.iter().any(|n| n.has_exclusivity()) {
            features.insert(SolverFeatures::MutualExclusivity);
        }

        // The presence of any virtual storage node requires the VirtualStorage feature.
        if !self.virtual_storage_nodes.is_empty() {
            features.insert(SolverFeatures::VirtualStorage);
        }

        features
    }

    /// Undertake calculations for network components before solve.
    ///
    /// This method iterates through the network components (nodes, parameters, etc) to perform
    /// pre-solve calculations. For nodes this can be adjustments to storage volume (e.g. to
    /// set initial volume). For parameters this involves computing the current value for the
    /// the timestep. The `state` object is progressively updated with these values during this
    /// method.
    fn before(
        &self,
        timestep: &Timestep,
        scenario_index: &ScenarioIndex,
        state: &mut State,
        internal_states: &mut ParameterStates,
        p_timings: Option<&mut ParameterTimings>,
    ) -> Result<(), NetworkStepError> {
        state.set_calculation_phase(CalculationPhase::Before);
        state.set_timestep(*timestep);

        // First we update the simple parameters
        self.parameters
            .compute_simple(timestep, scenario_index, state, internal_states)?;

        // Next run "before" on nodes and virtual nodes
        for n in &self.nodes {
            n.before(timestep, state)
                .map_err(|source| NetworkStepError::NodeBeforeError {
                    name: n.name().to_string(),
                    sub_name: n.sub_name().to_string(),
                    source,
                })?;
        }

        for vs in &self.virtual_storage_nodes {
            vs.before(timestep, state)
                .map_err(|source| NetworkStepError::VirtualStorageBeforeError {
                    name: vs.name().to_string(),
                    sub_name: vs.sub_name().to_string(),
                    source,
                })?;
        }

        // Now we can compute the general parameters that may depend on node state.
        self.parameters
            .before_general(timestep, scenario_index, self, state, internal_states, p_timings)
            .map_err(|source| NetworkStepError::GeneralParameterCalculationError(Box::new(source)))?;

        Ok(())
    }

    /// Undertake "after" for network components after solve.
    ///
    /// This method iterates through the network components (nodes, parameters, etc) to perform
    /// post-solve calculations. For nodes this can be adjustments to storage volume (e.g. to
    /// set initial volume). For parameters this involves computing the "after" value for
    /// the timestep. The `state` object is progressively updated with these values during this
    /// method.
    fn after(
        &self,
        timestep: &Timestep,
        scenario_index: &ScenarioIndex,
        state: &mut State,
        internal_states: &mut ParameterStates,
        metric_set_states: &mut [MetricSetState],
        p_timings: Option<&mut ParameterTimings>,
    ) -> Result<(), NetworkStepError> {
        state.set_calculation_phase(CalculationPhase::After);

        // No "after" on nodes and virtual nodes

        // Now we can compute the general parameters that may depend on node state.
        self.parameters
            .after_general(timestep, scenario_index, self, state, internal_states, p_timings)
            .map_err(|source| NetworkStepError::GeneralParameterCalculationError(Box::new(source)))?;

        // Finally, save new data to the metric set
        for (metric_set, ms_state) in self.metric_sets.iter().zip(metric_set_states.iter_mut()) {
            metric_set
                .save(timestep, scenario_index, self, state, ms_state)
                .map_err(|source| NetworkStepError::MetricSetSaveError {
                    name: metric_set.name().to_string(),
                    source,
                })?;
        }

        Ok(())
    }

    pub fn save_recorders(
        &self,
        timestep: &Timestep,
        scenario_indices: &[ScenarioIndex],
        state: &NetworkState,
        recorder_internal_states: &mut [Option<Box<dyn RecorderInternalState>>],
        timings: &mut NetworkTimings,
    ) -> Result<(), NetworkRecorderSaveError> {
        let start = Instant::now();
        for (recorder, internal_state) in self.recorders.iter().zip(recorder_internal_states) {
            recorder
                .save(
                    timestep,
                    scenario_indices,
                    self,
                    &state.states,
                    &state.metric_set_internal_states,
                    internal_state,
                )
                .map_err(|source| NetworkRecorderSaveError {
                    name: recorder.name().to_string(),
                    source,
                })?;
        }
        timings.recorder_saving += start.elapsed();
        Ok(())
    }

    /// Wait until all recorder output queued by prior saves has been flushed.
    pub fn flush_recorders(
        &self,
        recorder_internal_states: &mut [Option<Box<dyn RecorderInternalState>>],
    ) -> Result<(), NetworkRecorderSaveError> {
        for (recorder, internal_state) in self.recorders.iter().zip(recorder_internal_states) {
            recorder
                .flush(internal_state)
                .map_err(|source| NetworkRecorderSaveError {
                    name: recorder.name().to_string(),
                    source,
                })?;
        }
        Ok(())
    }

    /// Get an [`Edge`] from an edge's index
    pub fn get_edge(&self, index: &EdgeIndex) -> Option<&Edge> {
        self.edges.get(index.0)
    }

    /// Get an [`EdgeIndex`] from connecting node indices.
    pub fn get_edge_index(&self, from_node_index: NodeIndex, to_node_index: NodeIndex) -> Option<EdgeIndex> {
        self.edges
            .iter()
            .find(|edge| edge.from_node_index == from_node_index && edge.to_node_index == to_node_index)
            .map(|edge| edge.index())
    }
    /// Get a Node from a node's name
    pub fn get_node_index_by_name(&self, name: &str, sub_name: &str) -> Option<NodeIndex> {
        self.get_node_by_name(name, sub_name).map(|n| n.index())
    }

    /// Get a Node from a node's index
    pub fn get_node(&self, index: &NodeIndex) -> Option<&Node> {
        self.nodes.get(*index.deref())
    }

    /// Get a Node from a node's index
    pub fn get_node_mut(&mut self, index: &NodeIndex) -> Option<&mut Node> {
        self.nodes.get_mut(*index.deref())
    }

    /// Get a Node from a node's name
    pub fn get_node_by_name(&self, name: &str, sub_name: &str) -> Option<&Node> {
        self.nodes.iter().find(|&n| n.full_name() == (name, sub_name))
    }

    /// Get a NodeIndex from a node's name
    pub fn get_mut_node_by_name(&mut self, name: &str, sub_name: &str) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.full_name() == (name, sub_name))
    }

    /// Get an [`AggregatedNode`] from its index.
    pub fn get_aggregated_node(&self, index: &AggregatedNodeIndex) -> Option<&AggregatedNode> {
        self.aggregated_nodes.get(index.0)
    }

    /// Get a `AggregatedNode` from a node's name
    pub fn get_aggregated_node_by_name(&self, name: &str, sub_name: &str) -> Option<&AggregatedNode> {
        self.aggregated_nodes
            .iter()
            .find(|&n| n.full_name() == (name, sub_name))
    }

    pub fn get_mut_aggregated_node_by_name(&mut self, name: &str, sub_name: &str) -> Option<&mut AggregatedNode> {
        self.aggregated_nodes
            .iter_mut()
            .find(|n| n.full_name() == (name, sub_name))
    }

    /// Get a `AggregatedNodeIndex` from a node's name
    pub fn get_aggregated_node_index_by_name(&self, name: &str, sub_name: &str) -> Option<AggregatedNodeIndex> {
        self.get_aggregated_node_by_name(name, sub_name).map(|n| n.index())
    }

    /// Get a `&AggregatedStorageNode` from a node's name
    pub fn get_aggregated_storage_node(&self, index: AggregatedStorageNodeIndex) -> Option<&AggregatedStorageNode> {
        self.aggregated_storage_nodes.get(index.0)
    }

    /// Get a `&AggregatedStorageNode` from a node's name
    pub fn get_aggregated_storage_node_by_name(&self, name: &str, sub_name: &str) -> Option<&AggregatedStorageNode> {
        self.aggregated_storage_nodes
            .iter()
            .find(|&n| n.full_name() == (name, sub_name))
    }

    /// Get a `AggregatedStorageNodeIndex` from a node's name
    pub fn get_aggregated_storage_node_index_by_name(
        &self,
        name: &str,
        sub_name: &str,
    ) -> Option<AggregatedStorageNodeIndex> {
        self.get_aggregated_storage_node_by_name(name, sub_name)
            .map(|n| n.index())
    }

    pub fn get_mut_aggregated_storage_node_by_name(
        &mut self,
        name: &str,
        sub_name: &str,
    ) -> Option<&mut AggregatedStorageNode> {
        self.aggregated_storage_nodes
            .iter_mut()
            .find(|n| n.full_name() == (name, sub_name))
    }

    /// Get a `VirtualStorageNode` from a node's name
    pub fn get_virtual_storage_node(&self, index: &VirtualStorageIndex) -> Option<&VirtualStorageNode> {
        self.virtual_storage_nodes.get(index.0)
    }

    /// Get a `VirtualStorageNode` from a node's name
    pub fn get_virtual_storage_node_by_name(&self, name: &str, sub_name: &str) -> Option<&VirtualStorageNode> {
        self.virtual_storage_nodes
            .iter()
            .find(|&n| n.full_name() == (name, sub_name))
    }

    /// Get a `VirtualStorageNode` from a node's name
    pub fn get_mut_virtual_storage_node_by_name(
        &mut self,
        name: &str,
        sub_name: &str,
    ) -> Option<&mut VirtualStorageNode> {
        self.virtual_storage_nodes
            .iter_mut()
            .find(|n| n.full_name() == (name, sub_name))
    }

    /// Get a `VirtualStorageNode` from a node's name
    pub fn get_virtual_storage_node_index_by_name(&self, name: &str, sub_name: &str) -> Option<VirtualStorageIndex> {
        self.get_virtual_storage_node_by_name(name, sub_name).map(|n| n.index())
    }

    /// Get a `Parameter` from a parameter's name
    pub fn get_parameter(&self, index: ParameterIndex<f64>) -> Option<&dyn parameters::Parameter> {
        self.parameters.get_f64(index)
    }

    /// Get a `Parameter` from a parameter's name
    pub fn get_parameter_by_name(&self, name: &ParameterName) -> Option<&dyn parameters::Parameter> {
        self.parameters.get_f64_by_name(name)
    }

    /// Get a `ParameterIndex` from a parameter's name
    pub fn get_parameter_index_by_name(&self, name: &ParameterName) -> Option<ParameterIndex<f64>> {
        self.parameters.get_f64_index_by_name(name)
    }

    /// Get a `Parameter<usize>` from its index.
    pub fn get_index_parameter(&self, index: ParameterIndex<u64>) -> Option<&dyn parameters::Parameter> {
        self.parameters.get_u64(index)
    }

    /// Get a `IndexParameter` from a parameter's name
    pub fn get_index_parameter_by_name(&self, name: &ParameterName) -> Option<&dyn parameters::Parameter> {
        self.parameters.get_u64_by_name(name)
    }

    /// Get a `IndexParameterIndex` from a parameter's name
    pub fn get_index_parameter_index_by_name(&self, name: &ParameterName) -> Option<ParameterIndex<u64>> {
        self.parameters.get_u64_index_by_name(name)
    }

    /// Get a `MultiValueParameterIndex` from a parameter's name
    pub fn get_multi_valued_parameter(&self, index: &ParameterIndex<MultiValue>) -> Option<&dyn parameters::Parameter> {
        self.parameters.get_multi(index)
    }

    /// Get a `MultiValueParameterIndex` from a parameter's name
    pub fn get_multi_valued_parameter_index_by_name(&self, name: &ParameterName) -> Option<ParameterIndex<MultiValue>> {
        self.parameters.get_multi_index_by_name(name)
    }

    /// Get a `RecorderIndex` from a recorder's name
    pub fn get_recorder_by_name(&self, name: &str) -> Option<&dyn recorders::Recorder> {
        self.recorders.iter().find(|r| r.name() == name).map(|r| r.as_ref())
    }

    pub fn get_recorder_index_by_name(&self, name: &str) -> Option<RecorderIndex> {
        self.recorders
            .iter()
            .position(|r| r.name() == name)
            .map(RecorderIndex::new)
    }

    /// Add a [`MetricSet`] to the network.
    pub fn add_metric_set(&mut self, metric_set: MetricSet) -> Result<MetricSetIndex, NetworkError> {
        if self.get_metric_set_by_name(metric_set.name()).is_ok() {
            return Err(NetworkError::MetricSetNameAlreadyExists(metric_set.name().to_string()));
        }

        let metric_set_idx = MetricSetIndex::new(self.metric_sets.len());
        self.metric_sets.push(metric_set);
        Ok(metric_set_idx)
    }

    /// Get a [`MetricSet`] from its index.
    pub fn get_metric_set(&self, index: MetricSetIndex) -> Option<&MetricSet> {
        self.metric_sets.get(*index)
    }

    /// Get a ['MetricSet'] by its name.
    pub fn get_metric_set_by_name(&self, name: &str) -> Result<&MetricSet, NetworkError> {
        self.metric_sets
            .iter()
            .find(|&m| m.name() == name)
            .ok_or(NetworkError::MetricSetNotFound(name.to_string()))
    }

    /// Get a ['MetricSetIndex'] by its name.
    pub fn get_metric_set_index_by_name(&self, name: &str) -> Result<MetricSetIndex, NetworkError> {
        match self.metric_sets.iter().position(|m| m.name() == name) {
            Some(idx) => Ok(MetricSetIndex::new(idx)),
            None => Err(NetworkError::MetricSetNotFound(name.to_string())),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash)]
pub struct UnresolvedEdge {
    from: UnresolvedNode,
    to: UnresolvedNode,
}

impl UnresolvedEdge {
    pub fn new(from: UnresolvedNode, to: UnresolvedNode) -> Self {
        Self { from, to }
    }
}

impl Display for UnresolvedEdge {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} -> {}", self.from, self.to)
    }
}

/// An index to a regular node type.
#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Debug, Hash)]
pub struct NodeIndex(usize);

impl Deref for NodeIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for NodeIndex {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Debug, Hash)]
pub struct EdgeIndex(usize);

impl Deref for EdgeIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for EdgeIndex {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Hash, Debug)]
pub struct AggregatedNodeIndex(usize);

impl Deref for AggregatedNodeIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for AggregatedNodeIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Hash, Debug)]
pub struct AggregatedStorageNodeIndex(usize);

impl Deref for AggregatedStorageNodeIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for AggregatedStorageNodeIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Debug, Hash)]
pub struct VirtualStorageIndex(usize);

impl Deref for VirtualStorageIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for VirtualStorageIndex {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub struct RecorderIndex(usize);

impl RecorderIndex {
    pub fn new(idx: usize) -> Self {
        Self(idx)
    }
}

impl Deref for RecorderIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for RecorderIndex {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Debug)]
pub struct MetricSetIndex(usize);

impl MetricSetIndex {
    pub fn new(idx: usize) -> Self {
        Self(idx)
    }
}

impl Deref for MetricSetIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for MetricSetIndex {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A helper struct for building a network. This struct contains look-ups and references
/// for resolving names and other unresolved references during the build process.
#[derive(Debug)]
pub struct ResolutionMaps {
    pub nodes: HashMap<UnresolvedNode, NodeIndex>,
    /// The edges incoming to each node.
    pub incoming_edges: HashMap<NodeIndex, Vec<EdgeIndex>>,
    /// The edges outgoing from each node.
    pub outgoing_edges: HashMap<NodeIndex, Vec<EdgeIndex>>,
    pub parameters_f64: HashMap<ParameterName, ParameterIndex<f64>>,
    pub parameters_u64: HashMap<ParameterName, ParameterIndex<u64>>,
    pub parameters_multi: HashMap<ParameterName, ParameterIndex<MultiValue>>,
    /// The index associated with the unresolved virtual storage node names.
    pub virtual_storage_node: HashMap<UnresolvedNode, VirtualStorageIndex>,
    /// The virtual storage nodes associated with each node index. This is used to resolve the
    /// virtual storage nodes after the regular nodes have been resolved.
    /// The virtual storage nodes each node belongs to, with the node's factor in each.
    pub virtual_storage_associated_nodes: HashMap<NodeIndex, Vec<(VirtualStorageIndex, f64)>>,
    /// The index associated with the unresolved aggregated node names.
    pub aggregated_nodes: HashMap<UnresolvedNode, AggregatedNodeIndex>,
    /// The index associated with the unresolved aggregated storage node names.
    pub aggregated_storage_nodes: HashMap<UnresolvedNode, AggregatedStorageNodeIndex>,
    /// The index associated with each unresolved edge.
    pub edges: HashMap<UnresolvedEdge, EdgeIndex>,
    /// The model domain
    pub domain: ModelDomain,
    /// Inter-network transfer indices
    pub inter_network_transfers: HashMap<String, MultiNetworkTransferRef>,
    /// The index associated wit heach metric set
    pub metric_sets: HashMap<String, MetricSetIndex>,
    /// The parameters each node attribute is calculated from, directly or through other
    /// attributes.
    pub attribute_parameters: HashMap<DependentAttribute, Vec<ParameterName>>,
}

impl ResolutionMaps {
    pub fn new(domain: ModelDomain) -> Self {
        Self {
            nodes: Default::default(),
            incoming_edges: Default::default(),
            outgoing_edges: Default::default(),
            parameters_f64: Default::default(),
            parameters_u64: Default::default(),
            parameters_multi: Default::default(),
            virtual_storage_node: Default::default(),
            virtual_storage_associated_nodes: Default::default(),
            aggregated_nodes: Default::default(),
            aggregated_storage_nodes: Default::default(),
            edges: Default::default(),
            domain,
            inter_network_transfers: Default::default(),
            metric_sets: Default::default(),
            attribute_parameters: Default::default(),
        }
    }

    /// Check that every parameter that a node attribute is calculated from has been built.
    ///
    /// A metric that reads a node's constraint or cost calls this as it resolves. Otherwise a
    /// parameter reading the metric in the 'before' phase could be built, and so calculated,
    /// before the parameter that sets the constraint, and would read that parameter's value from
    /// the previous time-step. Returning [`MetricF64ResolutionError::ParameterNotFound`] makes the
    /// reading parameter wait. A consumer in the 'after' phase reads the attribute once every
    /// 'before' value is calculated, so it does not wait.
    ///
    /// `node` names the node in the error.
    pub fn require_attribute_parameters(
        &self,
        attribute: DependentAttribute,
        node: &UnresolvedNode,
        consumer_phase: MetricConsumerPhase,
    ) -> Result<(), MetricF64ResolutionError> {
        if consumer_phase == MetricConsumerPhase::After {
            return Ok(());
        }
        for name in self.attribute_parameters.get(&attribute).into_iter().flatten() {
            if !self.parameters_f64.contains_key(name)
                && !self.parameters_u64.contains_key(name)
                && !self.parameters_multi.contains_key(name)
            {
                return Err(MetricF64ResolutionError::ParameterNotFound {
                    parameter: name.clone(),
                    attribute: Some(attribute.describe(node).into()),
                });
            }
        }
        Ok(())
    }
}

/// The sub-name of the parameters that [`NetworkBuilder`] adds to calculate a node attribute
/// before the network is solved.
const BEFORE_SOLVE_SUB_NAME: &str = "before-solve";

/// An attribute of a node that can be calculated from the 'before' values of parameters.
///
/// A virtual storage node's cost is a dependent attribute even where it can't be read, since a
/// node's cost can be calculated from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DependentAttribute {
    NodeMinFlow(NodeIndex),
    NodeMaxFlow(NodeIndex),
    NodeMinVolume(NodeIndex),
    NodeMaxVolume(NodeIndex),
    NodeCost(NodeIndex),
    AggregatedNodeMinFlow(AggregatedNodeIndex),
    AggregatedNodeMaxFlow(AggregatedNodeIndex),
    AggregatedStorageNodeMinVolume(AggregatedStorageNodeIndex),
    AggregatedStorageNodeMaxVolume(AggregatedStorageNodeIndex),
    VirtualStorageMinVolume(VirtualStorageIndex),
    VirtualStorageMaxVolume(VirtualStorageIndex),
    VirtualStorageCost(VirtualStorageIndex),
}

impl DependentAttribute {
    /// Describe the attribute of `node`, which this attribute belongs to, for an error message.
    fn describe(&self, node: &UnresolvedNode) -> String {
        let (attribute, kind) = match self {
            Self::NodeMinFlow(_) => ("MinFlow", "node"),
            Self::NodeMaxFlow(_) => ("MaxFlow", "node"),
            Self::NodeMinVolume(_) => ("MinVolume", "node"),
            Self::NodeMaxVolume(_) => ("MaxVolume", "node"),
            Self::NodeCost(_) => ("Cost", "node"),
            Self::AggregatedNodeMinFlow(_) => ("MinFlow", "aggregated node"),
            Self::AggregatedNodeMaxFlow(_) => ("MaxFlow", "aggregated node"),
            Self::AggregatedStorageNodeMinVolume(_) => ("MinVolume", "aggregated storage node"),
            Self::AggregatedStorageNodeMaxVolume(_) => ("MaxVolume", "aggregated storage node"),
            Self::VirtualStorageMinVolume(_) => ("MinVolume", "virtual storage node"),
            Self::VirtualStorageMaxVolume(_) => ("MaxVolume", "virtual storage node"),
            Self::VirtualStorageCost(_) => ("Cost", "virtual storage node"),
        };
        format!("{attribute} of {kind} `{node}`")
    }
}

/// What a [`DependentAttribute`] is directly calculated from.
#[derive(Debug, Clone, PartialEq)]
pub enum AttributeDependency {
    /// The 'before' value of a parameter.
    Parameter(ParameterName),
    /// Another attribute, which may itself be calculated from parameters.
    Attribute(DependentAttribute),
}

/// Find every parameter each attribute is calculated from, directly or through other attributes.
///
/// An attribute calculated from itself, through other attributes, can't be evaluated, so this
/// returns that cycle as the error, starting and ending with the same attribute.
fn flatten_attribute_dependencies(
    direct: &HashMap<DependentAttribute, Vec<AttributeDependency>>,
) -> Result<HashMap<DependentAttribute, Vec<ParameterName>>, Vec<DependentAttribute>> {
    fn visit(
        attribute: DependentAttribute,
        direct: &HashMap<DependentAttribute, Vec<AttributeDependency>>,
        path: &mut Vec<DependentAttribute>,
        flattened: &mut HashMap<DependentAttribute, Vec<ParameterName>>,
    ) -> Result<Vec<ParameterName>, Vec<DependentAttribute>> {
        if let Some(parameters) = flattened.get(&attribute) {
            return Ok(parameters.clone());
        }
        if let Some(start) = path.iter().position(|a| *a == attribute) {
            let mut cycle = path[start..].to_vec();
            cycle.push(attribute);
            return Err(cycle);
        }
        path.push(attribute);
        let mut parameters = Vec::new();
        for dependency in direct.get(&attribute).into_iter().flatten() {
            match dependency {
                AttributeDependency::Parameter(name) => parameters.push(name.clone()),
                AttributeDependency::Attribute(other) => {
                    parameters.extend(visit(*other, direct, path, flattened)?);
                }
            }
        }
        let mut seen = HashSet::new();
        parameters.retain(|name| seen.insert(name.clone()));
        path.pop();
        flattened.insert(attribute, parameters.clone());
        Ok(parameters)
    }

    let mut flattened = HashMap::new();
    for attribute in direct.keys() {
        visit(*attribute, direct, &mut Vec::new(), &mut flattened)?;
    }
    Ok(flattened)
}

type NodeEdgeMap = HashMap<NodeIndex, Vec<EdgeIndex>>;

/// Errors returned by [`NetworkBuilder`]
#[derive(Debug, Error)]
pub enum NetworkBuildError {
    #[error("A node attribute is calculated from itself, so it can't be evaluated: {cycle}.")]
    CircularAttributeReference { cycle: String },
    #[error("Duplicate node names found: {name}")]
    DuplicateNodeName { name: UnresolvedNode },
    #[error("Duplicate parameter names found: {name}")]
    DuplicateParameterName { name: ParameterName },
    #[error("Duplicate aggregated node names found: {name}")]
    DuplicateAggregatedNodeName { name: UnresolvedNode },
    #[error("Duplicate metric set names found: {name}")]
    DuplicateMetricSetName { name: String },
    #[error("Duplicate edge found: {edge}")]
    DuplicateEdge { edge: Box<UnresolvedEdge> },
    #[error("Node `{name}` not found while resolving edge: {edge}")]
    NodeNotFoundForEdge {
        name: UnresolvedNode,
        edge: Box<UnresolvedEdge>,
    },
    #[error("Node `{name}` not found while resolving virtual storage: {virtual_storage}")]
    NodeNotFoundForVirtualStorage {
        name: UnresolvedNode,
        virtual_storage: UnresolvedNode,
    },
    #[error("Error building node `{name}`.")]
    NodeBuilderError {
        name: UnresolvedNode,
        #[source]
        source: Box<NodeBuilderError>,
    },
    #[error("Cannot connect a node to itself: `{name}`")]
    NodeConnectToSelf { name: UnresolvedNode },
    #[error("Error building aggregated node `{name}`.")]
    AggregatedNodeBuilderError {
        name: UnresolvedNode,
        #[source]
        source: Box<AggregatedNodeBuilderError>,
    },
    #[error("Error building aggregated storage node `{name}`.")]
    AggregatedStorageNodeBuilderError {
        name: UnresolvedNode,
        #[source]
        source: Box<AggregatedStorageNodeBuilderError>,
    },
    #[error("Error building virtual storage node `{name}`.")]
    VirtualStorageNodeBuilderError {
        name: UnresolvedNode,
        #[source]
        source: Box<VirtualStorageNodeBuilderError>,
    },
    #[error("Error building recorder `{name}`.")]
    RecorderBuilderError {
        name: String,
        #[source]
        source: Box<RecorderBuilderError>,
    },
    #[error("Error building metric set `{name}`.")]
    MetricSetBuilderError {
        name: String,
        #[source]
        source: Box<MetricSetBuilderError>,
    },
    #[error("Parameter collection build error.")]
    ParameterCollectionBuildError(#[from] Box<ParameterCollectionBuilderError>),
}

/// A builder for [`Network`].
///
/// This is the only way to construct a [`Network`] instance.
#[derive(Default, Debug)]
pub struct NetworkBuilder {
    nodes: Vec<NodeBuilder>,
    virtual_storage_nodes: Vec<VirtualStorageNodeBuilder>,
    edges: Vec<UnresolvedEdge>,
    parameters: ParameterCollectionBuilder,
    aggregated_nodes: Vec<AggregatedNodeBuilder>,
    aggregated_storage_nodes: Vec<AggregatedStorageNodeBuilder>,
    recorders: Vec<Box<dyn RecorderBuilder>>,
    metric_sets: Vec<MetricSetBuilder>,
}

impl NetworkBuilder {
    /// Add an input node to the network builder.
    pub fn node(&mut self, node: NodeBuilder) -> &mut Self {
        self.nodes.push(node);
        self
    }

    /// Get a reference to an existing node builder by name and sub-name, if it exists.
    pub fn node_builder(&mut self, name: &UnresolvedNode) -> Option<&mut NodeBuilder> {
        self.nodes.iter_mut().find(|n| n.name() == name)
    }

    /// Add a virtual storage node to the network builder.
    pub fn virtual_storage_node(&mut self, vs_node: VirtualStorageNodeBuilder) -> &mut Self {
        self.virtual_storage_nodes.push(vs_node);
        self
    }

    /// Connect two nodes together
    pub fn connect<N1: Into<UnresolvedNode>, N2: Into<UnresolvedNode>>(&mut self, from: N1, to: N2) -> &mut Self {
        self.edges.push(UnresolvedEdge {
            from: from.into(),
            to: to.into(),
        });
        self
    }

    /// Add an aggregated node to the network builder.
    pub fn agg_node(&mut self, agg_node: AggregatedNodeBuilder) -> &mut Self {
        self.aggregated_nodes.push(agg_node);
        self
    }

    pub fn agg_storage_node(&mut self, agg_storage_node: AggregatedStorageNodeBuilder) -> &mut Self {
        self.aggregated_storage_nodes.push(agg_storage_node);
        self
    }

    pub fn parameters(&mut self) -> &mut ParameterCollectionBuilder {
        &mut self.parameters
    }

    pub fn recorder(&mut self, recorder: Box<dyn RecorderBuilder>) -> &mut Self {
        self.recorders.push(recorder);
        self
    }

    pub fn metric_set(&mut self, metric_set: MetricSetBuilder) -> &mut Self {
        self.metric_sets.push(metric_set);
        self
    }

    fn node_index_map(&self) -> Result<HashMap<UnresolvedNode, NodeIndex>, NetworkBuildError> {
        // Build the NodeIndex map checking for any duplicate node names.
        let mut node_index_map: HashMap<UnresolvedNode, NodeIndex> = HashMap::with_capacity(self.nodes.len());

        for (i, nb) in self.nodes.iter().enumerate() {
            let unresolved_node = nb.name();
            if node_index_map.contains_key(unresolved_node) {
                return Err(NetworkBuildError::DuplicateNodeName {
                    name: unresolved_node.clone(),
                });
            }
            node_index_map.insert(unresolved_node.clone(), NodeIndex(i));
        }

        Ok(node_index_map)
    }

    fn edge_index_map(&self) -> Result<HashMap<UnresolvedEdge, EdgeIndex>, NetworkBuildError> {
        let mut edge_index_map: HashMap<UnresolvedEdge, EdgeIndex> = HashMap::with_capacity(self.edges.len());

        for (i, edge) in self.edges.iter().enumerate() {
            let unresolved_edge = edge.clone();
            if edge_index_map.contains_key(&unresolved_edge) {
                return Err(NetworkBuildError::DuplicateEdge {
                    edge: Box::new(unresolved_edge),
                });
            }
            edge_index_map.insert(unresolved_edge, EdgeIndex(i));
        }

        Ok(edge_index_map)
    }

    fn node_edge_maps(
        &self,
        node_indices: &HashMap<UnresolvedNode, NodeIndex>,
    ) -> Result<(NodeEdgeMap, NodeEdgeMap), NetworkBuildError> {
        let mut incoming: NodeEdgeMap = HashMap::with_capacity(self.nodes.len());
        let mut outgoing: NodeEdgeMap = HashMap::with_capacity(self.nodes.len());

        for (i, edge) in self.edges.iter().enumerate() {
            let ei = EdgeIndex(i);

            let from_node_index =
                node_indices
                    .get(&edge.from)
                    .ok_or_else(|| NetworkBuildError::NodeNotFoundForEdge {
                        name: edge.from.clone(),
                        edge: Box::new(edge.clone()),
                    })?;

            let to_node_index = node_indices
                .get(&edge.to)
                .ok_or_else(|| NetworkBuildError::NodeNotFoundForEdge {
                    name: edge.to.clone(),
                    edge: Box::new(edge.clone()),
                })?;

            // Self connections are forbidden.
            if from_node_index == to_node_index {
                return Err(NetworkBuildError::NodeConnectToSelf { name: edge.to.clone() });
            }

            outgoing.entry(*from_node_index).or_default().push(ei);
            incoming.entry(*to_node_index).or_default().push(ei);
        }

        Ok((incoming, outgoing))
    }

    fn aggregated_node_map(&self) -> Result<HashMap<UnresolvedNode, AggregatedNodeIndex>, NetworkBuildError> {
        let mut agg_node_index_map: HashMap<UnresolvedNode, AggregatedNodeIndex> =
            HashMap::with_capacity(self.nodes.len());
        for (i, nb) in self.aggregated_nodes.iter().enumerate() {
            let unresolved_node = nb.name();
            if agg_node_index_map.contains_key(unresolved_node) {
                return Err(NetworkBuildError::DuplicateAggregatedNodeName {
                    name: unresolved_node.clone(),
                });
            }

            agg_node_index_map.insert(unresolved_node.clone(), AggregatedNodeIndex(i));
        }

        Ok(agg_node_index_map)
    }

    fn aggregated_storage_node_map(
        &self,
    ) -> Result<HashMap<UnresolvedNode, AggregatedStorageNodeIndex>, NetworkBuildError> {
        let mut agg_node_index_map: HashMap<UnresolvedNode, AggregatedStorageNodeIndex> =
            HashMap::with_capacity(self.nodes.len());
        for (i, nb) in self.aggregated_storage_nodes.iter().enumerate() {
            let unresolved_node = nb.name();
            if agg_node_index_map.contains_key(unresolved_node) {
                return Err(NetworkBuildError::DuplicateAggregatedNodeName {
                    name: unresolved_node.clone(),
                });
            }

            agg_node_index_map.insert(unresolved_node.clone(), AggregatedStorageNodeIndex(i));
        }

        Ok(agg_node_index_map)
    }

    fn virtual_storage_node_map(&self) -> Result<HashMap<UnresolvedNode, VirtualStorageIndex>, NetworkBuildError> {
        let mut vs_node_index_map: HashMap<UnresolvedNode, VirtualStorageIndex> =
            HashMap::with_capacity(self.nodes.len());
        for (i, nb) in self.virtual_storage_nodes.iter().enumerate() {
            let unresolved_node = nb.name();
            if vs_node_index_map.contains_key(unresolved_node) {
                return Err(NetworkBuildError::DuplicateAggregatedNodeName {
                    name: unresolved_node.clone(),
                });
            }

            vs_node_index_map.insert(unresolved_node.clone(), VirtualStorageIndex(i));
        }

        Ok(vs_node_index_map)
    }

    /// Compute a map of [`NodeIndex`] to the associated [`VirtualStorageNode`]s. This is used
    /// to build the backward reference from nodes to VS nodes.
    fn node_associated_vs_nodes(
        &self,
        node_indices: &HashMap<UnresolvedNode, NodeIndex>,
    ) -> Result<HashMap<NodeIndex, Vec<(VirtualStorageIndex, f64)>>, NetworkBuildError> {
        let mut vs_associated_nodes: HashMap<NodeIndex, Vec<(VirtualStorageIndex, f64)>> =
            HashMap::with_capacity(self.nodes.len());
        for (i, vs) in self.virtual_storage_nodes.iter().enumerate() {
            let vi = VirtualStorageIndex(i);
            // A mismatch in the number of factors is reported when the virtual storage is built.
            for (node, factor) in vs.nodes().iter().zip(vs.factors()) {
                let index = node_indices
                    .get(node)
                    .ok_or_else(|| NetworkBuildError::NodeNotFoundForVirtualStorage {
                        name: node.clone(),
                        virtual_storage: vs.name().clone(),
                    })?;

                vs_associated_nodes.entry(*index).or_default().push((vi, *factor));
            }
        }

        Ok(vs_associated_nodes)
    }

    fn metric_set_map(&self) -> Result<HashMap<String, MetricSetIndex>, NetworkBuildError> {
        let mut metric_set_map: HashMap<String, MetricSetIndex> = HashMap::with_capacity(self.nodes.len());
        for (i, ms) in self.metric_sets.iter().enumerate() {
            let msi = MetricSetIndex(i);

            if metric_set_map.contains_key(ms.name()) {
                return Err(NetworkBuildError::DuplicateMetricSetName {
                    name: ms.name().to_string(),
                });
            }
            metric_set_map.insert(ms.name().to_string(), msi);
        }

        Ok(metric_set_map)
    }

    fn build_resolution_map(
        &self,
        domain: &ModelDomain,
        inter_network_transfer_map: &HashMap<String, MultiNetworkTransferRef>,
    ) -> Result<ResolutionMaps, NetworkBuildError> {
        let nodes = self.node_index_map()?;
        let edges = self.edge_index_map()?;
        let (incoming_edges, outgoing_edges) = self.node_edge_maps(&nodes)?;
        let aggregated_nodes = self.aggregated_node_map()?;
        let aggregated_storage_nodes = self.aggregated_storage_node_map()?;
        let virtual_storage_node = self.virtual_storage_node_map()?;
        let virtual_storage_associated_nodes = self.node_associated_vs_nodes(&nodes)?;
        let metric_sets = self.metric_set_map()?;

        let mut maps = ResolutionMaps {
            nodes,
            incoming_edges,
            outgoing_edges,
            // Parameter maps start empty and are iteratively populated.
            parameters_f64: Default::default(),
            parameters_u64: Default::default(),
            parameters_multi: Default::default(),
            virtual_storage_node,
            virtual_storage_associated_nodes,
            aggregated_nodes,
            aggregated_storage_nodes,
            edges,
            domain: domain.clone(),
            inter_network_transfers: inter_network_transfer_map.clone(),
            metric_sets,
            attribute_parameters: Default::default(),
        };
        maps.attribute_parameters = self.attribute_parameters(&maps)?;
        Ok(maps)
    }

    /// Find the parameters each node attribute is calculated from.
    fn attribute_parameters(
        &self,
        maps: &ResolutionMaps,
    ) -> Result<HashMap<DependentAttribute, Vec<ParameterName>>, NetworkBuildError> {
        let mut direct: HashMap<DependentAttribute, Vec<AttributeDependency>> = HashMap::new();
        let mut add = |attribute: DependentAttribute, dependency: Option<AttributeDependency>| {
            direct.entry(attribute).or_default().extend(dependency);
        };
        for (i, node) in self.nodes.iter().enumerate() {
            for (attribute, metric) in node.attribute_metrics(NodeIndex(i)) {
                add(attribute, metric.attribute_dependency(maps));
            }
        }
        for (i, node) in self.aggregated_nodes.iter().enumerate() {
            for (attribute, metric) in node.attribute_metrics(AggregatedNodeIndex(i)) {
                add(attribute, metric.attribute_dependency(maps));
            }
        }
        // An aggregated storage node's volume bounds are the sums of its members'.
        for (i, node) in self.aggregated_storage_nodes.iter().enumerate() {
            let index = AggregatedStorageNodeIndex(i);
            for member in node.nodes().iter().filter_map(|name| maps.nodes.get(name)) {
                add(
                    DependentAttribute::AggregatedStorageNodeMinVolume(index),
                    Some(AttributeDependency::Attribute(DependentAttribute::NodeMinVolume(
                        *member,
                    ))),
                );
                add(
                    DependentAttribute::AggregatedStorageNodeMaxVolume(index),
                    Some(AttributeDependency::Attribute(DependentAttribute::NodeMaxVolume(
                        *member,
                    ))),
                );
            }
        }
        for (i, node) in self.virtual_storage_nodes.iter().enumerate() {
            for (attribute, metric) in node.attribute_metrics(VirtualStorageIndex(i)) {
                add(attribute, metric.attribute_dependency(maps));
            }
        }
        // A node with a cost aggregation includes in its cost the cost of each virtual storage
        // node it belongs to with a non-zero factor.
        for (node, vs_nodes) in &maps.virtual_storage_associated_nodes {
            if !self
                .nodes
                .get(**node)
                .is_some_and(|n| n.applies_virtual_storage_costs())
            {
                continue;
            }
            for (vs, _) in vs_nodes.iter().filter(|(_, factor)| *factor != 0.0) {
                add(
                    DependentAttribute::NodeCost(*node),
                    Some(AttributeDependency::Attribute(DependentAttribute::VirtualStorageCost(
                        *vs,
                    ))),
                );
            }
        }
        flatten_attribute_dependencies(&direct).map_err(|cycle| NetworkBuildError::CircularAttributeReference {
            cycle: self.describe_attribute_cycle(&cycle),
        })
    }

    /// Describe a cycle of attributes, such as "the Cost of node `a` is calculated from the Cost
    /// of virtual storage node `b`, which is calculated from the Cost of node `a`".
    fn describe_attribute_cycle(&self, cycle: &[DependentAttribute]) -> String {
        let describe = |attribute: &DependentAttribute| {
            let node = match attribute {
                DependentAttribute::NodeMinFlow(i)
                | DependentAttribute::NodeMaxFlow(i)
                | DependentAttribute::NodeMinVolume(i)
                | DependentAttribute::NodeMaxVolume(i)
                | DependentAttribute::NodeCost(i) => self.nodes.get(i.0).map(|n| n.name()),
                DependentAttribute::AggregatedNodeMinFlow(i) | DependentAttribute::AggregatedNodeMaxFlow(i) => {
                    self.aggregated_nodes.get(i.0).map(|n| n.name())
                }
                DependentAttribute::AggregatedStorageNodeMinVolume(i)
                | DependentAttribute::AggregatedStorageNodeMaxVolume(i) => {
                    self.aggregated_storage_nodes.get(i.0).map(|n| n.name())
                }
                DependentAttribute::VirtualStorageMinVolume(i)
                | DependentAttribute::VirtualStorageMaxVolume(i)
                | DependentAttribute::VirtualStorageCost(i) => self.virtual_storage_nodes.get(i.0).map(|n| n.name()),
            };
            match node {
                Some(node) => attribute.describe(node),
                None => format!("{attribute:?}"),
            }
        };
        let mut description = String::new();
        for (i, attribute) in cycle.iter().enumerate() {
            description.push_str(match i {
                0 => "the ",
                1 => " is calculated from the ",
                _ => ", which is calculated from the ",
            });
            description.push_str(&describe(attribute));
        }
        description
    }

    /// Calculate each node attribute that is set directly from a metric that can change within a
    /// time-step, such as a storage node's volume, from a [`BeforeMetricParameter`] instead.
    ///
    /// The solver reads the attribute before the network is solved. Without the parameter,
    /// anything that reads it afterwards, such as a recorder, would calculate it again from the
    /// updated state and get a different value from the one the solver used.
    ///
    /// [`BeforeMetricParameter`]: crate::parameters::BeforeMetricParameter
    fn calculate_attributes_before_solve(&mut self) {
        let parameters = &mut self.parameters;
        let mut calculate_before_solve = |parent: String, attributes: Vec<(&str, &mut UnresolvedMetricF64)>| {
            for (attribute, metric) in attributes {
                if metric.is_fixed_within_timestep() {
                    continue;
                }
                // The sub-name keeps it apart from any parameter the model adds to the node.
                let name = ParameterName::new_with_subname(attribute, Some(BEFORE_SOLVE_SUB_NAME), Some(&parent));
                let original = std::mem::replace(metric, UnresolvedMetricF64::new_parameter_before(name.clone()));
                parameters.f64(Box::new(BeforeMetricParameterBuilder::new(name, original)));
            }
        };
        for node in self.nodes.iter_mut() {
            calculate_before_solve(node.name().to_string(), node.attribute_metrics_mut());
        }
        for node in self.aggregated_nodes.iter_mut() {
            calculate_before_solve(node.name().to_string(), node.attribute_metrics_mut());
        }
        for node in self.virtual_storage_nodes.iter_mut() {
            calculate_before_solve(node.name().to_string(), node.attribute_metrics_mut());
        }
    }

    /// Build the network.
    pub fn build(
        mut self,
        domain: &ModelDomain,
        inter_network_transfer_map: &HashMap<String, MultiNetworkTransferRef>,
    ) -> Result<(Network, ResolutionMaps), NetworkBuildError> {
        self.calculate_attributes_before_solve();

        // Resolution map
        let mut resolution_map = self.build_resolution_map(domain, inter_network_transfer_map)?;

        // Iterative load the parameters
        let parameters = self
            .parameters
            .build(&mut resolution_map)
            .map_err(|source| NetworkBuildError::ParameterCollectionBuildError(Box::new(source)))?;

        // Construct all the nodes
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for node_builder in self.nodes.iter() {
            let node = node_builder
                .build(&resolution_map)
                .map_err(|source| NetworkBuildError::NodeBuilderError {
                    name: node_builder.name().clone(),
                    source: Box::new(source),
                })?;

            nodes.push(node);
        }

        // Construct all the aggregated nodes
        let mut aggregated_nodes = Vec::with_capacity(self.aggregated_nodes.len());
        for agg_node_builder in self.aggregated_nodes.iter() {
            let agg_node = agg_node_builder.build(&resolution_map).map_err(|source| {
                NetworkBuildError::AggregatedNodeBuilderError {
                    name: agg_node_builder.name().clone(),
                    source: Box::new(source),
                }
            })?;

            aggregated_nodes.push(agg_node);
        }

        // Construct all the aggregated storage nodes
        let mut aggregated_storage_nodes = Vec::with_capacity(self.aggregated_storage_nodes.len());
        for agg_storage_node_builder in self.aggregated_storage_nodes.iter() {
            let agg_node = agg_storage_node_builder.build(&resolution_map).map_err(|source| {
                NetworkBuildError::AggregatedStorageNodeBuilderError {
                    name: agg_storage_node_builder.name().clone(),
                    source: Box::new(source),
                }
            })?;

            aggregated_storage_nodes.push(agg_node);
        }

        // Construct all virtual storage nodes
        let mut virtual_storage_nodes = Vec::with_capacity(self.virtual_storage_nodes.len());
        for vs_node_builder in self.virtual_storage_nodes.iter() {
            let vs_node = vs_node_builder.build(&resolution_map).map_err(|source| {
                NetworkBuildError::VirtualStorageNodeBuilderError {
                    name: vs_node_builder.name().clone(),
                    source: Box::new(source),
                }
            })?;

            virtual_storage_nodes.push(vs_node);
        }

        // Construct all the edges
        let mut edges = Vec::with_capacity(self.edges.len());
        for (i, unresolved_edge) in self.edges.iter().enumerate() {
            let index = EdgeIndex(i);
            let from_node_index = resolution_map
                .nodes
                .get(&unresolved_edge.from)
                .copied()
                .ok_or_else(|| NetworkBuildError::NodeNotFoundForEdge {
                    name: unresolved_edge.from.clone(),
                    edge: Box::new(unresolved_edge.clone()),
                })?;

            let to_node_index = resolution_map.nodes.get(&unresolved_edge.to).copied().ok_or_else(|| {
                NetworkBuildError::NodeNotFoundForEdge {
                    name: unresolved_edge.to.clone(),
                    edge: Box::new(unresolved_edge.clone()),
                }
            })?;

            let edge = Edge {
                index,
                from_node_index,
                to_node_index,
            };

            edges.push(edge);
        }

        let mut metric_sets = Vec::with_capacity(nodes.len());
        for metric_set_builder in self.metric_sets {
            let name = metric_set_builder.name().to_string();
            let metric_set = metric_set_builder.build(&resolution_map, &nodes).map_err(|source| {
                NetworkBuildError::MetricSetBuilderError {
                    name,
                    source: Box::new(source),
                }
            })?;

            metric_sets.push(metric_set);
        }

        // Construct all recorders
        let mut recorders = Vec::with_capacity(self.recorders.len());
        for recorder_builder in self.recorders.into_iter() {
            let name = recorder_builder.name().to_string();
            let recorder =
                recorder_builder
                    .build(&resolution_map)
                    .map_err(|source| NetworkBuildError::RecorderBuilderError {
                        name,
                        source: Box::new(source),
                    })?;

            recorders.push(recorder);
        }

        let network = Network {
            nodes,
            edges,
            aggregated_nodes,
            aggregated_storage_nodes,
            virtual_storage_nodes,
            parameters,
            metric_sets,
            recorders,
            name: None,
        };

        Ok((network, resolution_map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agg_funcs::AggFuncF64;
    use crate::metric::{MetricF64ResolutionError, UnresolvedMetricF64};
    use crate::models::{ModelBuilder, ModelRunError, ModelSetupError};
    use crate::network_variable_config::{
        NetworkVariableConfigBuilder, NetworkVariableConfigBuilderError, VariableMetadata,
    };
    use crate::parameters::test_utils::{TestParameterBuilder, test_parameter_state};
    use crate::parameters::{
        ActivationFunction, AggregatedParameterBuilder, Array1ParameterBuilder, ConstantParameterBuilder,
        ControlCurveInterpolatedParameterBuilder, MaxParameterBuilder, MonthlyProfileParameterBuilder,
        MonthlyProfileVariableConfig, ParameterIndex, ParameterName, RadialBasisFunction, RbfProfileParameterBuilder,
        RbfProfileVariableConfig, ValueLink, VariableParameterError, VariableParameterValues,
    };
    use crate::recorders::AssertionF64RecorderBuilder;
    use crate::scenario::{ScenarioDomainBuilder, ScenarioGroupBuilder};
    use crate::solvers::ClpSolverSettings;
    use crate::test_utils::{
        default_domain, default_domain_builder, run_all_solvers, simple_model, simple_storage_model,
        simple_storage_network,
    };
    use arrow::array::Float64Array;
    use float_cmp::assert_approx_eq;
    use ndarray::{Array, Array2};
    use std::default::Default;
    use std::ops::Deref;
    use std::sync::{Arc, Mutex};

    #[test]
    fn test_simple_network() {
        let mut builder = NetworkBuilder::default();

        builder
            .node(NodeBuilder::input(("input", "input")))
            .node(NodeBuilder::link(("link", "link")))
            .node(NodeBuilder::output(("output", "output")));

        builder.connect(("input", "input"), ("link", "link"));
        builder.connect(("link", "link"), ("output", "output"));

        let domain = default_domain();
        let (network, _) = builder.build(&domain, &HashMap::new()).unwrap();

        // Now assert the internal structure is as expected.
        let input_node = network.get_node_by_name("input", "input").unwrap();
        let link_node = network.get_node_by_name("link", "link").unwrap();
        let output_node = network.get_node_by_name("output", "output").unwrap();

        assert_eq!(*input_node.index().deref(), 0);
        assert_eq!(*link_node.index().deref(), 1);
        assert_eq!(*output_node.index().deref(), 2);

        assert_eq!(input_node.get_outgoing_edges().unwrap().len(), 1);
        assert_eq!(link_node.get_incoming_edges().unwrap().len(), 1);
        assert_eq!(link_node.get_outgoing_edges().unwrap().len(), 1);
        assert_eq!(output_node.get_incoming_edges().unwrap().len(), 1);
    }

    #[test]
    /// Test the duplicate node names are not permitted.
    fn test_duplicate_node_name() {
        let mut builder = NetworkBuilder::default();

        builder
            .node(NodeBuilder::input(("my-node", "node")))
            .node(NodeBuilder::link(("my-node", "node")));

        let domain = default_domain();
        let result = builder.build(&domain, &HashMap::new());
        assert!(
            matches!(result, Err(NetworkBuildError::DuplicateNodeName { name, .. }) if name.to_string() == "my-node[node]"
            )
        );

        let mut builder = NetworkBuilder::default();
        builder
            .node(NodeBuilder::input(("my-node", "node")))
            .node(NodeBuilder::input(("my-node", "node")));

        assert!(
            matches!(builder.build(&domain, &HashMap::new()), Err(NetworkBuildError::DuplicateNodeName { name, .. }) if name.to_string() == "my-node[node]"
            )
        );

        let mut builder = NetworkBuilder::default();
        builder
            .node(NodeBuilder::input(("my-node", "node")))
            .node(NodeBuilder::link(("my-other-node", "node")))
            .node(NodeBuilder::output(("my-node", "node")));
        assert!(
            matches!(builder.build(&domain, &HashMap::new()), Err(NetworkBuildError::DuplicateNodeName { name, .. }) if name.to_string() == "my-node[node]"
            )
        );
        // Second add with the same name
        let mut n1 = NodeBuilder::input(("my-node", "node"));
        n1.sub_name("sub1");
        let mut n2 = NodeBuilder::input(("my-node", "node"));
        n2.sub_name("sub1");

        let mut builder = NetworkBuilder::default();
        builder.node(n1).node(n2);
        assert!(
            matches!(builder.build(&domain, &HashMap::new()), Err(NetworkBuildError::DuplicateNodeName { name, .. }) if name.to_string() == "my-node[sub1]"
            )
        );
    }

    #[test]
    /// Test connecting to yourself is forbidden.
    fn test_self_connection() {
        let mut builder = NetworkBuilder::default();

        builder
            .node(NodeBuilder::input(("my-input", "input")))
            .node(NodeBuilder::link(("my-link", "link")))
            .node(NodeBuilder::output(("my-output", "output")));

        builder.connect(("my-input", "input"), ("my-link", "link"));
        builder.connect(("my-link", "link"), ("my-link", "link"));
        builder.connect(("my-link", "link"), ("my-output", "output"));

        let domain = default_domain();
        let result = builder.build(&domain, &HashMap::new());
        assert!(
            matches!(result, Err(NetworkBuildError::NodeConnectToSelf { name}) if name.to_string() == "my-link[link]"
            )
        );
    }

    #[test]
    /// Test adding a constant parameter to a network.
    fn test_constant_parameter() {
        let mut builder = NetworkBuilder::default();

        let mut input_node_builder = NodeBuilder::input(("input", "input"));
        // Add the reference to the constant parameter we have not yet added.
        input_node_builder.max_flow(UnresolvedMetricF64::new_parameter_before("my-constant"));
        builder.node(input_node_builder);

        let output_node_builder = NodeBuilder::output(("output", "output"));
        builder.node(output_node_builder);

        builder.connect(("input", "input"), ("output", "output"));

        let input_max_flow_builder = parameters::ConstantParameterBuilder::new("my-constant".into(), 10.0);
        builder.parameters().f64(Box::new(input_max_flow_builder));

        let domain = default_domain();
        builder.build(&domain, &HashMap::new()).unwrap();
    }

    #[test]
    /// Test the error response when a parameter is missing for a node's attribute.
    fn test_missing_parameter_for_node_attr() {
        let mut builder = NetworkBuilder::default();

        let mut input_node_builder = NodeBuilder::input(("input", "input"));
        // Add the reference to the constant parameter we have not yet added.
        input_node_builder.max_flow(UnresolvedMetricF64::new_parameter_before("this-is-missing"));
        builder.node(input_node_builder);

        let output_node_builder = NodeBuilder::output(("output", "output"));
        builder.node(output_node_builder);

        builder.connect(("input", "input"), ("output", "output"));

        let input_max_flow_builder = parameters::ConstantParameterBuilder::new("my-constant".into(), 10.0);
        builder.parameters().f64(Box::new(input_max_flow_builder));

        let domain = default_domain();

        let build_err = builder
            .build(&domain, &HashMap::new())
            .expect_err("Builder should error.");

        if let NetworkBuildError::NodeBuilderError {
            name, source: node_err, ..
        } = &build_err
            && let NodeBuilderError::ResolveMetricF64Error {
                attr,
                source: metric_err,
            } = node_err.deref()
            && let MetricF64ResolutionError::ParameterNotFound { parameter, .. } = metric_err
        {
            assert_eq!(name.to_string(), "input[input]");
            assert_eq!(attr, "max_flow");
            assert_eq!(parameter.name(), "this-is-missing");
        } else {
            panic!("Incorrect error returned, expect ParameterNotFound: {build_err:?}");
        }
    }

    #[test]
    /// Test a parameter with a reference to a missing parameter.
    fn test_missing_parameter() {
        let mut builder = NetworkBuilder::default();

        let input_node_builder = NodeBuilder::input(("input", "input"));
        builder.node(input_node_builder);

        let output_node_builder = NodeBuilder::output(("output", "output"));
        builder.node(output_node_builder);

        builder.connect(("input", "input"), ("output", "output"));

        let broken_parameter = parameters::MaxParameterBuilder::before(
            "my-max".into(),
            UnresolvedMetricF64::new_parameter_before("this-is-missing"),
            0.0,
        );
        builder.parameters().f64(Box::new(broken_parameter));

        let domain = default_domain();

        let build_err = builder
            .build(&domain, &HashMap::new())
            .expect_err("Builder should error.");

        if let NetworkBuildError::ParameterCollectionBuildError(coll_err) = &build_err
            && let ParameterCollectionBuilderError::ParameterNotFound { name } = coll_err.deref()
        {
            assert_eq!(name.to_string(), "this-is-missing");
        } else {
            panic!("Incorrect error returned, expected ParameterNotFound: {build_err:?}");
        }
    }

    #[test]
    /// Test the error return when there is a circular reference.
    fn test_circular_parameter() {
        let mut builder = NetworkBuilder::default();

        let input_node_builder = NodeBuilder::input(("input", "input"));
        builder.node(input_node_builder);

        let output_node_builder = NodeBuilder::output(("output", "output"));
        builder.node(output_node_builder);

        builder.connect(("input", "input"), ("output", "output"));

        let max_param = parameters::MaxParameterBuilder::before(
            "my-max".into(),
            UnresolvedMetricF64::new_parameter_before("my-other-max"),
            0.0,
        );
        builder.parameters().f64(Box::new(max_param));

        let max_param = parameters::MaxParameterBuilder::before(
            "my-other-max".into(),
            UnresolvedMetricF64::new_parameter_before("my-max"),
            0.0,
        );
        builder.parameters().f64(Box::new(max_param));

        let domain = default_domain();

        let build_err = builder
            .build(&domain, &HashMap::new())
            .expect_err("Builder should error.");

        if let NetworkBuildError::ParameterCollectionBuildError(coll_err) = &build_err
            && let ParameterCollectionBuilderError::CircularParameterReference { names, .. } = coll_err.deref()
        {
            // This is fine!
            assert_eq!(names.len(), 2);
            assert_eq!(names[0].name(), "my-max");
            assert_eq!(names[1].name(), "my-other-max");
        } else {
            panic!("Incorrect error returned, expected CircularParameterReference: {build_err:?}");
        }
    }

    fn reverse_parameter_chain_network() -> NetworkBuilder {
        let mut builder = NetworkBuilder::default();
        let mut input = NodeBuilder::input(("input", "input"));
        input
            .min_flow(UnresolvedMetricF64::new_parameter_before("a"))
            .max_flow(UnresolvedMetricF64::new_parameter_before("a"));
        builder.node(input).node(NodeBuilder::output(("output", "output")));
        builder.connect(("input", "input"), ("output", "output"));

        builder.parameters().f64(Box::new(MaxParameterBuilder::before(
            "a".into(),
            UnresolvedMetricF64::new_parameter_before("b"),
            0.0,
        )));
        let mut b = AggregatedParameterBuilder::before("b".into(), AggFuncF64::Sum);
        b.metric(UnresolvedMetricF64::new_parameter_before("c"))
            .metric(1.0.into());
        builder.parameters().f64(Box::new(b));
        builder
            .parameters()
            .f64(Box::new(ConstantParameterBuilder::new("c".into(), 5.0)));
        builder
    }

    #[test]
    fn network_build_resolves_reverse_order_parameter_chain() {
        let domain = default_domain();
        let (_, maps) = reverse_parameter_chain_network()
            .build(&domain, &HashMap::new())
            .unwrap();
        assert!(matches!(
            maps.parameters_f64.get(&"a".into()),
            Some(ParameterIndex::General(_))
        ));
        assert!(matches!(
            maps.parameters_f64.get(&"b".into()),
            Some(ParameterIndex::Const(_))
        ));
        assert!(matches!(
            maps.parameters_f64.get(&"c".into()),
            Some(ParameterIndex::Const(_))
        ));

        let model = ModelBuilder::new(domain, reverse_parameter_chain_network())
            .build()
            .unwrap();
        let mut state = model.setup(&ClpSolverSettings::default()).unwrap();
        let mut timings = NetworkTimings::new_without_component_timings();
        model.step(&mut state, None, &mut timings).unwrap();

        let scenario = &model.domain().scenarios().indices()[0];
        let output = model.network().get_node_by_name("output", "output").unwrap();
        let flow = state
            .network_state()
            .state(scenario)
            .get_network_state()
            .get_node_in_flow(&output.index())
            .unwrap();
        assert_approx_eq!(f64, flow, 6.0);
    }

    #[test]
    fn network_lifecycle_runs_parameter_classes_in_expected_phases() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let domain = default_domain();
        let mut builder = NetworkBuilder::default();
        builder
            .parameters()
            .f64(Box::new(ConstantParameterBuilder::new("lifecycle-const".into(), 10.0)))
            .f64(Box::new(Array1ParameterBuilder::from_primitive_array(
                "lifecycle-simple".into(),
                Float64Array::from(vec![20.0; domain.time().timesteps().len()]),
            )))
            .f64(Box::new(TestParameterBuilder::network_lifecycle(
                "lifecycle-general",
                events.clone(),
            )));
        let (network, maps) = builder.build(&domain, &HashMap::new()).unwrap();
        let const_index = match maps.parameters_f64[&"lifecycle-const".into()] {
            ParameterIndex::Const(index) => index,
            _ => panic!("expected a constant parameter"),
        };
        let simple_index = match maps.parameters_f64[&"lifecycle-simple".into()] {
            ParameterIndex::Simple(index) => index,
            _ => panic!("expected a simple parameter"),
        };
        let general = match maps.parameters_f64[&"lifecycle-general".into()] {
            ParameterIndex::General(registration) => registration,
            _ => panic!("expected a general parameter"),
        };

        let scenarios = domain.scenarios().indices();
        let scenario = &scenarios[0];
        let timesteps = domain.time().timesteps();
        let mut network_state = network
            .setup_network(timesteps, scenarios, MultiNetworkTransferCounts::default())
            .unwrap();
        assert_eq!(events.lock().unwrap().as_slice(), ["lifecycle-general:setup"]);
        assert_eq!(
            network_state
                .state(scenario)
                .get_const_parameter_values()
                .get_f64(const_index)
                .unwrap(),
            10.0
        );
        assert_eq!(
            network_state
                .state(scenario)
                .get_simple_parameter_values()
                .get_f64(simple_index)
                .unwrap(),
            0.0
        );

        let NetworkState {
            states,
            parameter_internal_states,
            metric_set_internal_states,
        } = &mut network_state;
        network
            .before(
                &timesteps[0],
                scenario,
                &mut states[0],
                &mut parameter_internal_states[0],
                None,
            )
            .unwrap();
        assert_eq!(
            events.lock().unwrap().as_slice(),
            ["lifecycle-general:setup", "lifecycle-general:before"]
        );
        assert_eq!(
            states[0].get_simple_parameter_values().get_f64(simple_index).unwrap(),
            20.0
        );
        assert_eq!(
            states[0]
                .get_general_parameter_f64_before(general.before.unwrap())
                .unwrap(),
            30.0
        );

        network
            .after(
                &timesteps[0],
                scenario,
                &mut states[0],
                &mut parameter_internal_states[0],
                &mut metric_set_internal_states[0],
                None,
            )
            .unwrap();
        assert_eq!(
            events.lock().unwrap().as_slice(),
            [
                "lifecycle-general:setup",
                "lifecycle-general:before",
                "lifecycle-general:after"
            ]
        );
        assert_eq!(
            states[0]
                .get_general_parameter_f64_after(general.after.unwrap())
                .unwrap(),
            40.0
        );
    }

    #[test]
    fn parameter_internal_state_is_isolated_per_scenario() {
        let mut scenarios_builder = ScenarioDomainBuilder::default();
        scenarios_builder.with_group(ScenarioGroupBuilder::new("scenario", 2));
        let mut domain_builder = default_domain_builder();
        domain_builder.scenario(scenarios_builder);
        let domain = domain_builder.build().unwrap();

        let mut builder = NetworkBuilder::default();
        builder
            .parameters()
            .f64(Box::new(TestParameterBuilder::scenario_counter("scenario-counter")));
        let (network, maps) = builder.build(&domain, &HashMap::new()).unwrap();
        let registration = match maps.parameters_f64[&"scenario-counter".into()] {
            ParameterIndex::General(registration) => registration,
            _ => panic!("expected a general parameter"),
        };
        let scenarios = domain.scenarios().indices();
        let timesteps = domain.time().timesteps();
        let mut network_state = network
            .setup_network(timesteps, scenarios, MultiNetworkTransferCounts::default())
            .unwrap();
        let NetworkState {
            states,
            parameter_internal_states,
            ..
        } = &mut network_state;

        for (timestep_number, timestep) in timesteps.iter().take(2).enumerate() {
            for scenario in scenarios {
                let scenario_id = scenario.simulation_id();
                network
                    .before(
                        timestep,
                        scenario,
                        &mut states[scenario_id],
                        &mut parameter_internal_states[scenario_id],
                        None,
                    )
                    .unwrap();
                assert_eq!(
                    states[scenario_id]
                        .get_general_parameter_f64_before(registration.before.unwrap())
                        .unwrap(),
                    scenario_id as f64 * 100.0 + timestep_number as f64 + 1.0
                );
            }
        }

        for scenario in scenarios {
            let scenario_id = scenario.simulation_id();
            let state = parameter_internal_states[scenario_id]
                .get_general_f64_state(registration.parameter)
                .unwrap();
            let state = test_parameter_state(state).expect("expected test parameter state");
            assert_eq!(state.scenario_id(), scenario_id);
            assert_eq!(state.calls(), 2);
        }
    }

    #[test]
    fn general_after_parameter_reads_solved_network_state() {
        let domain = default_domain();
        let mut builder = NetworkBuilder::default();
        let mut input = NodeBuilder::input(("input", "input"));
        input.min_flow(7.0.into()).max_flow(7.0.into());
        builder.node(input).node(NodeBuilder::output(("output", "output")));
        builder.connect(("input", "input"), ("output", "output"));
        let mut solved_flow = AggregatedParameterBuilder::after("solved-flow".into(), AggFuncF64::Sum);
        solved_flow.metric(UnresolvedMetricF64::NodeOutFlow(("input", "input").into()));
        builder.parameters().f64(Box::new(solved_flow));

        let model = ModelBuilder::new(domain, builder).build().unwrap();
        let registration = match model
            .network()
            .get_parameter_index_by_name(&ParameterName::from("solved-flow"))
            .unwrap()
        {
            ParameterIndex::General(registration) => registration,
            _ => panic!("expected a general parameter"),
        };
        let mut state = model.setup(&ClpSolverSettings::default()).unwrap();
        let mut timings = NetworkTimings::new_without_component_timings();
        model.step(&mut state, None, &mut timings).unwrap();

        let scenario = &model.domain().scenarios().indices()[0];
        let input = model.network().get_node_by_name("input", "input").unwrap();
        let scenario_state = state.network_state().state(scenario);
        let solved_node_flow = scenario_state
            .get_network_state()
            .get_node_out_flow(&input.index())
            .unwrap();
        let parameter_value = scenario_state
            .get_general_parameter_f64_after(registration.after.unwrap())
            .unwrap();
        assert_approx_eq!(f64, solved_node_flow, 7.0);
        assert_approx_eq!(f64, parameter_value, solved_node_flow);
    }

    #[test]
    fn test_step() {
        const NUM_SCENARIOS: usize = 2;

        let model = simple_model(NUM_SCENARIOS, None).build().unwrap();

        let mut timings = NetworkTimings::new_without_component_timings();

        let mut state = model.setup(&ClpSolverSettings::default()).unwrap();

        let output_node = model.network().get_node_by_name("output", "output").unwrap();

        for i in 0..2 {
            model.step(&mut state, None, &mut timings).unwrap();

            for j in 0..NUM_SCENARIOS {
                let state_j = state.network_state().states.get(j).unwrap();

                let output_inflow = state_j
                    .get_network_state()
                    .get_node_in_flow(&output_node.index())
                    .unwrap();
                assert_approx_eq!(f64, output_inflow, (1.0 + i as f64 + j as f64).min(12.0));
            }
        }
    }

    #[test]
    /// Component timings are only collected when asked for, and are collected the same way
    /// whether the network is stepped on one thread or several.
    fn test_component_timings() {
        let mut model_builder = simple_model(4, None);
        // A parameter that depends on node flows, so it is a general parameter that is timed.
        let mut flow_sum = AggregatedParameterBuilder::both("flow-sum".into(), AggFuncF64::Sum);
        flow_sum.metric(UnresolvedMetricF64::NodeOutFlow(("input", "input").into()));
        model_builder.network_builder().parameters().f64(Box::new(flow_sum));
        let model = model_builder.build().unwrap();

        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build().unwrap();

        for thread_pool in [None, Some(&pool)] {
            let mut state = model.setup(&ClpSolverSettings::default()).unwrap();
            let mut timings = NetworkTimings::new_without_component_timings();
            model.step(&mut state, thread_pool, &mut timings).unwrap();
            assert!(timings.component_timings().parameters().unwrap().is_none());

            let mut state = model.setup(&ClpSolverSettings::default()).unwrap();
            let mut timings = NetworkTimings::new_with_component_timings(model.network());
            for _ in 0..3 {
                model.step(&mut state, thread_pool, &mut timings).unwrap();
            }

            assert_eq!(timings.summed_over_threads(), thread_pool.is_some());
            let parameters = timings.component_timings().parameters().unwrap().unwrap();
            assert!(parameters.total() > Duration::ZERO);
            let slowest = timings
                .component_timings()
                .slowest_components(10, &model.network().parameters)
                .unwrap()
                .unwrap();
            assert!(slowest.iter().any(|(name, _)| name.to_string() == "flow-sum"));
        }
    }

    #[test]
    /// Test running a simple model
    fn test_run() {
        let mut model_builder = simple_model(10, None);

        let network = model_builder.network_builder();

        // Set-up assertion for "input" node
        let expected = Array::from_shape_fn((366, 10), |(i, j)| (1.0 + i as f64 + j as f64).min(12.0));

        let recorder = AssertionF64RecorderBuilder::new(
            "input-flow",
            UnresolvedMetricF64::NodeOutFlow(("input", "input").into()),
            expected.clone(),
        );
        network.recorder(Box::new(recorder));

        let recorder = AssertionF64RecorderBuilder::new(
            "link-flow",
            UnresolvedMetricF64::NodeOutFlow(("link", "link").into()),
            expected.clone(),
        );
        network.recorder(Box::new(recorder));

        let recorder = AssertionF64RecorderBuilder::new(
            "output-flow",
            UnresolvedMetricF64::NodeInFlow(("output", "output").into()),
            expected,
        );
        network.recorder(Box::new(recorder));

        let expected = Array2::from_elem((366, 10), 12.0);
        let recorder = AssertionF64RecorderBuilder::new(
            "total-demand",
            UnresolvedMetricF64::new_parameter_before("total-demand"),
            expected,
        );
        network.recorder(Box::new(recorder));

        let model = model_builder.build().unwrap();

        // Test all solvers
        run_all_solvers(&model, &[], &[], &[]);
    }

    #[test]
    fn test_run_storage() {
        let mut network = simple_storage_network();

        let expected = Array2::from_shape_fn((15, 10), |(i, _j)| if i < 10 { 10.0 } else { 0.0 });

        let recorder = AssertionF64RecorderBuilder::new(
            "output-flow",
            UnresolvedMetricF64::NodeInFlow(("output", "output").into()),
            expected,
        );
        network.recorder(Box::new(recorder));

        let expected = Array2::from_shape_fn((15, 10), |(i, _j)| (90.0 - 10.0 * i as f64).max(0.0));

        let recorder = AssertionF64RecorderBuilder::new(
            "reservoir-volume",
            UnresolvedMetricF64::NodeVolume(("reservoir", "storage").into()),
            expected,
        );
        network.recorder(Box::new(recorder));

        let domain = default_domain();
        let model = ModelBuilder::new(domain, network).build().unwrap();

        // Test all solvers
        run_all_solvers(&model, &[], &[], &[]);
    }

    /// Test proportional storage derived metric.
    ///
    /// Proportional storage is a derived metric that is updated after each solve. However, a
    /// parameter may required a value for the initial time-step based on the initial volume.
    #[test]
    fn test_storage_proportional_volume() {
        let mut model_builder = simple_storage_model();
        let network = model_builder.network_builder();

        // These are the expected values for the proportional volume at the end of the time-step
        let expected = Array2::from_shape_fn((15, 10), |(i, _j)| (90.0 - 10.0 * i as f64).max(0.0) / 100.0);
        let recorder = AssertionF64RecorderBuilder::new(
            "reservoir-proportion-volume",
            UnresolvedMetricF64::NodeProportionalVolume(("reservoir", "storage").into()),
            expected,
        );
        network.recorder(Box::new(recorder));

        // Set-up a control curve that uses the proportional volume
        // This should be use the initial proportion (100%) on the first time-step, and then the previous day's end value
        let mut cc = ControlCurveInterpolatedParameterBuilder::before(
            "interp".into(),
            UnresolvedMetricF64::NodeProportionalVolume(("reservoir", "storage").into()),
        );
        cc.value(100.0.into()).value(0.0.into());
        network.parameters().f64(Box::new(cc));

        let expected = Array2::from_shape_fn((15, 10), |(i, _j)| (100.0 - 10.0 * i as f64).max(0.0));

        let recorder = AssertionF64RecorderBuilder::new(
            "reservoir-cc",
            UnresolvedMetricF64::new_parameter_before("interp"),
            expected,
        );
        network.recorder(Box::new(recorder));

        let model = model_builder.build().unwrap();

        // Test all solvers
        run_all_solvers(&model, &[], &[], &[]);
    }

    /// A max flow calculated directly from a storage node's volume is the volume when the
    /// time-step starts, both for the solver and for a recorder that reads it after the solve.
    #[test]
    fn test_max_flow_from_volume_is_the_value_the_solver_used() {
        let mut network = simple_storage_network();

        let spare = NodeBuilder::input(("spare", "input"));
        network.node(spare);
        let mut relay = NodeBuilder::output(("relay", "output"));
        relay
            .max_flow(UnresolvedMetricF64::NodeVolume(("reservoir", "storage").into()))
            .cost((-1.0).into());
        network.node(relay);
        network.connect(("spare", "input"), ("relay", "output"));
        let mut relay_agg = AggregatedNodeBuilder::new(("relay-agg", "aggregated"));
        relay_agg
            .nodes(vec![("relay", "output").into()])
            .max_flow(UnresolvedMetricF64::NodeVolume(("reservoir", "storage").into()));
        network.agg_node(relay_agg);

        // The reservoir starts at 100 and supplies 10 each time-step.
        let expected = Array2::from_shape_fn((15, 10), |(i, _j)| (100.0 - 10.0 * i as f64).max(0.0));
        let recorder = AssertionF64RecorderBuilder::new(
            "relay-max-flow",
            UnresolvedMetricF64::NodeMaxFlow(("relay", "output").into()),
            expected.clone(),
        );
        network.recorder(Box::new(recorder));
        let recorder = AssertionF64RecorderBuilder::new(
            "relay-agg-max-flow",
            UnresolvedMetricF64::AggregatedNodeMaxFlow(("relay-agg", "aggregated").into()),
            expected.clone(),
        );
        network.recorder(Box::new(recorder));
        let recorder = AssertionF64RecorderBuilder::new(
            "relay-flow",
            UnresolvedMetricF64::NodeInFlow(("relay", "output").into()),
            expected,
        );
        network.recorder(Box::new(recorder));

        let model = ModelBuilder::new(default_domain(), network).build().unwrap();

        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    /// A cost calculated directly from a storage node's volume, whether a node's own or that of a
    /// virtual storage node it belongs to, is the volume when the time-step starts.
    #[test]
    fn test_cost_from_volume_is_the_value_the_solver_used() {
        use crate::node::CostAggFunc;
        use crate::virtual_storage::{
            VirtualStorageActivePeriod, VirtualStorageNodeBuilder, VirtualStorageReset, VirtualStorageResetVolume,
        };

        let mut network = simple_storage_network();

        // Neither node takes any flow, so the costs don't affect the reservoir.
        network.node(NodeBuilder::input(("spare", "input")));
        let mut own_cost = NodeBuilder::output(("own-cost", "output"));
        own_cost.cost(UnresolvedMetricF64::NodeVolume(("reservoir", "storage").into()));
        network.node(own_cost);
        network.connect(("spare", "input"), ("own-cost", "output"));
        let mut vs_cost = NodeBuilder::output(("vs-cost", "output"));
        vs_cost.cost_agg_func(CostAggFunc::Sum).unwrap();
        network.node(vs_cost);
        network.connect(("spare", "input"), ("vs-cost", "output"));

        let mut vs = VirtualStorageNodeBuilder::new(
            ("vs", "virtual_storage"),
            &[("vs-cost", "output").into()],
            &[1.0],
            crate::node::UnresolvedStorageInitialVolume::Proportional(1.0),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );
        vs.cost(UnresolvedMetricF64::NodeVolume(("reservoir", "storage").into()))
            .max_volume(f64::MAX.into());
        network.virtual_storage_node(vs);

        // The reservoir starts at 100 and supplies 10 each time-step.
        let expected = Array2::from_shape_fn((15, 10), |(i, _j)| (100.0 - 10.0 * i as f64).max(0.0));
        for node in ["own-cost", "vs-cost"] {
            let recorder = AssertionF64RecorderBuilder::new(
                &format!("{node}-cost"),
                UnresolvedMetricF64::NodeCost((node, "output").into()),
                expected.clone(),
            );
            network.recorder(Box::new(recorder));
        }

        let model = ModelBuilder::new(default_domain(), network).build().unwrap();

        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    #[test]
    /// Test the variable API
    fn test_variable_api() {
        let mut model_builder = simple_model(1, None);

        let variable = ActivationFunction::Unit { min: 0.0, max: 10.0 };
        let my_constant: ParameterName = "my-constant".into();
        let input_max_flow = parameters::ConstantParameterBuilder::new(my_constant.clone(), 10.0);

        model_builder
            .network_builder()
            .parameters()
            .f64(Box::new(input_max_flow));

        // assign the new parameter to one of the nodes.
        let input_node_ref = ("input", "input").into();
        let node_builder = model_builder.network_builder().node_builder(&input_node_ref).unwrap();
        node_builder.max_flow(UnresolvedMetricF64::new_parameter_before("my-constant"));

        let model = model_builder.build().unwrap();

        let variable_config = NetworkVariableConfigBuilder::new(model.network())
            .add_variable_config(&my_constant, Box::new(variable))
            .unwrap()
            .build();

        assert_eq!(variable_config.size(model.network()).unwrap(), (1, 0));
        assert_eq!(
            variable_config.lower_bounds(model.network()).unwrap(),
            VariableParameterValues {
                f64: vec![0.0],
                u64: vec![]
            }
        );
        assert_eq!(
            variable_config.upper_bounds(model.network()).unwrap(),
            VariableParameterValues {
                f64: vec![10.0],
                u64: vec![]
            }
        );

        // Without applying variable values they should be unset
        let state = model.setup(&ClpSolverSettings::default()).unwrap();
        let variable_values = variable_config.values(model.network(), state.network_state()).unwrap();
        assert_eq!(variable_values, vec![None]);

        // After setup with variable values they should match what was set
        let state = model
            .setup_with_variables(&ClpSolverSettings::default(), &variable_config, &[5.0], &[])
            .unwrap();
        let variable_values = variable_config.values(model.network(), state.network_state()).unwrap();

        assert_eq!(
            variable_values,
            vec![Some(VariableParameterValues {
                f64: vec![5.0],
                u64: vec![]
            })]
        );
    }

    #[test]
    /// Test that variable values applied during setup are used when the model is run. This
    /// includes constant parameters, which are computed during setup.
    fn test_run_with_variables() {
        let mut model_builder = simple_model(2, None);

        // "total-demand" is 10.0 multiplied by the constant parameter "demand-factor" (default 1.2).
        // Setting "demand-factor" to 0.5 should give a total demand of 5.0 in every scenario.
        let expected = Array2::from_elem((366, 2), 5.0);
        let recorder = AssertionF64RecorderBuilder::new(
            "assert-total-demand",
            UnresolvedMetricF64::new_parameter_before("total-demand"),
            expected,
        );
        model_builder.network_builder().recorder(Box::new(recorder));

        let model = model_builder.build().unwrap();

        let variable_config = NetworkVariableConfigBuilder::new(model.network())
            .add_variable_config(
                &"demand-factor".into(),
                Box::new(ActivationFunction::Unit { min: 0.0, max: 10.0 }),
            )
            .unwrap()
            .build();

        assert_eq!(variable_config.size(model.network()).unwrap(), (1, 0));

        model
            .run_with_variables(&ClpSolverSettings::default(), &variable_config, &[0.5], &[])
            .unwrap();

        // An incorrect number of values is an error rather than a panic.
        let result = model.run_with_variables(&ClpSolverSettings::default(), &variable_config, &[0.5, 1.0], &[]);
        assert!(matches!(
            result,
            Err(ModelRunError::SetupError(ModelSetupError::NetworkSetupError(e)))
                if matches!(
                    *e,
                    NetworkSetupError::VariableApplyError(
                        NetworkVariableConfigError::IncorrectNumberOfValues { .. }
                    )
                )
        ));
    }

    #[test]
    /// Test that the variable config builder validates the parameters and their configs.
    fn test_variable_config_builder() {
        let model = simple_model(1, None).build().unwrap();
        let unit = || Box::new(ActivationFunction::Unit { min: 0.0, max: 10.0 });

        let result = NetworkVariableConfigBuilder::new(model.network()).add_variable_config(&"missing".into(), unit());
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::ParameterNotFound(_))
        ));

        // An aggregated parameter can not be a variable
        let result =
            NetworkVariableConfigBuilder::new(model.network()).add_variable_config(&"total-demand".into(), unit());
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::ParameterNotVariable(_))
        ));

        // A constant parameter requires an activation function config
        let result = NetworkVariableConfigBuilder::new(model.network()).add_variable_config(
            &"demand-factor".into(),
            Box::new(RbfProfileVariableConfig::new(None, 0.0, 1.0)),
        );
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::InvalidConfig {
                source: VariableParameterError::IncorrectConfigType { .. },
                ..
            })
        ));

        let result = NetworkVariableConfigBuilder::new(model.network()).add_variable_config(
            &"demand-factor".into(),
            Box::new(ActivationFunction::Unit { min: 1.0, max: 0.0 }),
        );
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::InvalidConfig {
                source: VariableParameterError::InvalidBounds { .. },
                ..
            })
        ));

        let result = NetworkVariableConfigBuilder::new(model.network())
            .add_variable_config(&"demand-factor".into(), unit())
            .unwrap()
            .add_variable_config(&"demand-factor".into(), unit());
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::DuplicateParameter(_))
        ));

        // Variables are kept in the order they are added
        let variable_config = NetworkVariableConfigBuilder::new(model.network())
            .add_variable_config(&"demand-cost".into(), unit())
            .unwrap()
            .add_variable_config(&"demand-factor".into(), unit())
            .unwrap()
            .build();

        let names: Vec<_> = variable_config.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(names, vec!["demand-cost".into(), "demand-factor".into()]);

        // Group names must be non-empty and unique for each variable
        let metadata = |groups: &[&str]| VariableMetadata {
            groups: groups.iter().map(|g| g.to_string()).collect(),
            description: None,
        };
        let result = NetworkVariableConfigBuilder::new(model.network()).add_variable_config_with_metadata(
            &"demand-factor".into(),
            unit(),
            metadata(&["a", ""]),
        );
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::EmptyGroupName(_))
        ));

        let result = NetworkVariableConfigBuilder::new(model.network()).add_variable_config_with_metadata(
            &"demand-factor".into(),
            unit(),
            metadata(&["a", "b", "a"]),
        );
        assert!(matches!(
            result,
            Err(NetworkVariableConfigBuilderError::DuplicateGroupName { group, .. }) if &*group == "a"
        ));
    }

    #[test]
    /// Test that each variable is described, with its values placed in the flat vectors.
    fn test_describe_variables() {
        let mut model_builder = simple_model(1, None);
        let parameters = model_builder.network_builder().parameters();
        parameters.f64(Box::new(MonthlyProfileParameterBuilder::new(
            "my-monthly".into(),
            [0.5; 12],
        )));
        parameters.f64(Box::new(RbfProfileParameterBuilder::new(
            "my-rbf".into(),
            vec![(90, 0.5), (180, 0.3)],
            RadialBasisFunction::MultiQuadric { epsilon: 1.0 / 50.0 },
        )));
        let model = model_builder.build().unwrap();

        let variable_config = NetworkVariableConfigBuilder::new(model.network())
            .add_variable_config(
                &"demand-factor".into(),
                Box::new(ActivationFunction::Unit { min: 0.0, max: 10.0 }),
            )
            .unwrap()
            .add_variable_config_with_metadata(
                &"my-rbf".into(),
                Box::new(RbfProfileVariableConfig::new(Some(10), 0.0, 1.0)),
                VariableMetadata {
                    groups: vec!["profiles".to_string()],
                    description: Some("A daily profile".to_string()),
                },
            )
            .unwrap()
            .add_variable_config(
                &"my-monthly".into(),
                Box::new(MonthlyProfileVariableConfig::new([0.0; 12], [1.0; 12])),
            )
            .unwrap()
            .build();

        let infos = variable_config.describe(model.network()).unwrap();
        assert_eq!(infos.len(), 3);

        // The number of labels of each variable matches its size
        let (size_f64, size_u64) = variable_config.size(model.network()).unwrap();
        for info in &infos {
            assert_eq!(info.values.f64_labels.len(), info.f64.len());
            assert_eq!(info.values.u64_labels.len(), info.u64.len());
        }
        assert_eq!(infos.last().unwrap().f64.end, size_f64);
        assert_eq!(infos.last().unwrap().u64.end, size_u64);

        let constant = &infos[0];
        assert_eq!(constant.parameter, "demand-factor");
        assert_eq!(constant.network, None);
        assert_eq!(constant.config_type, "ActivationFunction");
        assert_eq!(constant.metadata, VariableMetadata::default());
        assert_eq!((constant.f64.clone(), constant.u64.clone()), (0..1, 0..0));
        assert_eq!(
            constant.flat_f64_labels().collect::<Vec<_>>(),
            vec!["demand-factor[value]"]
        );

        // The RBF's links give positions in the flat vectors
        let rbf = &infos[1];
        assert_eq!(rbf.config_type, "RbfProfile");
        assert_eq!(rbf.metadata.groups, vec!["profiles"]);
        assert_eq!(rbf.metadata.description.as_deref(), Some("A daily profile"));
        assert_eq!((rbf.f64.clone(), rbf.u64.clone()), (1..3, 0..2));
        assert_eq!(
            rbf.values.links,
            vec![
                ValueLink::new("point[0]", vec![1], vec![0]),
                ValueLink::new("point[1]", vec![2], vec![1]),
            ]
        );
        assert_eq!(
            rbf.flat_u64_labels().collect::<Vec<_>>(),
            vec!["my-rbf[point[0].day]", "my-rbf[point[1].day]"]
        );

        let monthly = &infos[2];
        assert_eq!(monthly.config_type, "MonthlyProfile");
        assert_eq!((monthly.f64.clone(), monthly.u64.clone()), (3..15, 2..2));
        assert_eq!(monthly.values.f64_labels[0], "Jan");
        assert_eq!(monthly.values.f64_labels[11], "Dec");

        // The description serialises to JSON with the metadata and values flattened
        let json = serde_json::to_value(rbf).unwrap();
        assert_eq!(json["parameter"], "my-rbf");
        assert_eq!(json["groups"][0], "profiles");
        assert_eq!(json["f64"]["start"], 1);
        assert_eq!(json["links"][0]["u64"][0], 0);
    }
}
