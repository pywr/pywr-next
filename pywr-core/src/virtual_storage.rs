use crate::NodeIndex;
use crate::aggregated_node::RelationshipBuildError;
use crate::metric::{
    MetricConsumerPhase, MetricF64, MetricF64Error, MetricF64ResolutionError, SimpleMetricF64Error, UnresolvedMetricF64,
};
use crate::network::{DependentAttribute, Network, ResolutionMaps, VirtualStorageIndex};
use crate::node::{NodeMeta, StorageConstraints, StorageInitialVolume, UnresolvedNode, UnresolvedStorageInitialVolume};
use crate::state::{NetworkStateError, State, StateError, VirtualStorageState};
use crate::timestep::Timestep;
use jiff::civil::{Date, DateTime};
use std::num::NonZeroUsize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VirtualStorageNodeBuilderError {
    #[error("Index not found in resolution map.")]
    IndexNotFound,
    #[error("Could not resolve f64 metric for `{attr}` attribute.")]
    ResolveMetricF64Error {
        attr: String,
        #[source]
        source: MetricF64ResolutionError,
    },
    #[error("Could not simplify f64 metric for `{attr}` attribute.")]
    CouldNotSimplifyMetricF64 {
        attr: String,
        #[source]
        source: MetricF64Error,
    },
    #[error("Reference to node not found.")]
    NodeIndexNotFound { node: UnresolvedNode },
    #[error(
        "Found {num_factors} factors and {num_nodes} nodes. The number of factors should equal the number of nodes."
    )]
    IncorrectNumberOfFactors { num_factors: usize, num_nodes: usize },
    #[error("Error building relationship.")]
    RelationshipBuildError(#[from] RelationshipBuildError),
}

/// Builder for creating a [`VirtualStorageNode`] node.
#[derive(Debug)]
pub struct VirtualStorageNodeBuilder {
    name: UnresolvedNode,
    nodes: Vec<UnresolvedNode>,
    factors: Vec<f64>,
    initial_volume: UnresolvedStorageInitialVolume,
    reset: VirtualStorageReset,
    reset_volume: VirtualStorageResetVolume,
    rolling_window: Option<NonZeroUsize>,
    active_period: VirtualStorageActivePeriod,
    cost: Option<UnresolvedMetricF64>,
    max_volume: Option<UnresolvedMetricF64>,
    min_volume: Option<UnresolvedMetricF64>,
}

impl VirtualStorageNodeBuilder {
    /// `factors` holds one factor for each node, in the same order.
    pub fn new<N: Into<UnresolvedNode>>(
        name: N,
        nodes: &[UnresolvedNode],
        factors: &[f64],
        initial_volume: UnresolvedStorageInitialVolume,
        reset: VirtualStorageReset,
        reset_volume: VirtualStorageResetVolume,
        active_period: VirtualStorageActivePeriod,
    ) -> Self {
        let name = name.into();
        Self {
            name,
            nodes: nodes.to_vec(),
            factors: factors.to_vec(),
            initial_volume,
            reset,
            reset_volume,
            rolling_window: None,
            active_period,
            cost: None,
            max_volume: None,
            min_volume: None,
        }
    }

    pub fn name(&self) -> &UnresolvedNode {
        &self.name
    }

    /// The slice of regular node names linked to the virtual storage builder.
    pub fn nodes(&self) -> &[UnresolvedNode] {
        &self.nodes
    }

    /// The factor for each node, in the same order as [`Self::nodes`].
    pub fn factors(&self) -> &[f64] {
        &self.factors
    }

    pub fn sub_name(&mut self, sub_name: &str) -> &mut Self {
        self.name.set_sub_name(sub_name);
        self
    }

    /// The metrics this virtual storage node's attributes are calculated from, as the virtual storage node at `index`.
    #[must_use]
    pub(crate) fn attribute_metrics(
        &self,
        index: VirtualStorageIndex,
    ) -> Vec<(DependentAttribute, &UnresolvedMetricF64)> {
        [
            (DependentAttribute::VirtualStorageMinVolume(index), &self.min_volume),
            (DependentAttribute::VirtualStorageMaxVolume(index), &self.max_volume),
            (DependentAttribute::VirtualStorageCost(index), &self.cost),
        ]
        .into_iter()
        .filter_map(|(attribute, metric)| Some((attribute, metric.as_ref()?)))
        .collect()
    }

    /// The metrics of this virtual storage node's attributes that the solver reads when a
    /// time-step starts and that can be calculated from any metric, by the attribute's name.
    ///
    /// The volume bounds aren't included: they must already be simple metrics, which don't change
    /// within a time-step.
    pub(crate) fn attribute_metrics_mut(&mut self) -> Vec<(&'static str, &mut UnresolvedMetricF64)> {
        self.cost.iter_mut().map(|metric| ("cost", metric)).collect()
    }

    pub fn cost(&mut self, cost: UnresolvedMetricF64) -> &mut Self {
        self.cost = Some(cost);
        self
    }

    pub fn max_volume(&mut self, max_volume: UnresolvedMetricF64) -> &mut Self {
        self.max_volume = Some(max_volume);
        self
    }

    pub fn min_volume(&mut self, min_volume: UnresolvedMetricF64) -> &mut Self {
        self.min_volume = Some(min_volume);
        self
    }

    pub fn rolling_window(&mut self, rolling_window: NonZeroUsize) -> &mut Self {
        self.rolling_window = Some(rolling_window);
        self
    }

    /// Build a [`StorageConstraints`] from the builder.
    fn build_storage_constraints(
        &self,
        resolution_maps: &ResolutionMaps,
    ) -> Result<StorageConstraints, VirtualStorageNodeBuilderError> {
        let min_volume = self
            .min_volume
            .as_ref()
            .map(|min_volume| {
                min_volume
                    .resolve(resolution_maps, MetricConsumerPhase::Before)
                    .map_err(|source| VirtualStorageNodeBuilderError::ResolveMetricF64Error {
                        attr: "min_volume".to_string(),
                        source,
                    })?
                    .try_into()
                    .map_err(|source| VirtualStorageNodeBuilderError::CouldNotSimplifyMetricF64 {
                        attr: "min_volume".to_string(),
                        source,
                    })
            })
            .transpose()?;

        let max_volume = self
            .max_volume
            .as_ref()
            .map(|max_volume| {
                max_volume
                    .resolve(resolution_maps, MetricConsumerPhase::Before)
                    .map_err(|source| VirtualStorageNodeBuilderError::ResolveMetricF64Error {
                        attr: "max_volume".to_string(),
                        source,
                    })?
                    .try_into()
                    .map_err(|source| VirtualStorageNodeBuilderError::CouldNotSimplifyMetricF64 {
                        attr: "max_volume".to_string(),
                        source,
                    })
            })
            .transpose()?;

        let storage_constraints = StorageConstraints::new(min_volume, max_volume);

        Ok(storage_constraints)
    }

    fn build_storage_initial_volume(
        &self,
        resolution_maps: &ResolutionMaps,
    ) -> Result<StorageInitialVolume, VirtualStorageNodeBuilderError> {
        match &self.initial_volume {
            UnresolvedStorageInitialVolume::Absolute(iv) => Ok(StorageInitialVolume::Absolute(*iv)),
            UnresolvedStorageInitialVolume::Proportional(iv) => Ok(StorageInitialVolume::Proportional(*iv)),
            UnresolvedStorageInitialVolume::DistributedAbsolute {
                absolute,
                prior_max_volume,
            } => {
                let prior_max_volume = prior_max_volume
                    .resolve(resolution_maps, MetricConsumerPhase::Before)
                    .map_err(|source| VirtualStorageNodeBuilderError::ResolveMetricF64Error {
                        attr: "prior_max_volume".to_string(),
                        source,
                    })?
                    .try_into()
                    .map_err(|source| VirtualStorageNodeBuilderError::CouldNotSimplifyMetricF64 {
                        attr: "prior_max_volume".to_string(),
                        source,
                    })?;
                Ok(StorageInitialVolume::DistributedAbsolute {
                    absolute: *absolute,
                    prior_max_volume,
                })
            }
            UnresolvedStorageInitialVolume::DistributedProportional {
                proportion,
                total_volume,
                prior_max_volume,
            } => {
                let total_volume = total_volume
                    .resolve(resolution_maps, MetricConsumerPhase::Before)
                    .map_err(|source| VirtualStorageNodeBuilderError::ResolveMetricF64Error {
                        attr: "total_volume".to_string(),
                        source,
                    })?
                    .try_into()
                    .map_err(|source| VirtualStorageNodeBuilderError::CouldNotSimplifyMetricF64 {
                        attr: "total_volume".to_string(),
                        source,
                    })?;
                let prior_max_volume = prior_max_volume
                    .resolve(resolution_maps, MetricConsumerPhase::Before)
                    .map_err(|source| VirtualStorageNodeBuilderError::ResolveMetricF64Error {
                        attr: "prior_max_volume".to_string(),
                        source,
                    })?
                    .try_into()
                    .map_err(|source| VirtualStorageNodeBuilderError::CouldNotSimplifyMetricF64 {
                        attr: "prior_max_volume".to_string(),
                        source,
                    })?;

                Ok(StorageInitialVolume::DistributedProportional {
                    total_volume,
                    proportion: *proportion,
                    prior_max_volume,
                })
            }
        }
    }

    pub fn build(
        &self,
        resolution_maps: &ResolutionMaps,
    ) -> Result<VirtualStorageNode, VirtualStorageNodeBuilderError> {
        let index = resolution_maps
            .virtual_storage_node
            .get(&self.name)
            .ok_or(VirtualStorageNodeBuilderError::IndexNotFound)?;
        let meta = NodeMeta::from_unresolved_name(self.name.clone(), *index);

        if self.factors.len() != self.nodes.len() {
            return Err(VirtualStorageNodeBuilderError::IncorrectNumberOfFactors {
                num_factors: self.factors.len(),
                num_nodes: self.nodes.len(),
            });
        }
        let nodes = self
            .nodes
            .iter()
            .map(|unresolved| {
                resolution_maps.nodes.get(unresolved).copied().ok_or_else(|| {
                    VirtualStorageNodeBuilderError::NodeIndexNotFound {
                        node: unresolved.clone(),
                    }
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let cost = self
            .cost
            .as_ref()
            .map(|cost| cost.resolve(resolution_maps, MetricConsumerPhase::Before))
            .transpose()
            .map_err(|source| VirtualStorageNodeBuilderError::ResolveMetricF64Error {
                attr: "cost".to_string(),
                source,
            })?;

        let vs = VirtualStorageNode {
            meta,
            nodes,
            factors: self.factors.clone(),
            initial_volume: self.build_storage_initial_volume(resolution_maps)?,
            storage_constraints: self.build_storage_constraints(resolution_maps)?,
            reset: self.reset.clone(),
            reset_volume: self.reset_volume.clone(),
            rolling_window: self.rolling_window,
            active_period: self.active_period.clone(),
            cost,
        };

        Ok(vs)
    }
}

/// Defines when the virtual storage volume should be reset.
#[derive(Debug, Clone)]
pub enum VirtualStorageReset {
    Never,
    /// Reset each year in the first time-step on or after this date.
    ///
    /// A date that doesn't exist in a year, such as 29 February, is taken as the first day after it.
    DayOfYear {
        day: i8,
        month: i8,
    },
    /// Reset every `months` months, in the first time-step of a month.
    ///
    /// `initial_months` is the number of months of the first period that passed before the first
    /// time-step. It brings the first reset forward. If it equals `months`, the first reset is in
    /// the first time-step.
    NumberOfMonths {
        months: i32,
        initial_months: i32,
    },
}

/// When resetting the virtual storage volume, this enum defines how much volume to set.
///
/// The first time-step starts from the initial volume, unless a reset falls on it.
#[derive(Debug, Clone)]
pub enum VirtualStorageResetVolume {
    Initial,
    Max,
}

/// Active periods for a virtual storage node.
#[derive(Debug, Clone)]
pub enum VirtualStorageActivePeriod {
    Always,
    /// Active from the start date up to, but not including, the end date in each year.
    ///
    /// The period wraps around the year end if the end date is earlier in the year than the start
    /// date. It is the whole year if the two dates are the same.
    Period {
        start_day: i8,
        start_month: i8,
        end_day: i8,
        end_month: i8,
    },
}

impl VirtualStorageActivePeriod {
    fn is_active(&self, timestep: &Date) -> bool {
        match self {
            Self::Always => true,
            Self::Period {
                start_day,
                start_month,
                end_day,
                end_month,
            } => {
                let current = (timestep.month(), timestep.day());
                let start = (*start_month, *start_day);
                let end = (*end_month, *end_day);

                if start < end {
                    // Period does not wrap around the year end
                    start <= current && current < end
                } else {
                    // Period wraps around the year end
                    start <= current || current < end
                }
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum VirtualStorageError {
    #[error("Network state error.")]
    NetworkStateError(#[from] NetworkStateError),
    #[error("State error.")]
    StateError(#[from] StateError),
    #[error("Simple metric error.")]
    SimpleMetricError(#[from] SimpleMetricF64Error),
}

/// A component that represents a virtual storage constraint.
///
/// Virtual storage are not part of the main network but can have their volume "used" by
/// association with real nodes. Flow through one or more nodes lowers the virtual storage
/// volume by a corresponding factor. Flow can be constrained in those nodes
/// if it were to violate the virtual storage's min or max volume limits.
///
/// Virtual storage volume can be reset at different frequencies. See [`VirtualStorageReset`]
/// for the choices. In addition, a rolling window can be provided as a number of time-steps.
/// Volume is recovered into the virtual storage after this number of time-steps once per time-step
/// with the oldest value added back to the volume. The volume missing at the start, or after a
/// reset, is taken to have been used evenly in the earlier time-steps that are still in the window.
/// With a window of `n` time-steps it is recovered over the next `n - 1` time-steps; with a window
/// of one time-step it is recovered at once.
#[derive(Debug)]
pub struct VirtualStorageNode {
    meta: NodeMeta<VirtualStorageIndex>,
    nodes: Vec<NodeIndex>,
    factors: Vec<f64>,
    initial_volume: StorageInitialVolume,
    storage_constraints: StorageConstraints,
    reset: VirtualStorageReset,
    reset_volume: VirtualStorageResetVolume,
    rolling_window: Option<NonZeroUsize>,
    active_period: VirtualStorageActivePeriod,
    cost: Option<MetricF64>,
}

impl VirtualStorageNode {
    pub fn name(&self) -> &str {
        self.meta.name()
    }

    /// Get a node's sub_name
    pub fn sub_name(&self) -> &str {
        self.meta.sub_name()
    }

    /// Get a node's full name
    pub fn full_name(&self) -> (&str, &str) {
        self.meta.full_name()
    }

    pub fn index(&self) -> VirtualStorageIndex {
        *self.meta.index()
    }

    pub fn default_state(&self) -> VirtualStorageState {
        VirtualStorageState::new(0.0, 0.0, self.rolling_window)
    }

    /// The virtual storage's cost, or `None` if it has no cost.
    ///
    /// This cost only applies to the nodes that aggregate it; see
    /// [`NodeBuilder::cost_agg_func`](crate::node::NodeBuilder::cost_agg_func).
    pub fn get_cost(&self, network: &Network, state: &State) -> Result<Option<f64>, MetricF64Error> {
        self.cost.as_ref().map(|m| m.get_value(network, state)).transpose()
    }

    pub fn before(&self, timestep: &Timestep, state: &mut State) -> Result<(), VirtualStorageError> {
        let do_reset = if timestep.is_first() {
            // Set the initial volume if it is the first timestep.
            true
        } else if !self.is_active(timestep) {
            // Make sure volume is reset outside the active period
            true
        } else {
            // Otherwise we check the reset condition against the last reset. The first time-step
            // counts as a reset.
            let last_reset = state
                .get_network_state()
                .get_virtual_storage_last_reset(&self.index())?;

            match (&self.reset, last_reset) {
                (VirtualStorageReset::Never, _) => false,
                (_, None) => true,
                (VirtualStorageReset::DayOfYear { day, month }, Some(last_reset)) => {
                    // Reset if the date has been reached since the last reset. The date itself
                    // might not have a time-step.
                    reset_year(&timestep.date, *day, *month) > reset_year(&last_reset.date, *day, *month)
                }
                (VirtualStorageReset::NumberOfMonths { months, initial_months }, Some(last_reset)) => {
                    // The first period could have started before the first time-step, unless the
                    // first time-step started a new period.
                    let prior_months = if last_reset.is_first() && initial_months < months {
                        *initial_months
                    } else {
                        0
                    };
                    months_since_last_reset(&timestep.date, &last_reset.date) + prior_months >= *months
                }
            }
        };

        if do_reset {
            let max_volume = self.get_max_volume(state)?;
            let initial_volume = self.initial_volume.get_absolute_initial_volume(max_volume, state)?;

            // The first time-step starts from the initial volume, unless a reset falls on it
            let reset_volume = match &self.reset_volume {
                VirtualStorageResetVolume::Max if !timestep.is_first() || self.resets_on_first(timestep) => max_volume,
                VirtualStorageResetVolume::Max | VirtualStorageResetVolume::Initial => initial_volume,
            };

            state.reset_virtual_storage_node_volume(self.meta.index(), reset_volume, timestep, max_volume)?;

            // Reset the rolling history if defined. The volume missing after the reset is taken
            // to have been used in the earlier time-steps that are still in the window.
            if self.rolling_window.is_some() {
                state.reset_virtual_storage_history(self.meta.index(), max_volume - reset_volume)?;
            }
        }
        // Recover the oldest volume from a rolling window
        if self.rolling_window.is_some() {
            state.recover_virtual_storage_last_historical_volume(self.meta.index(), timestep)?;
        }

        Ok(())
    }

    /// Whether a reset falls on the first time-step, as opposed to before the model starts.
    ///
    /// An annual reset falls on it if it starts on the reset date. A monthly reset falls on it if
    /// all of the first period passed before the model starts.
    fn resets_on_first(&self, timestep: &Timestep) -> bool {
        match &self.reset {
            VirtualStorageReset::Never => false,
            VirtualStorageReset::DayOfYear { day, month } => {
                (timestep.date.month(), timestep.date.day()) == (*month, *day)
            }
            VirtualStorageReset::NumberOfMonths { months, initial_months } => initial_months >= months,
        }
    }

    pub fn nodes(&self) -> &[NodeIndex] {
        &self.nodes
    }

    pub fn iter_nodes_with_factors(&self) -> impl Iterator<Item = (&NodeIndex, f64)> + '_ {
        self.nodes.iter().zip(self.factors.iter()).map(|(n, f)| (n, *f))
    }

    pub fn get_min_volume(&self, state: &State) -> Result<f64, SimpleMetricF64Error> {
        self.storage_constraints
            .get_min_volume(&state.get_simple_parameter_values())
    }

    pub fn get_max_volume(&self, state: &State) -> Result<f64, SimpleMetricF64Error> {
        self.storage_constraints
            .get_max_volume(&state.get_simple_parameter_values())
    }

    /// Return the available and missing volume as a tuple (available, missing).
    pub fn get_available_volume_bounds(&self, state: &State) -> Result<(f64, f64), VirtualStorageError> {
        let min_vol = self.get_min_volume(state)?;
        let max_vol = self.get_max_volume(state)?;

        let current_volume = state.get_network_state().get_virtual_storage_volume(&self.index())?;

        let available = (current_volume - min_vol).max(0.0);
        let missing = (max_vol - current_volume).max(0.0);
        Ok((available, missing))
    }

    /// Returns true if the virtual storage is active (i.e. it has no period where it is inactive) .
    pub fn is_active(&self, timestep: &Timestep) -> bool {
        self.active_period.is_active(&timestep.date.date())
    }
}

/// The year in which the most recent annual reset date, on or before `current`, fell.
fn reset_year(current: &DateTime, day: i8, month: i8) -> i16 {
    if (current.month(), current.day()) >= (month, day) {
        current.year()
    } else {
        current.year() - 1
    }
}

/// Calculate the number of months between `current` [Timestep] and the `last_reset` [Timestep].
fn months_since_last_reset(current: &DateTime, last_reset: &DateTime) -> i32 {
    (current.year() - last_reset.year()) as i32 * 12 + current.month() as i32 - last_reset.month() as i32
}

#[cfg(test)]
mod tests {
    use crate::metric::UnresolvedMetricF64;
    use crate::models::{ModelBuilder, ModelDomainBuilder};
    use crate::network::{NetworkBuildError, NetworkBuilder};
    use crate::node::{
        CostAggFunc, NodeBuilder, NodeBuilderError, NodeType, UnresolvedNode, UnresolvedStorageInitialVolume,
    };
    use crate::parameters::ControlCurveInterpolatedParameterBuilder;
    use crate::recorders::{AssertionF64RecorderBuilder, AssertionFnRecorderBuilder};
    use crate::scenario::ScenarioIndex;
    use crate::test_utils::{default_domain, run_all_solvers, simple_model};
    use crate::timestep::{TimeDomainBuilder, Timestep, TimestepDuration};
    use crate::virtual_storage::{
        VirtualStorageActivePeriod, VirtualStorageNodeBuilder, VirtualStorageNodeBuilderError, VirtualStorageReset,
        VirtualStorageResetVolume, months_since_last_reset,
    };
    use jiff::civil::{Date, date};
    use ndarray::Array;
    use std::collections::HashMap;
    use std::num::{NonZeroU64, NonZeroUsize};

    /// Test the calculation of number of months since last reset
    #[test]
    fn test_months_since_last_reset() {
        let current = date(2022, 12, 31).at(0, 0, 0, 0);
        let last_reset = date(2022, 12, 31).at(0, 0, 0, 0);
        assert_eq!(months_since_last_reset(&current, &last_reset), 0);

        let current = date(2023, 12, 31).at(0, 0, 0, 0);
        let last_reset = date(2022, 12, 31).at(0, 0, 0, 0);

        assert_eq!(months_since_last_reset(&current, &last_reset), 12);

        let current = date(2023, 1, 1).at(0, 0, 0, 0);
        let last_reset = date(2022, 12, 31).at(0, 0, 0, 0);

        assert_eq!(months_since_last_reset(&current, &last_reset), 1);

        let current = date(2022, 12, 1).at(0, 0, 0, 0);
        let last_reset = date(2022, 12, 31).at(0, 0, 0, 0);
        assert_eq!(months_since_last_reset(&current, &last_reset), 0);
    }

    /// Test the virtual storage constraints
    #[test]
    fn test_basic_virtual_storage() {
        let mut network_builder = NetworkBuilder::default();

        let input_node = NodeBuilder::new(("input", "input"), NodeType::Input);
        network_builder.node(input_node);

        let mut link_node0 = NodeBuilder::new(("link", "link"), NodeType::Link);
        link_node0.sub_name("0");
        network_builder.node(link_node0);

        let mut output_node0 = NodeBuilder::new(("output", "output"), NodeType::Output);
        output_node0.sub_name("0").max_flow(10.0.into()).cost((-10.0).into());
        network_builder.node(output_node0);

        network_builder.connect(("input", "input"), UnresolvedNode::new("link", "0"));
        network_builder.connect(UnresolvedNode::new("link", "0"), UnresolvedNode::new("output", "0"));

        let mut link_node1 = NodeBuilder::new(("link", "link"), NodeType::Link);
        link_node1.sub_name("1");
        network_builder.node(link_node1);

        let mut output_node1 = NodeBuilder::new(("output", "output"), NodeType::Output);
        output_node1.sub_name("1").max_flow(10.0.into()).cost((-10.0).into());
        network_builder.node(output_node1);

        network_builder.connect(("input", "input"), UnresolvedNode::new("link", "1"));
        network_builder.connect(UnresolvedNode::new("link", "1"), UnresolvedNode::new("output", "1"));

        // Virtual storage with contributions from link-node0 than link-node1
        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("virtual-storage", "virtual_storage"),
            &[UnresolvedNode::new("link", "0"), UnresolvedNode::new("link", "1")],
            &[2.0, 1.0],
            UnresolvedStorageInitialVolume::Absolute(100.0),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );

        vs_builder.max_volume(100.0.into());

        network_builder.virtual_storage_node(vs_builder);

        // With a demand of 10 on each link node. The virtual storage will deplete at a rate of
        // 30 per day.
        let expected_vol = |ts: &Timestep, _si: &ScenarioIndex| (70.0 - ts.index as f64 * 30.0).max(0.0);
        let recorder = AssertionFnRecorderBuilder::new(
            "vs-volume",
            UnresolvedMetricF64::VirtualStorageVolume(("virtual-storage", "virtual_storage").into()),
            expected_vol,
        );

        network_builder.recorder(Box::new(recorder));

        // Set-up assertion for "link" node
        let expected = |ts: &Timestep, _si: &ScenarioIndex| {
            if ts.index < 3 { 10.0 } else { 0.0 }
        };
        let recorder = AssertionFnRecorderBuilder::new(
            "link-0-flow",
            UnresolvedMetricF64::NodeOutFlow(UnresolvedNode::new("link", "0")),
            expected,
        );
        network_builder.recorder(Box::new(recorder));

        // Set-up assertion for "input" node
        let expected = |ts: &Timestep, _si: &ScenarioIndex| {
            if ts.index < 4 { 10.0 } else { 0.0 }
        };
        let recorder = AssertionFnRecorderBuilder::new(
            "link-1-flow",
            UnresolvedMetricF64::NodeOutFlow(UnresolvedNode::new("link", "1")),
            expected,
        );
        network_builder.recorder(Box::new(recorder));

        let domain = default_domain();
        let model = ModelBuilder::new(domain, network_builder).build().unwrap();
        // Test all solvers
        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    #[test]
    /// Test that a list of factors shorter or longer than the list of nodes is refused
    fn test_virtual_storage_node_incorrect_number_of_factors() {
        for factors in [&[1.0][..], &[1.0, 1.0, 1.0]] {
            let mut network_builder = NetworkBuilder::default();
            network_builder
                .node(NodeBuilder::input(("input", "input")))
                .node(NodeBuilder::output(("output", "output")));
            network_builder.connect(("input", "input"), ("output", "output"));

            let vs_builder = VirtualStorageNodeBuilder::new(
                ("vs", "virtual_storage"),
                &[("input", "input").into(), ("output", "output").into()],
                factors,
                UnresolvedStorageInitialVolume::Absolute(0.0),
                VirtualStorageReset::Never,
                VirtualStorageResetVolume::Initial,
                VirtualStorageActivePeriod::Always,
            );
            network_builder.virtual_storage_node(vs_builder);

            let build_err = network_builder
                .build(&default_domain(), &HashMap::new())
                .expect_err("Builder should error.");

            if let NetworkBuildError::VirtualStorageNodeBuilderError { name, source } = &build_err
                && let VirtualStorageNodeBuilderError::IncorrectNumberOfFactors { num_factors, num_nodes } =
                    source.as_ref()
            {
                assert_eq!(name.to_string(), "vs[virtual_storage]");
                assert_eq!(*num_factors, factors.len());
                assert_eq!(*num_nodes, 2);
            } else {
                panic!("Incorrect error returned, expected IncorrectNumberOfFactors: {build_err:?}");
            }
        }
    }

    #[test]
    /// Test virtual storage node costs
    fn test_virtual_storage_node_costs() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();

        // Make the input use any VS costs
        let name = ("input", "input").into();
        let node = network_builder.node_builder(&name).unwrap();
        node.cost_agg_func(CostAggFunc::Max).unwrap();

        let nodes = vec![("input", "input").into()];
        // Virtual storage node cost is high enough to prevent any flow

        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("vs", "virtual_storage"),
            &nodes,
            &[1.0],
            UnresolvedStorageInitialVolume::Proportional(1.0),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );
        vs_builder.cost(20.0.into()).max_volume(100.0.into());

        network_builder.virtual_storage_node(vs_builder);

        let expected = Array::zeros((366, 1));

        let recorder = AssertionF64RecorderBuilder::new(
            "output-flow",
            UnresolvedMetricF64::NodeInFlow(("output", "output").into()),
            expected,
        );
        network_builder.recorder(Box::new(recorder));

        let model = model_builder.build().unwrap();

        // Test all solvers
        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    #[test]
    /// A node's cost metric includes the costs of its virtual storage nodes.
    fn test_node_cost_metric_includes_virtual_storage_costs() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();

        // The input sums its local cost and those of its virtual storage nodes.
        let name = ("input", "input").into();
        let node = network_builder.node_builder(&name).unwrap();
        node.cost(3.0.into()).cost_agg_func(CostAggFunc::Sum).unwrap();

        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("vs", "virtual_storage"),
            &[("input", "input").into()],
            &[1.0],
            UnresolvedStorageInitialVolume::Proportional(1.0),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );
        vs_builder.cost(2.0.into()).max_volume(f64::MAX.into());
        network_builder.virtual_storage_node(vs_builder);

        for (node, cost) in [("input", 5.0), ("link", 0.0), ("output", -10.0)] {
            let recorder = AssertionF64RecorderBuilder::new(
                &format!("{node}-cost"),
                UnresolvedMetricF64::NodeCost((node, node).into()),
                Array::from_elem((366, 1), cost),
            );
            network_builder.recorder(Box::new(recorder));
        }

        let model = model_builder.build().unwrap();

        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    #[test]
    /// A virtual storage node's cost read from the cost of a node that applies it can't be
    /// evaluated, so building the network fails rather than overflowing the stack.
    fn test_virtual_storage_cost_from_its_own_node_cost() {
        let mut network_builder = NetworkBuilder::default();
        let mut input = NodeBuilder::input(("input", "input"));
        input.cost(3.0.into()).cost_agg_func(CostAggFunc::Sum).unwrap();
        network_builder
            .node(input)
            .node(NodeBuilder::output(("output", "output")));
        network_builder.connect(("input", "input"), ("output", "output"));

        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("vs", "virtual_storage"),
            &[("input", "input").into()],
            &[1.0],
            UnresolvedStorageInitialVolume::Proportional(1.0),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );
        vs_builder
            .cost(UnresolvedMetricF64::NodeCost(("input", "input").into()))
            .max_volume(f64::MAX.into());
        network_builder.virtual_storage_node(vs_builder);

        let build_err = network_builder
            .build(&default_domain(), &HashMap::new())
            .expect_err("Builder should error.");

        let NetworkBuildError::CircularAttributeReference { cycle } = &build_err else {
            panic!("Incorrect error returned: {build_err:?}");
        };
        assert!(
            cycle
                == "the Cost of node `input[input]` is calculated from the Cost of virtual storage node `vs[virtual_storage]`, which is calculated from the Cost of node `input[input]`"
                || cycle
                    == "the Cost of virtual storage node `vs[virtual_storage]` is calculated from the Cost of node `input[input]`, which is calculated from the Cost of virtual storage node `vs[virtual_storage]`",
            "{cycle}"
        );
    }

    #[test]
    /// Virtual storage node resets every month. This test will check that a parameter which
    /// uses the derived proportional volume receives the correct value after each reset.
    fn test_virtual_storage_node_cost_dynamic() {
        // This test needs to be run over a period of time to see the cost change
        let start = date(2020, 1, 1).at(0, 0, 0, 0);
        let end = date(2020, 12, 31).at(0, 0, 0, 0);
        let duration = TimestepDuration::Days(NonZeroU64::new(1).unwrap());

        let mut model_builder = simple_model(1, Some(TimeDomainBuilder::new(start, end, duration)));
        let network_builder = model_builder.network_builder();

        // Make the input use any VS costs
        let name = ("input", "input").into();
        let node = network_builder.node_builder(&name).unwrap();
        node.cost_agg_func(CostAggFunc::Max).unwrap();

        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("vs", "virtual_storage"),
            &[("input", "input").into()],
            &[1.0],
            UnresolvedStorageInitialVolume::Proportional(1.0),
            VirtualStorageReset::NumberOfMonths {
                months: 1,
                initial_months: 0,
            },
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );
        vs_builder
            .cost(UnresolvedMetricF64::new_parameter_before("cost"))
            .max_volume(100.0.into());

        network_builder.virtual_storage_node(vs_builder);

        // Virtual storage node cost increases with decreasing volume
        let mut cost_param = ControlCurveInterpolatedParameterBuilder::before(
            "cost".into(),
            UnresolvedMetricF64::VirtualStorageProportionalVolume(("vs", "virtual_storage").into()),
        );

        cost_param.value(0.0.into()).value(20.0.into());

        network_builder.parameters().f64(Box::new(cost_param));

        let expected = |ts: &Timestep, _si: &ScenarioIndex| {
            // Calculate the current volume within each month
            // This should be the absolute volume at the start of each, which is then used
            // to calculate the cost.
            let mut volume = 100.0;
            for dom in 1..ts.date.day() {
                let demand_met = (1.0 + ts.index as f64 - (ts.date.day() - dom) as f64).min(12.0);
                volume -= demand_met;
            }

            if volume >= 50.0 {
                (1.0 + ts.index as f64).min(12.0)
            } else {
                0.0
            }
        };

        let recorder = AssertionFnRecorderBuilder::new(
            "output-flow",
            UnresolvedMetricF64::NodeInFlow(("output", "output").into()),
            expected,
        );
        network_builder.recorder(Box::new(recorder));

        let model = model_builder.build().unwrap();

        // Test all solvers
        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    /// A virtual storage on `nodes` with a constant `cost`, a large volume and no reset.
    fn cost_vs_builder(
        name: &str,
        nodes: &[UnresolvedNode],
        factors: &[f64],
        cost: f64,
        active_period: VirtualStorageActivePeriod,
    ) -> VirtualStorageNodeBuilder {
        let mut vs_builder = VirtualStorageNodeBuilder::new(
            (name, "virtual_storage"),
            nodes,
            factors,
            UnresolvedStorageInitialVolume::Proportional(1.0),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            active_period,
        );
        vs_builder.cost(cost.into()).max_volume(1000.0.into());
        vs_builder
    }

    /// Build `model_builder` and check the output receives `expected` on every time-step.
    fn assert_output_flow(
        mut model_builder: ModelBuilder,
        expected: impl Fn(&Timestep) -> f64 + Send + Sync + 'static,
    ) {
        let recorder = AssertionFnRecorderBuilder::new(
            "output-flow",
            UnresolvedMetricF64::NodeInFlow(("output", "output").into()),
            move |ts: &Timestep, _si: &ScenarioIndex| expected(ts),
        );
        model_builder.network_builder().recorder(Box::new(recorder));
        let model = model_builder.build().unwrap();
        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    /// The flow the simple model delivers when nothing stops it.
    fn unconstrained_flow(ts: &Timestep) -> f64 {
        (1.0 + ts.index as f64).min(12.0)
    }

    #[test]
    /// The virtual storage cost is multiplied by the node's factor. A cost of 6 is less than the
    /// demand's benefit of 10, but with a factor of 2 it is more.
    fn test_virtual_storage_node_cost_factor() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();
        network_builder
            .node_builder(&("input", "input").into())
            .unwrap()
            .cost_agg_func(CostAggFunc::Sum)
            .unwrap();
        network_builder.virtual_storage_node(cost_vs_builder(
            "vs",
            &[("input", "input").into()],
            &[2.0],
            6.0,
            VirtualStorageActivePeriod::Always,
        ));

        assert_output_flow(model_builder, |_| 0.0);
    }

    #[test]
    /// A virtual storage in which the node's factor is zero is left out, rather than adding a
    /// cost of zero. Otherwise `Min` would be zero here, and the cost of 20 from the other
    /// virtual storage would not stop the flow.
    fn test_virtual_storage_node_cost_zero_factor() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();
        network_builder
            .node_builder(&("input", "input").into())
            .unwrap()
            .cost_agg_func(CostAggFunc::Min)
            .unwrap();
        for (name, factor, cost) in [("vs1", 0.0, 50.0), ("vs2", 1.0, 20.0)] {
            network_builder.virtual_storage_node(cost_vs_builder(
                name,
                &[("input", "input").into()],
                &[factor],
                cost,
                VirtualStorageActivePeriod::Always,
            ));
        }

        assert_output_flow(model_builder, |_| 0.0);
    }

    #[test]
    /// With `Sum`, the costs of every virtual storage the node belongs to add up. Each cost alone
    /// is less than the demand's benefit of 10, but together they are more.
    fn test_virtual_storage_node_cost_sum() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();
        network_builder
            .node_builder(&("input", "input").into())
            .unwrap()
            .cost_agg_func(CostAggFunc::Sum)
            .unwrap();
        for (name, cost) in [("vs1", 4.0), ("vs2", 7.0)] {
            network_builder.virtual_storage_node(cost_vs_builder(
                name,
                &[("input", "input").into()],
                &[1.0],
                cost,
                VirtualStorageActivePeriod::Always,
            ));
        }

        assert_output_flow(model_builder, |_| 0.0);
    }

    #[test]
    /// A node without a cost of its own aggregates only the virtual storage costs, so `Min` of a
    /// single cost of 20 is 20, not the minimum of 20 and zero.
    fn test_virtual_storage_node_cost_min_without_local_cost() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();
        network_builder
            .node_builder(&("input", "input").into())
            .unwrap()
            .cost_agg_func(CostAggFunc::Min)
            .unwrap();
        network_builder.virtual_storage_node(cost_vs_builder(
            "vs",
            &[("input", "input").into()],
            &[1.0],
            20.0,
            VirtualStorageActivePeriod::Always,
        ));

        assert_output_flow(model_builder, |_| 0.0);
    }

    #[test]
    /// A virtual storage's cost does not apply outside its active period. The model runs in
    /// January and the virtual storage is only active in February.
    fn test_virtual_storage_node_cost_inactive() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();
        network_builder
            .node_builder(&("input", "input").into())
            .unwrap()
            .cost_agg_func(CostAggFunc::Max)
            .unwrap();
        network_builder.virtual_storage_node(cost_vs_builder(
            "vs",
            &[("input", "input").into()],
            &[1.0],
            20.0,
            VirtualStorageActivePeriod::Period {
                start_day: 1,
                start_month: 2,
                end_day: 28,
                end_month: 2,
            },
        ));

        assert_output_flow(model_builder, unconstrained_flow);
    }

    #[test]
    /// A node has one cost aggregation, so setting a different one is an error.
    fn test_conflicting_cost_agg_func() {
        let mut node = NodeBuilder::input(("input", "input"));
        node.cost_agg_func(CostAggFunc::Sum).unwrap();
        // Setting the same function again is allowed.
        node.cost_agg_func(CostAggFunc::Sum).unwrap();

        let err = node.cost_agg_func(CostAggFunc::Max).unwrap_err();
        assert!(matches!(
            err,
            NodeBuilderError::ConflictingCostAggFunc {
                existing: CostAggFunc::Sum,
                requested: CostAggFunc::Max
            }
        ));
    }

    #[test]
    /// Test virtual storage rolling window constraint
    fn test_virtual_storage_node_rolling_constraint() {
        let mut model_builder = simple_model(1, None);
        let network_builder = model_builder.network_builder();

        // Virtual storage with contributions from input
        // Max volume is 2.5 and is assumed to start full
        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("virtual-storage", "virtual_storage"),
            &[("input", "input").into()],
            &[1.0],
            UnresolvedStorageInitialVolume::Absolute(2.5),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            VirtualStorageActivePeriod::Always,
        );
        vs_builder
            .rolling_window(NonZeroUsize::new(5).unwrap())
            .max_volume(2.5.into());

        network_builder.virtual_storage_node(vs_builder);

        // Expected values will follow a pattern set by the first few time-steps
        let expected = |ts: &Timestep, _si: &ScenarioIndex| {
            match ts.index % 5 {
                //                               Vol   Abs   Recovered = New vol.
                0 => 1.0, // End of day licence: 2.5 - 1.0 + 0.0 = 1.5
                1 => 1.5, // End of day licence: 1.5 - 1.5 + 0.0 = 0.0
                2 => 0.0, // End of day licence: 0.0 - 0.0 + 0.0 = 0.0
                3 => 0.0, // End of day licence: 0.0 - 0.0 + 0.0 = 0.0
                4 => 0.0, // End of day licence: 0.0 - 0.0 + 0.0 = 0.0
                _ => panic!("Unexpected timestep index"),
            }
        };

        let recorder = AssertionFnRecorderBuilder::new(
            "output-flow",
            UnresolvedMetricF64::NodeInFlow(("output", "output").into()),
            expected,
        );
        network_builder.recorder(Box::new(recorder));

        let model = model_builder.build().unwrap();

        // Test all solvers
        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    /// [`assert_volume`] with a rolling window of 5 time-steps.
    ///
    /// The 20 units missing at the start are recovered in shares of 5 over the second to fifth
    /// time-steps.
    fn assert_rolling_volume(
        time: TimeDomainBuilder,
        reset: VirtualStorageReset,
        reset_volume: VirtualStorageResetVolume,
        max_flow: f64,
        expected: fn(&Timestep, &ScenarioIndex) -> f64,
    ) {
        assert_volume(time, NonZeroUsize::new(5), reset, reset_volume, max_flow, expected);
    }

    /// Run a model with a virtual storage that has a maximum volume of 100 and an initial volume of
    /// 80, and check its volume at the end of each time-step.
    ///
    /// The input can supply `max_flow`, all of which is demanded.
    fn assert_volume(
        time: TimeDomainBuilder,
        window: Option<NonZeroUsize>,
        reset: VirtualStorageReset,
        reset_volume: VirtualStorageResetVolume,
        max_flow: f64,
        expected: fn(&Timestep, &ScenarioIndex) -> f64,
    ) {
        let mut network_builder = NetworkBuilder::default();

        let mut input = NodeBuilder::input(("input", "input"));
        input.max_flow(max_flow.into());
        network_builder.node(input);
        let mut output = NodeBuilder::output(("output", "output"));
        output.cost((-10.0).into());
        network_builder.node(output);
        network_builder.connect(("input", "input"), ("output", "output"));

        let mut vs_builder = VirtualStorageNodeBuilder::new(
            ("vs", "virtual_storage"),
            &[("input", "input").into()],
            &[1.0],
            UnresolvedStorageInitialVolume::Absolute(80.0),
            reset,
            reset_volume,
            VirtualStorageActivePeriod::Always,
        );
        vs_builder.max_volume(100.0.into());
        if let Some(window) = window {
            vs_builder.rolling_window(window);
        }
        network_builder.virtual_storage_node(vs_builder);

        network_builder.recorder(Box::new(AssertionFnRecorderBuilder::new(
            "vs-volume",
            UnresolvedMetricF64::VirtualStorageVolume(("vs", "virtual_storage").into()),
            expected,
        )));

        let domain = ModelDomainBuilder::new(time).build().unwrap();
        let model = ModelBuilder::new(domain, network_builder).build().unwrap();
        run_all_solvers(&model, &["ipm-ocl-f64", "ipm-simd"], &[], &[]);
    }

    fn time_domain(end: Date, duration: TimestepDuration) -> TimeDomainBuilder {
        TimeDomainBuilder::new(date(2021, 1, 1).at(0, 0, 0, 0), end.at(0, 0, 0, 0), duration)
    }

    /// An annual reset happens in the first time-step after its date if none falls on it.
    #[test]
    fn test_annual_reset_between_timesteps() {
        assert_volume(
            // Time-steps start on 1, 8, 15 and 22 January
            time_domain(date(2021, 1, 22), TimestepDuration::Days(NonZeroU64::new(7).unwrap())),
            None,
            VirtualStorageReset::DayOfYear { day: 10, month: 1 },
            VirtualStorageResetVolume::Max,
            1.0,
            |ts, _| [73.0, 66.0, 93.0, 86.0][ts.index],
        );
    }

    /// An annual reset happens once, not in every time-step of its date.
    #[test]
    fn test_annual_reset_once_with_hourly_timesteps() {
        assert_volume(
            time_domain(date(2021, 1, 3), TimestepDuration::Hours(NonZeroU64::new(1).unwrap())),
            None,
            VirtualStorageReset::DayOfYear { day: 2, month: 1 },
            VirtualStorageResetVolume::Max,
            // One unit per hour
            24.0,
            |ts, _| match ts.index {
                i @ 0..24 => 79.0 - i as f64,
                i => 99.0 - (i - 24) as f64,
            },
        );
    }

    /// An annual reset on 29 February happens on 1 March in other years.
    #[test]
    fn test_annual_reset_on_leap_day() {
        for year in [2021, 2024] {
            assert_volume(
                // The third day is 1 March in 2021 and 29 February in 2024
                TimeDomainBuilder::new(
                    date(year, 2, 27).at(0, 0, 0, 0),
                    date(year, 3, 2).at(0, 0, 0, 0),
                    TimestepDuration::Days(NonZeroU64::new(1).unwrap()),
                ),
                None,
                VirtualStorageReset::DayOfYear { day: 29, month: 2 },
                VirtualStorageResetVolume::Max,
                1.0,
                |ts, _| [79.0, 78.0, 99.0, 98.0, 97.0][ts.index],
            );
        }
    }

    /// The initial months bring only the first reset forward.
    #[test]
    fn test_monthly_reset_with_initial_months() {
        assert_volume(
            time_domain(date(2021, 5, 3), TimestepDuration::Days(NonZeroU64::new(1).unwrap())),
            None,
            VirtualStorageReset::NumberOfMonths {
                months: 3,
                initial_months: 2,
            },
            VirtualStorageResetVolume::Max,
            // Exact in binary, so the volumes are too
            0.125,
            |ts, _| {
                // Resets on 1 February and 1 May
                let (start, volume) = match ts.index {
                    0..31 => (0, 80.0),
                    31..120 => (31, 100.0),
                    _ => (120, 100.0),
                };
                volume - 0.125 * (ts.index - start + 1) as f64
            },
        );
    }

    /// A reset on the first time-step's date resets the volume, as in v1.
    #[test]
    fn test_annual_reset_on_first_timestep() {
        assert_volume(
            time_domain(date(2021, 1, 5), TimestepDuration::Days(NonZeroU64::new(1).unwrap())),
            None,
            VirtualStorageReset::DayOfYear { day: 1, month: 1 },
            VirtualStorageResetVolume::Max,
            1.0,
            |ts, _| 99.0 - ts.index as f64,
        );
    }

    /// Initial months equal to the months reset the volume in the first time-step, as in v1. The
    /// next reset is a whole period later.
    #[test]
    fn test_monthly_reset_on_first_timestep() {
        assert_volume(
            time_domain(date(2021, 3, 3), TimestepDuration::Days(NonZeroU64::new(1).unwrap())),
            None,
            VirtualStorageReset::NumberOfMonths {
                months: 2,
                initial_months: 2,
            },
            VirtualStorageResetVolume::Max,
            0.125,
            |ts, _| {
                // Resets on 1 January and 1 March
                let start = if ts.index < 59 { 0 } else { 59 };
                100.0 - 0.125 * (ts.index - start + 1) as f64
            },
        );
    }

    /// A rolling window of one time-step holds no earlier time-steps, so the volume missing at the
    /// start is recovered at once.
    #[test]
    fn test_rolling_window_of_one_timestep() {
        assert_volume(
            time_domain(date(2021, 1, 5), TimestepDuration::Days(NonZeroU64::new(1).unwrap())),
            NonZeroUsize::new(1),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            1.0,
            |_, _| 99.0,
        );
    }

    /// The volume missing at the start is recovered evenly over the rest of the window, whatever the
    /// length of the time-steps. The first time-step starts from the initial volume, as in v1.
    #[test]
    fn test_rolling_window_recovers_initial_missing_volume() {
        for (end, duration) in [
            (date(2021, 1, 2), TimestepDuration::Hours(NonZeroU64::new(1).unwrap())),
            (date(2021, 1, 10), TimestepDuration::Days(NonZeroU64::new(1).unwrap())),
            (date(2021, 3, 1), TimestepDuration::Days(NonZeroU64::new(7).unwrap())),
            // Time-steps with different lengths
            (date(2021, 12, 1), TimestepDuration::Frequency("1mo".to_string())),
        ] {
            assert_rolling_volume(
                time_domain(end, duration),
                VirtualStorageReset::Never,
                VirtualStorageResetVolume::Initial,
                0.0,
                |ts, _| (80.0 + 5.0 * ts.index as f64).min(100.0),
            );
        }
    }

    /// The first time-step starts from the initial volume when it isn't on a reset date, even when
    /// resets are to the maximum volume. No volume is missing after such a reset, so there is none
    /// to recover.
    #[test]
    fn test_rolling_window_reset_to_max_volume() {
        assert_rolling_volume(
            time_domain(date(2021, 2, 10), TimestepDuration::Days(NonZeroU64::new(1).unwrap())),
            // Reset while some of the initial missing volume is still to be recovered
            VirtualStorageReset::DayOfYear { day: 3, month: 1 },
            VirtualStorageResetVolume::Max,
            0.0,
            |ts, _| match ts.index {
                0 => 80.0,
                1 => 85.0,
                _ => 100.0,
            },
        );
    }

    /// Used volume is recovered in full, and no more, when time-steps have different lengths.
    #[test]
    fn test_rolling_window_recovers_used_volume_with_uneven_timesteps() {
        assert_rolling_volume(
            time_domain(date(2021, 12, 1), TimestepDuration::Frequency("1mo".to_string())),
            VirtualStorageReset::Never,
            VirtualStorageResetVolume::Initial,
            0.5,
            |ts, _| {
                // Half a unit per day over the last five months, including this one.
                const DAYS: [f64; 12] = [31.0, 28.0, 31.0, 30.0, 31.0, 30.0, 31.0, 31.0, 30.0, 31.0, 30.0, 31.0];
                let first = (ts.index + 1).saturating_sub(5);
                let used = 0.5 * DAYS[first..=ts.index].iter().sum::<f64>();
                // The part of the initial missing volume that is still to be recovered
                let missing = (20.0 - 5.0 * ts.index as f64).max(0.0);
                100.0 - used - missing
            },
        );
    }

    #[test]
    /// Test virtual storage active period
    fn test_virtual_storage_node_active_period() {
        let period = VirtualStorageActivePeriod::Period {
            start_day: 15,
            start_month: 3,
            end_day: 15,
            end_month: 9,
        };

        // Dates inside the period
        assert!(period.is_active(&date(2016, 3, 15)));
        assert!(period.is_active(&date(2016, 7, 8)));
        assert!(period.is_active(&date(2016, 9, 14)));

        // Dates outside the period
        assert!(!period.is_active(&date(2016, 3, 14)));
        assert!(!period.is_active(&date(2016, 9, 15)));
        assert!(!period.is_active(&date(2016, 9, 16)));
        assert!(!period.is_active(&date(2016, 12, 31)));
    }

    #[test]
    fn test_virtual_storage_node_active_period_wrap() {
        let period = VirtualStorageActivePeriod::Period {
            start_day: 15,
            start_month: 9,
            end_day: 15,
            end_month: 3,
        };

        // Dates inside the period
        assert!(period.is_active(&date(2016, 9, 15)));
        assert!(period.is_active(&date(2016, 12, 31)));
        assert!(period.is_active(&date(2017, 1, 1)));
        assert!(period.is_active(&date(2017, 3, 14)));

        // Dates outside the period
        assert!(!period.is_active(&date(2017, 3, 15)));
        assert!(!period.is_active(&date(2016, 9, 14)));
        assert!(!period.is_active(&date(2016, 3, 16)));
        assert!(!period.is_active(&date(2016, 6, 1)));
    }

    #[test]
    fn test_virtual_storage_node_active_period_same_month() {
        let period = VirtualStorageActivePeriod::Period {
            start_day: 10,
            start_month: 6,
            end_day: 20,
            end_month: 6,
        };

        // Dates inside the period
        assert!(period.is_active(&date(2016, 6, 10)));
        assert!(period.is_active(&date(2016, 6, 15)));
        assert!(period.is_active(&date(2016, 6, 19)));

        // Dates outside the period
        assert!(!period.is_active(&date(2016, 6, 20)));
        assert!(!period.is_active(&date(2016, 6, 9)));
        assert!(!period.is_active(&date(2016, 6, 21)));
        assert!(!period.is_active(&date(2016, 5, 31)));
        assert!(!period.is_active(&date(2016, 7, 1)));
    }

    #[test]
    fn test_virtual_storage_node_active_period_same_month_wrap() {
        let period = VirtualStorageActivePeriod::Period {
            start_day: 20,
            start_month: 6,
            end_day: 10,
            end_month: 6,
        };

        // Dates inside the period
        assert!(period.is_active(&date(2016, 6, 20)));
        assert!(period.is_active(&date(2016, 6, 25)));
        assert!(period.is_active(&date(2016, 6, 30)));
        assert!(period.is_active(&date(2016, 6, 1)));
        assert!(period.is_active(&date(2016, 6, 5)));
        assert!(period.is_active(&date(2016, 6, 9)));
        assert!(period.is_active(&date(2016, 5, 31)));
        assert!(period.is_active(&date(2016, 7, 1)));

        // Dates outside the period
        assert!(!period.is_active(&date(2016, 6, 10)));
        assert!(!period.is_active(&date(2016, 6, 19)));
        assert!(!period.is_active(&date(2016, 6, 11)));
    }

    /// A period that starts and ends on the same date is the whole year.
    #[test]
    fn test_virtual_storage_node_active_period_same_date() {
        let period = VirtualStorageActivePeriod::Period {
            start_day: 1,
            start_month: 4,
            end_day: 1,
            end_month: 4,
        };

        assert!(period.is_active(&date(2016, 3, 31)));
        assert!(period.is_active(&date(2016, 4, 1)));
        assert!(period.is_active(&date(2016, 4, 2)));
    }
}
