use crate::metric::{
    MetricConsumerPhase, MetricF64, MetricF64Error, MetricF64ResolutionError, MetricU64, MetricU64Error,
    MetricU64ResolutionError, UnresolvedMetricF64, UnresolvedMetricU64,
};
use crate::models::{ModelDomain, RunMetadata};
use crate::network::{
    Network, NetworkBuildError, NetworkBuilder, NetworkFinaliseError, NetworkRecorderSaveError,
    NetworkRecorderSetupError, NetworkResult, NetworkSetupError, NetworkSolverSetupError, NetworkState,
    NetworkStepError, NetworkTimings, RunDuration,
};
use crate::network_variable_config::{MultiNetworkVariableConfig, NetworkVariableConfigError};
use crate::parameters::ParameterCollectionIdMismatchError;
use crate::recorders::RecorderInternalState;
use crate::scenario::ScenarioIndex;
use crate::solvers::{MultiStateSolver, MultiStateSolverConfig, Solver, SolverConfig};
use crate::state::StateError;
use crate::timestep::Timestep;
use log::info;
use rayon::ThreadPool;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::fmt::{Display, Formatter};
use std::num::NonZeroUsize;
use std::ops::Deref;
use std::sync::Arc;
use thiserror::Error;

/// An index to another model
///
/// The index is to either a model evaluated before this model, or after this model.
#[derive(Debug, Copy, Clone)]
enum OtherNetworkIndex {
    Before(NonZeroUsize),
    After(NonZeroUsize),
}

impl OtherNetworkIndex {
    /// Create an [`OtherNetworkIndex`] from two indices.
    ///
    /// If `from_idx` is equal to `to_idx` then `None` is returned, as a model cannot reference itself.
    fn from_indices(from_idx: usize, to_idx: usize) -> Option<Self> {
        match from_idx.cmp(&to_idx) {
            Ordering::Equal => None,
            Ordering::Less => Some(Self::Before(NonZeroUsize::new(to_idx - from_idx).unwrap())),
            Ordering::Greater => Some(Self::After(NonZeroUsize::new(from_idx - to_idx).unwrap())),
        }
    }
}

#[derive(Copy, Clone, Ord, PartialOrd, Eq, PartialEq, Debug)]
pub struct MultiNetworkTransferIndex(pub usize);

impl Deref for MultiNetworkTransferIndex {
    type Target = usize;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Display for MultiNetworkTransferIndex {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A reference to an inter-network transfer in the receiving network.
///
/// Float and index transfers are stored separately, so each kind has its own sequence of
/// [`MultiNetworkTransferIndex`] values.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MultiNetworkTransferRef {
    F64(MultiNetworkTransferIndex),
    U64(MultiNetworkTransferIndex),
}

/// The number of float and index transfers into a network.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiNetworkTransferCounts {
    pub f64: usize,
    pub u64: usize,
}

/// The metric a transfer reads from the other network, with its optional first time-step value.
enum MultiNetworkTransferSource {
    F64 {
        metric: MetricF64,
        initial_value: Option<f64>,
    },
    U64 {
        metric: MetricU64,
        initial_value: Option<u64>,
    },
}

/// A special parameter that retrieves a value from a metric in another model.
struct MultiNetworkTransfer {
    /// The network to get the value from.
    from_model_idx: OtherNetworkIndex,
    /// The metric to get the value from, and where the value is stored in the receiving network.
    source: MultiNetworkTransferSource,
    /// The index of the value in the receiving network's float or index transfer values.
    index: MultiNetworkTransferIndex,
}

/// The unresolved metric a transfer reads from the other network.
enum UnresolvedTransferSource {
    F64 {
        metric: UnresolvedMetricF64,
        initial_value: Option<f64>,
    },
    U64 {
        metric: UnresolvedMetricU64,
        initial_value: Option<u64>,
    },
}

pub struct MultiNetworkTransferBuilder {
    /// Name of this transfer
    name: String,
    /// Name of the network to get the value from.
    from_model: String,
    /// Metric to get the value from, and the optional initial value.
    source: UnresolvedTransferSource,
}

impl MultiNetworkTransferBuilder {
    /// Create a transfer of a float value. `initial_value` is used on the first time-step instead
    /// of the other network's value, if it is given.
    pub fn new_f64(name: &str, from_model: &str, from_metric: UnresolvedMetricF64, initial_value: Option<f64>) -> Self {
        Self {
            name: name.to_string(),
            from_model: from_model.to_string(),
            source: UnresolvedTransferSource::F64 {
                metric: from_metric,
                initial_value,
            },
        }
    }

    /// Create a transfer of an index value. `initial_value` is used on the first time-step instead
    /// of the other network's value, if it is given.
    pub fn new_u64(name: &str, from_model: &str, from_metric: UnresolvedMetricU64, initial_value: Option<u64>) -> Self {
        Self {
            name: name.to_string(),
            from_model: from_model.to_string(),
            source: UnresolvedTransferSource::U64 {
                metric: from_metric,
                initial_value,
            },
        }
    }
}

struct MultiNetworkEntry {
    name: String,
    network: Network,
    transfers: Vec<MultiNetworkTransfer>,
    transfer_counts: MultiNetworkTransferCounts,
}

pub struct MultiNetworkEntryBuilder {
    name: String,
    network: NetworkBuilder,
    transfers: Vec<MultiNetworkTransferBuilder>,
}

impl MultiNetworkEntryBuilder {
    /// Create a new builder.
    pub fn new(name: &str, network: NetworkBuilder) -> Self {
        Self {
            name: name.to_string(),
            network,
            transfers: Vec::new(),
        }
    }

    /// Get a reference to the [`NetworkBuilder`]
    pub fn network_builder(&mut self) -> &mut NetworkBuilder {
        &mut self.network
    }

    /// Add a new unresolved transfer to the builder.
    pub fn transfer(&mut self, transfer: MultiNetworkTransferBuilder) -> &mut Self {
        self.transfers.push(transfer);
        self
    }
}

pub struct MultiNetworkModelState<S> {
    current_time_step_idx: usize,
    states: Vec<NetworkState>,
    recorder_states: Vec<Vec<Option<Box<dyn RecorderInternalState>>>>,
    solvers: Vec<S>,
}

impl<S> MultiNetworkModelState<S> {
    /// Get the current time-step index of the model state.
    pub fn current_time_step_idx(&self) -> usize {
        self.current_time_step_idx
    }

    /// The state of each network, in network order.
    pub fn network_states(&self) -> &[NetworkState] {
        &self.states
    }
}

/// Errors that can occur when setting up a multi-network model.
#[derive(Debug, Error)]
pub enum MultiNetworkModelSetupError {
    #[error("Failed to setup network `{network}`.")]
    NetworkSetupError {
        network: String,
        #[source]
        source: Box<NetworkSetupError>,
    },
    #[error("Error setting up recorder for network `{network}`.")]
    RecorderSetupError {
        network: String,
        #[source]
        source: Box<NetworkRecorderSetupError>,
    },
    #[error("Failed to setup solver for network `{network}`.")]
    SolverSetupError {
        network: String,
        #[source]
        source: Box<NetworkSolverSetupError>,
    },
    #[error("Error splitting the variable values between the networks.")]
    VariableConfigError(#[source] Box<NetworkVariableConfigError>),
}

/// Errors that can occur when stepping through (simulating) a multi-network model.
#[derive(Debug, Error)]
pub enum MultiNetworkModelStepError {
    #[error("Error stepping through network `{network}` at timestep {timestep:#?}.")]
    NetworkStepError {
        network: String,
        timestep: Timestep,
        #[source]
        source: Box<NetworkStepError>,
    },
    #[error("Failed to transfer value to `{to_network}`.")]
    TransferError {
        to_network: String,
        #[source]
        source: Box<InterNetworkTransferError>,
    },
    #[error("No more timesteps")]
    EndOfTimesteps,
    #[error("Error saving recorder for network `{network}` at timestep {timestep:#?}.")]
    RecorderSaveError {
        network: String,
        timestep: Timestep,
        #[source]
        source: Box<NetworkRecorderSaveError>,
    },
    #[error("Error flushing recorder for network `{network}`.")]
    RecorderFlushError {
        network: String,
        #[source]
        source: Box<NetworkRecorderSaveError>,
    },
}

/// Errors that can occur when finalising a multi-network model.
#[derive(Debug, Error)]
pub enum MultiNetworkModelFinaliseError {
    #[error("Error finalising network `{network}`.")]
    NetworkFinaliseError {
        network: String,
        #[source]
        source: Box<NetworkFinaliseError>,
    },
    #[error("Timing data from a different network.")]
    TimingMismatchError {
        #[source]
        source: ParameterCollectionIdMismatchError,
    },
}

#[derive(Debug, Error)]
pub enum MultiNetworkModelRunError {
    #[error("Error setting up multi-network model.")]
    SetupError(#[from] MultiNetworkModelSetupError),
    #[error("Error stepping through multi-network model.")]
    StepError(#[from] Box<MultiNetworkModelStepError>),
    #[error("Error finalising multi-network model.")]
    FinaliseError(#[from] MultiNetworkModelFinaliseError),
}

/// Internal struct for tracking model timings.
#[derive(Clone)]
pub struct MultiNetworkModelTimings {
    pub run_duration: RunDuration,
    pub network_timings: HashMap<String, NetworkTimings>,
}

impl MultiNetworkModelTimings {
    /// Timings for each network of `model`, including the time spent in each component.
    ///
    /// Collecting these adds overhead to every component calculation, so only use them to
    /// profile a model.
    pub fn new_with_component_timings(model: &MultiNetworkModel) -> Self {
        let network_timings = model
            .networks
            .iter()
            .map(|e| (e.name.clone(), NetworkTimings::new_with_component_timings(&e.network)))
            .collect();

        Self {
            run_duration: RunDuration::start(),
            network_timings,
        }
    }

    /// Timings for each network of `model`, without timings for each component.
    pub fn new_without_component_timings(model: &MultiNetworkModel) -> Self {
        let network_timings = model
            .networks
            .iter()
            .map(|e| (e.name.clone(), NetworkTimings::new_without_component_timings()))
            .collect();

        Self {
            run_duration: RunDuration::start(),
            network_timings,
        }
    }

    fn finish(&mut self) {
        self.run_duration = self.run_duration.finish();
    }

    /// Total duration of the model run in seconds.
    pub fn total_duration(&self) -> f64 {
        self.run_duration.total_duration().as_secs_f64()
    }

    pub fn timesteps_completed(&self) -> usize {
        self.network_timings
            .values()
            .map(|t| t.timesteps_completed())
            .max()
            .unwrap_or(0)
    }

    pub fn speed(&self) -> f64 {
        self.timesteps_completed() as f64 / self.total_duration()
    }

    /// Print summary statistics of the model run.
    fn print_summary_statistics(
        &self,
        entries: &[MultiNetworkEntry],
    ) -> Result<(), ParameterCollectionIdMismatchError> {
        info!("Run timing statistics:");
        info!("{: <24} | {: <10}", "Metric", "Value");
        self.run_duration.print_table(self.timesteps_completed());
        for entry in entries {
            let timing = self
                .network_timings
                .get(&entry.name)
                .expect("Network timings not found for network.");
            info!("Network: {}", entry.name);
            timing.print_table(&entry.network)?;
        }

        Ok(())
    }
}

/// The results of a model run.
///
/// Only recorders which produced a result will be present.
#[derive(Clone)]
pub struct MultiNetworkModelResult {
    pub timings: MultiNetworkModelTimings,
    pub network_results: HashMap<String, Arc<NetworkResult>>,
}

/// A MultiNetwork is a collection of models that can be run together.
pub struct MultiNetworkModel {
    domain: ModelDomain,
    networks: Vec<MultiNetworkEntry>,
    run_metadata: Option<RunMetadata>,
}

impl MultiNetworkModel {
    pub fn new(domain: ModelDomain) -> Self {
        Self {
            domain,
            networks: Vec::new(),
            run_metadata: None,
        }
    }

    /// Get a reference to the [`ModelDomain`]
    pub fn domain(&self) -> &ModelDomain {
        &self.domain
    }

    /// The metadata describing the run, if any was given.
    pub fn run_metadata(&self) -> Option<&RunMetadata> {
        self.run_metadata.as_ref()
    }

    /// Get a reference to a network by index.
    pub fn network(&self, idx: usize) -> Option<&Network> {
        self.networks.get(idx).map(|n| &n.network)
    }

    /// Get a mutable reference to a network by index.
    pub fn network_mut(&mut self, idx: usize) -> Option<&mut Network> {
        self.networks.get_mut(idx).map(|n| &mut n.network)
    }

    /// Get the index of a network by name.
    pub fn get_network_index_by_name(&self, name: &str) -> Option<usize> {
        self.networks.iter().position(|n| n.name == name)
    }

    /// The names of the networks, in the order they are solved.
    pub fn network_names(&self) -> impl Iterator<Item = &str> {
        self.networks.iter().map(|n| n.name.as_str())
    }

    /// Wait until asynchronous recorder output saved in previous timesteps has
    /// been flushed, for every network.
    pub fn flush_recorders<S>(&self, state: &mut MultiNetworkModelState<S>) -> Result<(), MultiNetworkModelStepError> {
        for (entry, recorder_states) in self.networks.iter().zip(&mut state.recorder_states) {
            entry.network.flush_recorders(recorder_states).map_err(|source| {
                MultiNetworkModelStepError::RecorderFlushError {
                    network: entry.name.clone(),
                    source: Box::new(source),
                }
            })?;
        }
        Ok(())
    }

    /// Get the name of a network by index.
    pub fn get_network_name(&self, idx: usize) -> Option<&str> {
        self.networks.get(idx).map(|n| n.name.as_str())
    }

    /// The number of networks in the model.
    pub fn num_networks(&self) -> usize {
        self.networks.len()
    }

    pub fn setup<C>(
        &self,
        solver_config: &C,
    ) -> Result<MultiNetworkModelState<Vec<Box<C::Solver>>>, MultiNetworkModelSetupError>
    where
        C: SolverConfig,
    {
        self.setup_impl(solver_config, None)
    }

    /// Setup the model with the given variable values applied to every scenario.
    ///
    /// The values are split between the networks (see [`MultiNetworkVariableConfig::split`]) and
    /// applied to each network during setup, before constant parameters are computed and the
    /// solvers are created.
    pub fn setup_with_variables<C>(
        &self,
        solver_config: &C,
        variable_config: &MultiNetworkVariableConfig,
        values_f64: &[f64],
        values_u64: &[u64],
    ) -> Result<MultiNetworkModelState<Vec<Box<C::Solver>>>, MultiNetworkModelSetupError>
    where
        C: SolverConfig,
    {
        self.setup_impl(solver_config, Some((variable_config, values_f64, values_u64)))
    }

    fn setup_impl<C>(
        &self,
        solver_config: &C,
        variables: Option<(&MultiNetworkVariableConfig, &[f64], &[u64])>,
    ) -> Result<MultiNetworkModelState<Vec<Box<C::Solver>>>, MultiNetworkModelSetupError>
    where
        C: SolverConfig,
    {
        let timesteps = self.domain.time.timesteps();
        let scenario_indices = self.domain.scenario.indices();

        // Split the variable values between the networks
        let split_values = match variables {
            Some((variable_config, values_f64, values_u64)) => Some(
                variable_config
                    .split(self, values_f64, values_u64)
                    .map_err(|source| MultiNetworkModelSetupError::VariableConfigError(Box::new(source)))?,
            ),
            None => None,
        };

        let mut states = Vec::with_capacity(self.networks.len());
        let mut recorder_states = Vec::with_capacity(self.networks.len());
        let mut solvers = Vec::with_capacity(self.networks.len());

        for (idx, entry) in self.networks.iter().enumerate() {
            let network_variables = variables
                .and_then(|(variable_config, _, _)| variable_config.network(idx))
                .zip(split_values.as_ref().and_then(|split| split.get(idx)));

            let state = match network_variables {
                Some((network_config, values)) => entry.network.setup_network_with_variables(
                    timesteps,
                    scenario_indices,
                    entry.transfer_counts,
                    network_config,
                    &values.f64,
                    &values.u64,
                ),
                None => entry
                    .network
                    .setup_network(timesteps, scenario_indices, entry.transfer_counts),
            }
            .map_err(|source| MultiNetworkModelSetupError::NetworkSetupError {
                network: entry.name.clone(),
                source: Box::new(source),
            })?;
            let recorder_state = entry
                .network
                .setup_recorders(&self.domain, self.run_metadata.as_ref())
                .map_err(|source| MultiNetworkModelSetupError::RecorderSetupError {
                    network: entry.name.clone(),
                    source: Box::new(source),
                })?;
            let solver = entry
                .network
                .setup_solver(scenario_indices, &state, solver_config)
                .map_err(|source| MultiNetworkModelSetupError::SolverSetupError {
                    network: entry.name.clone(),
                    source: Box::new(source),
                })?;

            states.push(state);
            recorder_states.push(recorder_state);
            solvers.push(solver);
        }

        Ok(MultiNetworkModelState {
            current_time_step_idx: 0,
            states,
            recorder_states,
            solvers,
        })
    }

    pub fn setup_multi_scenario<C>(
        &self,
        solver_config: &C,
    ) -> Result<MultiNetworkModelState<Box<C::Solver>>, MultiNetworkModelSetupError>
    where
        C: MultiStateSolverConfig,
    {
        let timesteps = self.domain.time.timesteps();
        let scenario_indices = self.domain.scenario.indices();

        let mut states = Vec::with_capacity(self.networks.len());
        let mut recorder_states = Vec::with_capacity(self.networks.len());
        let mut solvers = Vec::with_capacity(self.networks.len());

        for entry in &self.networks {
            let state = entry
                .network
                .setup_network(timesteps, scenario_indices, entry.transfer_counts)
                .map_err(|source| MultiNetworkModelSetupError::NetworkSetupError {
                    network: entry.name.clone(),
                    source: Box::new(source),
                })?;

            let recorder_state = entry
                .network
                .setup_recorders(&self.domain, self.run_metadata.as_ref())
                .map_err(|source| MultiNetworkModelSetupError::RecorderSetupError {
                    network: entry.name.clone(),
                    source: Box::new(source),
                })?;

            let solver = entry
                .network
                .setup_multi_scenario_solver(scenario_indices, solver_config)
                .map_err(|source| MultiNetworkModelSetupError::SolverSetupError {
                    network: entry.name.clone(),
                    source: Box::new(source),
                })?;

            states.push(state);
            recorder_states.push(recorder_state);
            solvers.push(solver);
        }

        Ok(MultiNetworkModelState {
            current_time_step_idx: 0,
            states,
            recorder_states,
            solvers,
        })
    }

    /// Compute inter model transfers
    fn compute_inter_network_transfers(
        &self,
        model_idx: usize,
        timestep: &Timestep,
        scenario_indices: &[ScenarioIndex],
        states: &mut [NetworkState],
    ) -> Result<(), MultiNetworkModelStepError> {
        // Get references to the models before and after this model
        let (before_models, after_models) = self.networks.split_at(model_idx);
        let (this_model, after_models) = after_models.split_first().unwrap();
        // Get references to the states before and after this model
        let (before, after) = states.split_at_mut(model_idx);
        let (this_models_state, after) = after.split_first_mut().unwrap();

        // Compute inter-model transfers for all scenarios
        for scenario_index in scenario_indices.iter() {
            compute_inter_network_transfers(
                timestep,
                scenario_index,
                &this_model.transfers,
                this_models_state,
                before_models,
                before,
                after_models,
                after,
            )
            .map_err(|source| MultiNetworkModelStepError::TransferError {
                to_network: this_model.name.clone(),
                source: Box::new(source),
            })?;
        }

        Ok(())
    }

    /// Perform a single time-step of the multi1-model.
    pub fn step<S>(
        &self,
        state: &mut MultiNetworkModelState<Vec<Box<S>>>,
        thread_pool: Option<&ThreadPool>,
        timings: &mut MultiNetworkModelTimings,
    ) -> Result<(), MultiNetworkModelStepError>
    where
        S: Solver,
    {
        let timestep = self
            .domain
            .time
            .timesteps()
            .get(state.current_time_step_idx)
            .ok_or(MultiNetworkModelStepError::EndOfTimesteps)?;

        let scenario_indices = self.domain.scenario.indices();

        for (idx, entry) in self.networks.iter().enumerate() {
            let step_start = crate::clock::Instant::now();

            let timing = timings
                .network_timings
                .get_mut(&entry.name)
                .expect("Network timings not found for network.");

            // Perform inter-model state updates
            self.compute_inter_network_transfers(idx, timestep, scenario_indices, &mut state.states)?;

            let sub_model_solvers = state.solvers.get_mut(idx).unwrap();
            let sub_model_states = state.states.get_mut(idx).unwrap();

            // Perform sub-model step
            match thread_pool {
                Some(pool) => pool
                    .install(|| {
                        entry
                            .network
                            .step_par(timestep, scenario_indices, sub_model_solvers, sub_model_states, timing)
                    })
                    .map_err(|source| MultiNetworkModelStepError::NetworkStepError {
                        network: entry.name.clone(),
                        timestep: *timestep,
                        source: Box::new(source),
                    })?,
                None => entry
                    .network
                    .step(timestep, scenario_indices, sub_model_solvers, sub_model_states, timing)
                    .map_err(|source| MultiNetworkModelStepError::NetworkStepError {
                        network: entry.name.clone(),
                        timestep: *timestep,
                        source: Box::new(source),
                    })?,
            }

            let sub_model_recorder_states = state.recorder_states.get_mut(idx).unwrap();

            entry
                .network
                .save_recorders(
                    timestep,
                    scenario_indices,
                    sub_model_states,
                    sub_model_recorder_states,
                    timing,
                )
                .map_err(|source| MultiNetworkModelStepError::RecorderSaveError {
                    network: entry.name.clone(),
                    timestep: *timestep,
                    source: Box::new(source),
                })?;

            timing.complete_step(step_start.elapsed(), scenario_indices.len());
        }

        // Finally increment the time-step index
        state.current_time_step_idx += 1;

        Ok(())
    }

    pub fn step_multi_scenario<S>(
        &self,
        state: &mut MultiNetworkModelState<Box<S>>,
        thread_pool: &ThreadPool,
        timings: &mut MultiNetworkModelTimings,
    ) -> Result<(), MultiNetworkModelStepError>
    where
        S: MultiStateSolver,
    {
        let timestep = self
            .domain
            .time
            .timesteps()
            .get(state.current_time_step_idx)
            .ok_or(MultiNetworkModelStepError::EndOfTimesteps)?;

        let scenario_indices = self.domain.scenario.indices();

        for (idx, entry) in self.networks.iter().enumerate() {
            let step_start = crate::clock::Instant::now();

            let timing = timings
                .network_timings
                .get_mut(&entry.name)
                .expect("Network timings not found for network.");

            // Perform inter-model state updates
            self.compute_inter_network_transfers(idx, timestep, scenario_indices, &mut state.states)?;

            let sub_model_solvers = state.solvers.get_mut(idx).unwrap();
            let sub_model_states = state.states.get_mut(idx).unwrap();

            // Perform sub-model step
            thread_pool
                .install(|| {
                    entry.network.step_multi_scenario(
                        timestep,
                        scenario_indices,
                        sub_model_solvers,
                        sub_model_states,
                        timing,
                    )
                })
                .map_err(|source| MultiNetworkModelStepError::NetworkStepError {
                    network: entry.name.clone(),
                    timestep: *timestep,
                    source: Box::new(source),
                })?;

            let sub_model_recorder_states = state.recorder_states.get_mut(idx).unwrap();

            entry
                .network
                .save_recorders(
                    timestep,
                    scenario_indices,
                    sub_model_states,
                    sub_model_recorder_states,
                    timing,
                )
                .map_err(|source| MultiNetworkModelStepError::RecorderSaveError {
                    network: entry.name.clone(),
                    timestep: *timestep,
                    source: Box::new(source),
                })?;

            timing.complete_step(step_start.elapsed(), scenario_indices.len());
        }

        // Finally increment the time-step index
        state.current_time_step_idx += 1;

        Ok(())
    }

    pub fn finalise<S>(
        &self,
        state: MultiNetworkModelState<Vec<Box<S>>>,
        mut timings: MultiNetworkModelTimings,
    ) -> Result<MultiNetworkModelResult, MultiNetworkModelFinaliseError>
    where
        S: Solver,
    {
        let network_results = self
            .networks
            .iter()
            .zip(state.states)
            .zip(state.recorder_states)
            .map(|((entry, mut sub_model_state), sub_model_recorder_states)| {
                let sub_model_ms_states = sub_model_state.all_metric_set_internal_states_mut();

                let result = entry
                    .network
                    .finalise(
                        self.domain.scenario.indices(),
                        sub_model_ms_states,
                        sub_model_recorder_states,
                    )
                    .map_err(|source| MultiNetworkModelFinaliseError::NetworkFinaliseError {
                        network: entry.name.clone(),
                        source: Box::new(source),
                    })?;

                Ok((entry.name.clone(), Arc::new(result)))
            })
            .collect::<Result<HashMap<_, _>, _>>()?;

        timings.finish();
        timings
            .print_summary_statistics(&self.networks)
            .map_err(|source| MultiNetworkModelFinaliseError::TimingMismatchError { source })?;

        Ok(MultiNetworkModelResult {
            network_results,
            timings,
        })
    }

    pub fn finalise_multi_scenario<S>(
        &self,
        state: MultiNetworkModelState<Box<S>>,
        mut timings: MultiNetworkModelTimings,
    ) -> Result<MultiNetworkModelResult, MultiNetworkModelFinaliseError>
    where
        S: MultiStateSolver,
    {
        let network_results = self
            .networks
            .iter()
            .zip(state.states)
            .zip(state.recorder_states)
            .map(|((entry, mut sub_model_state), sub_model_recorder_states)| {
                let sub_model_ms_states = sub_model_state.all_metric_set_internal_states_mut();

                let result = entry
                    .network
                    .finalise(
                        self.domain.scenario.indices(),
                        sub_model_ms_states,
                        sub_model_recorder_states,
                    )
                    .map_err(|source| MultiNetworkModelFinaliseError::NetworkFinaliseError {
                        network: entry.name.clone(),
                        source: Box::new(source),
                    })?;

                Ok((entry.name.clone(), Arc::new(result)))
            })
            .collect::<Result<HashMap<_, _>, _>>()?;

        timings.finish();
        timings
            .print_summary_statistics(&self.networks)
            .map_err(|source| MultiNetworkModelFinaliseError::TimingMismatchError { source })?;

        Ok(MultiNetworkModelResult {
            network_results,
            timings,
        })
    }

    /// Run the model through the given time-steps.
    ///
    /// This method will setup state and solvers, and then run the model through the time-steps.
    /// It does not collect the time spent in each component; use
    /// [`MultiNetworkModel::run_with_timings`] for that.
    pub fn run<C>(&self, solver_config: &C) -> Result<MultiNetworkModelResult, MultiNetworkModelRunError>
    where
        C: SolverConfig,
    {
        self.run_with_timings(
            solver_config,
            MultiNetworkModelTimings::new_without_component_timings(self),
        )
    }

    /// Run the model through the given time-steps, collecting `timings`.
    ///
    /// Use [`MultiNetworkModelTimings::new_with_component_timings`] to profile the time spent in
    /// each component.
    pub fn run_with_timings<C>(
        &self,
        solver_config: &C,
        mut timings: MultiNetworkModelTimings,
    ) -> Result<MultiNetworkModelResult, MultiNetworkModelRunError>
    where
        C: SolverConfig,
    {
        let mut state = self.setup(solver_config)?;

        self.run_with_state(&mut state, solver_config, &mut timings)?;

        let result = self.finalise(state, timings)?;

        Ok(result)
    }

    /// Run the model with the given variable values applied to every scenario.
    ///
    /// See [`MultiNetworkModel::setup_with_variables`] for details of how the values are applied.
    pub fn run_with_variables<C>(
        &self,
        solver_config: &C,
        variable_config: &MultiNetworkVariableConfig,
        values_f64: &[f64],
        values_u64: &[u64],
    ) -> Result<MultiNetworkModelResult, MultiNetworkModelRunError>
    where
        C: SolverConfig,
    {
        let mut state = self.setup_with_variables(solver_config, variable_config, values_f64, values_u64)?;
        let mut timings = MultiNetworkModelTimings::new_without_component_timings(self);

        self.run_with_state(&mut state, solver_config, &mut timings)?;

        let result = self.finalise(state, timings)?;

        Ok(result)
    }

    /// Run the model with the provided states and solvers.
    pub fn run_with_state<C>(
        &self,
        state: &mut MultiNetworkModelState<Vec<Box<C::Solver>>>,
        solver_config: &C,
        timings: &mut MultiNetworkModelTimings,
    ) -> Result<(), MultiNetworkModelRunError>
    where
        C: SolverConfig,
    {
        // Setup thread pool if running in parallel
        let pool = if solver_config.parallel() {
            Some(super::build_thread_pool(solver_config.threads()))
        } else {
            None
        };

        loop {
            match self.step(state, pool.as_ref(), timings) {
                Ok(_) => {}
                Err(MultiNetworkModelStepError::EndOfTimesteps) => break,
                Err(e) => return Err(MultiNetworkModelRunError::StepError(Box::new(e))),
            }
        }

        Ok(())
    }

    /// Run the model through the given time-steps.
    ///
    /// This method will setup state and solvers, and then run the model through the time-steps.
    /// It does not collect the time spent in each component; use
    /// [`MultiNetworkModel::run_multi_scenario_with_timings`] for that.
    pub fn run_multi_scenario<C>(&self, solver_config: &C) -> Result<MultiNetworkModelResult, MultiNetworkModelRunError>
    where
        C: MultiStateSolverConfig,
    {
        self.run_multi_scenario_with_timings(
            solver_config,
            MultiNetworkModelTimings::new_without_component_timings(self),
        )
    }

    /// Run the model through the given time-steps, collecting `timings`.
    ///
    /// Use [`MultiNetworkModelTimings::new_with_component_timings`] to profile the time spent in
    /// each component.
    pub fn run_multi_scenario_with_timings<C>(
        &self,
        solver_config: &C,
        mut timings: MultiNetworkModelTimings,
    ) -> Result<MultiNetworkModelResult, MultiNetworkModelRunError>
    where
        C: MultiStateSolverConfig,
    {
        let mut state = self.setup_multi_scenario(solver_config)?;

        self.run_multi_scenario_with_state(&mut state, solver_config, &mut timings)?;

        let result = self.finalise_multi_scenario(state, timings)?;

        Ok(result)
    }

    /// Run the model with the provided states and solvers.
    pub fn run_multi_scenario_with_state<C>(
        &self,
        state: &mut MultiNetworkModelState<Box<C::Solver>>,
        settings: &C,
        timings: &mut MultiNetworkModelTimings,
    ) -> Result<(), MultiNetworkModelRunError>
    where
        C: MultiStateSolverConfig,
    {
        let num_threads = if settings.parallel() { settings.threads() } else { 1 };
        // Setup thread pool
        let pool = super::build_thread_pool(num_threads);

        loop {
            match self.step_multi_scenario(state, &pool, timings) {
                Ok(_) => {}
                Err(MultiNetworkModelStepError::EndOfTimesteps) => break,
                Err(e) => return Err(MultiNetworkModelRunError::StepError(Box::new(e))),
            }
        }

        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum MultiNetworkModelBuilderError {
    #[error("Error building network `{name}`.")]
    NetworkBuilderError {
        name: String,
        #[source]
        source: Box<NetworkBuildError>,
    },
    #[error("Network `{network_name}` not found when resolving transfer.")]
    NetworkNotFoundForTransfer { name: String, network_name: String },
    #[error("Could not resolve f64 metric for transfer `{name}` attribute.")]
    ResolveMetricF64ForTransferError {
        name: String,
        #[source]
        source: MetricF64ResolutionError,
    },
    #[error("Could not resolve index metric for transfer `{name}` attribute.")]
    ResolveMetricU64ForTransferError {
        name: String,
        #[source]
        source: MetricU64ResolutionError,
    },
    #[error("Duplicate network name `{name}` found.")]
    DuplicateNetworkName { name: String },
    #[error("Duplicate transfer name `{transfer}` found in network `{network}`.")]
    DuplicateTransferName { transfer: String, network: String },
    #[error("Transfer `{name}` in network `{network}` cannot transfer from itself.")]
    TransferToSelf { name: String, network: String },
}

pub struct MultiNetworkModelBuilder {
    domain: ModelDomain,
    networks: Vec<MultiNetworkEntryBuilder>,
    run_metadata: Option<RunMetadata>,
}

impl MultiNetworkModelBuilder {
    pub fn new(domain: ModelDomain) -> Self {
        Self {
            domain,
            networks: Vec::new(),
            run_metadata: None,
        }
    }

    /// Set the metadata describing the run, which the model's Arrow and Parquet outputs record.
    pub fn run_metadata(&mut self, run_metadata: RunMetadata) -> &mut Self {
        self.run_metadata = Some(run_metadata);
        self
    }

    /// Get a reference to the [`MultiNetworkEntryBuilder`]
    pub fn entry_builder(&mut self, name: &str) -> Option<&mut MultiNetworkEntryBuilder> {
        self.networks.iter_mut().find(|nb| nb.name == name)
    }

    pub fn network(&mut self, network: MultiNetworkEntryBuilder) -> &mut Self {
        self.networks.push(network);
        self
    }

    pub fn build(self) -> Result<MultiNetworkModel, MultiNetworkModelBuilderError> {
        let mut networks = Vec::with_capacity(self.networks.len());
        let mut network_map = HashMap::with_capacity(self.networks.len());
        let mut resolution_maps = Vec::with_capacity(self.networks.len());

        for (i, entry_builder) in self.networks.into_iter().enumerate() {
            let name = entry_builder.name;
            // Build a map of transfer names to their indices for this network
            let mut transfers_map = HashMap::with_capacity(entry_builder.transfers.len());
            let mut counts = MultiNetworkTransferCounts::default();
            // Each transfer's slot, kept so the second pass below does not number them again.
            let mut transfer_indices = Vec::with_capacity(entry_builder.transfers.len());
            for t in entry_builder.transfers.iter() {
                // Float and index transfers are numbered separately, as they are stored separately.
                let idx = match t.source {
                    UnresolvedTransferSource::F64 { .. } => {
                        counts.f64 += 1;
                        MultiNetworkTransferRef::F64(MultiNetworkTransferIndex(counts.f64 - 1))
                    }
                    UnresolvedTransferSource::U64 { .. } => {
                        counts.u64 += 1;
                        MultiNetworkTransferRef::U64(MultiNetworkTransferIndex(counts.u64 - 1))
                    }
                };
                let transfer_name = t.name.clone();
                if transfers_map.contains_key(&transfer_name) {
                    return Err(MultiNetworkModelBuilderError::DuplicateTransferName {
                        transfer: transfer_name,
                        network: name,
                    });
                }

                transfers_map.insert(transfer_name, idx);
                transfer_indices.push(match idx {
                    MultiNetworkTransferRef::F64(i) | MultiNetworkTransferRef::U64(i) => i,
                });
            }

            let (mut network, resolution_map) =
                entry_builder
                    .network
                    .build(&self.domain, &transfers_map)
                    .map_err(|source| MultiNetworkModelBuilderError::NetworkBuilderError {
                        name: name.clone(),
                        source: Box::new(source),
                    })?;
            network.set_name(name.clone());

            networks.push((name.clone(), network, entry_builder.transfers, transfer_indices, counts));
            resolution_maps.push(resolution_map);

            if network_map.contains_key(&name) {
                return Err(MultiNetworkModelBuilderError::DuplicateNetworkName { name });
            }

            network_map.insert(name.clone(), i);
        }

        let mut entries = Vec::with_capacity(networks.len());
        for (name, network, unresolved_transfers, transfer_indices, transfer_counts) in networks {
            let transfers = unresolved_transfers
                .iter()
                .zip(transfer_indices)
                .map(|(t, index)| {
                    let idx = network_map.get(&t.from_model).copied().ok_or_else(|| {
                        MultiNetworkModelBuilderError::NetworkNotFoundForTransfer {
                            name: t.name.clone(),
                            network_name: t.from_model.clone(),
                        }
                    })?;

                    let r_map = &resolution_maps[idx];

                    // The consumer phase is after the "from" model has been stepped, so we resolve the metric in the "after" phase.
                    let source = match &t.source {
                        UnresolvedTransferSource::F64 { metric, initial_value } => {
                            let metric = metric.resolve(r_map, MetricConsumerPhase::After).map_err(|source| {
                                MultiNetworkModelBuilderError::ResolveMetricF64ForTransferError {
                                    name: t.name.clone(),
                                    source,
                                }
                            })?;
                            MultiNetworkTransferSource::F64 {
                                metric,
                                initial_value: *initial_value,
                            }
                        }
                        UnresolvedTransferSource::U64 { metric, initial_value } => {
                            let metric = metric.resolve(r_map, MetricConsumerPhase::After).map_err(|source| {
                                MultiNetworkModelBuilderError::ResolveMetricU64ForTransferError {
                                    name: t.name.clone(),
                                    source,
                                }
                            })?;
                            MultiNetworkTransferSource::U64 {
                                metric,
                                initial_value: *initial_value,
                            }
                        }
                    };

                    let from_model_idx = OtherNetworkIndex::from_indices(idx, entries.len()).ok_or_else(|| {
                        MultiNetworkModelBuilderError::TransferToSelf {
                            name: t.name.clone(),
                            network: name.clone(),
                        }
                    })?;

                    Ok(MultiNetworkTransfer {
                        from_model_idx,
                        source,
                        index,
                    })
                })
                .collect::<Result<Vec<_>, MultiNetworkModelBuilderError>>()?;

            entries.push({
                MultiNetworkEntry {
                    name,
                    network,
                    transfers,
                    transfer_counts,
                }
            })
        }

        Ok(MultiNetworkModel {
            domain: self.domain,
            networks: entries,
            run_metadata: self.run_metadata,
        })
    }
}

#[derive(Debug, Error)]
pub enum InterNetworkTransferError {
    #[error("Error retrieving value to transfer to other network `{other_network}`.")]
    RetrievingTransferValue {
        other_network: String,
        #[source]
        source: MetricF64Error,
    },
    #[error("Error retrieving index value to transfer to other network `{other_network}`.")]
    RetrievingIndexTransferValue {
        other_network: String,
        #[source]
        source: MetricU64Error,
    },
    #[error("Error setting transfer in receiving network `{other_network}`.")]
    SettingTransferValue {
        other_network: String,
        #[source]
        source: StateError,
    },
}

/// Calculate inter-model parameters for the given scenario index.
///
///
#[allow(clippy::too_many_arguments)] // This function is not too unreadable with 8 arguments.
fn compute_inter_network_transfers(
    timestep: &Timestep,
    scenario_index: &ScenarioIndex,
    inter_network_transfers: &[MultiNetworkTransfer],
    state: &mut NetworkState,
    before_models: &[MultiNetworkEntry],
    before_states: &[NetworkState],
    after_models: &[MultiNetworkEntry],
    after_states: &[NetworkState],
) -> Result<(), InterNetworkTransferError> {
    // Iterate through all of the inter-model transfers
    for transfer in inter_network_transfers {
        // Determine which model and state we are getting the value from
        let (other_network, other_model_state) = match transfer.from_model_idx {
            OtherNetworkIndex::Before(i) => {
                let rev_i = before_states.len() - i.get();
                (&before_models[rev_i], &before_states[rev_i])
            }
            OtherNetworkIndex::After(i) => (&after_models[i.get() - 1], &after_states[i.get() - 1]),
        };
        let other_state = other_model_state.state(scenario_index);

        let result = match &transfer.source {
            MultiNetworkTransferSource::F64 { metric, initial_value } => {
                // Use the initial value if it is given and it is the first time-step; otherwise
                // get the value from the other model's state/metric.
                let value = match timestep.is_first().then_some(*initial_value).flatten() {
                    Some(initial_value) => initial_value,
                    None => metric
                        .get_value(&other_network.network, other_state)
                        .map_err(|source| InterNetworkTransferError::RetrievingTransferValue {
                            other_network: other_network.name.clone(),
                            source,
                        })?,
                };
                state
                    .state_mut(scenario_index)
                    .set_inter_network_transfer_value(transfer.index, value)
            }
            MultiNetworkTransferSource::U64 { metric, initial_value } => {
                let value = match timestep.is_first().then_some(*initial_value).flatten() {
                    Some(initial_value) => initial_value,
                    None => metric
                        .get_value(&other_network.network, other_state)
                        .map_err(|source| InterNetworkTransferError::RetrievingIndexTransferValue {
                            other_network: other_network.name.clone(),
                            source,
                        })?,
                };
                state
                    .state_mut(scenario_index)
                    .set_inter_network_transfer_value_u64(transfer.index, value)
            }
        };

        result.map_err(|source| InterNetworkTransferError::SettingTransferValue {
            other_network: other_network.name.clone(),
            source,
        })?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{MultiNetworkEntryBuilder, MultiNetworkModelBuilder, MultiNetworkModelTimings};
    use crate::models::ModelDomainBuilder;
    use crate::network::NetworkBuilder;
    use crate::scenario::{ScenarioDomainBuilder, ScenarioGroupBuilder};
    use crate::solvers::ClpSolverSettings;
    use crate::test_utils::{default_time_domain_builder, simple_network};

    /// Test basic [`MultiNetworkModel`] functionality by running two independent models.
    #[test]
    fn test_multi_model_step() {
        // Create two simple models
        let time_builder = default_time_domain_builder();

        let mut scenario_builder = ScenarioDomainBuilder::default();
        let scenario_group = ScenarioGroupBuilder::new("test-scenario", 2);
        scenario_builder.with_group(scenario_group);

        let mut domain_builder = ModelDomainBuilder::new(time_builder);
        domain_builder.scenario(scenario_builder);
        let domain = domain_builder.build().unwrap();

        let mut builder = MultiNetworkModelBuilder::new(domain);

        let mut network1 = NetworkBuilder::default();
        simple_network(&mut network1, "test-scenario", 2);
        let network1_entry = MultiNetworkEntryBuilder::new("network1", network1);
        builder.network(network1_entry);

        let mut network2 = NetworkBuilder::default();
        simple_network(&mut network2, "test-scenario", 2);
        let network2_entry = MultiNetworkEntryBuilder::new("network2", network2);
        builder.network(network2_entry);

        let multi_model = builder.build().unwrap();

        let mut state = multi_model
            .setup(&ClpSolverSettings::default())
            .expect("Failed to setup multi1-model.");

        let mut timings = MultiNetworkModelTimings::new_with_component_timings(&multi_model);

        multi_model
            .step(&mut state, None, &mut timings)
            .expect("Failed to step multi1-model.");
    }

    #[test]
    fn test_duplicate_network_names() {
        let time_builder = default_time_domain_builder();

        let mut builder = MultiNetworkModelBuilder::new(ModelDomainBuilder::new(time_builder).build().unwrap());

        builder.network(MultiNetworkEntryBuilder::new("network1", NetworkBuilder::default()));
        builder.network(MultiNetworkEntryBuilder::new("network1", NetworkBuilder::default()));

        assert!(builder.build().is_err());
    }
}
