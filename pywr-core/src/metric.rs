use crate::NodeIndex;
use crate::models::{MultiNetworkTransferIndex, MultiNetworkTransferRef};
use crate::network::{
    AggregatedNodeIndex, AggregatedStorageNodeIndex, AttributeDependency, DependentAttribute, EdgeIndex, Network,
    ResolutionMaps, UnresolvedEdge, VirtualStorageIndex,
};
use crate::node::{NodeError, UnresolvedNode};
use crate::parameters::{
    ConstParameterIndex, GeneralAfterValueIndex, GeneralBeforeValueIndex, ParameterIndex, ParameterName,
    SimpleParameterIndex, UnresolvedParameterReturnValue,
};
use crate::state::{
    ConstParameterValues, ConstParameterValuesError, MultiValue, NetworkStateError, SimpleParameterValues,
    SimpleParameterValuesError, State, StateError,
};
use num::Zero;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConstantMetricF64Error {
    #[error("Simple parameter value error.")]
    ConstParameterValuesError(#[from] ConstParameterValuesError),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConstantMetricF64 {
    ParameterValue(ConstParameterIndex<f64>),
    IndexParameterValue(ConstParameterIndex<u64>),
    MultiParameterValue {
        index: ConstParameterIndex<MultiValue>,
        key: String,
    },
    Constant(f64),
}

impl ConstantMetricF64 {
    pub fn get_value(&self, values: &ConstParameterValues) -> Result<f64, ConstantMetricF64Error> {
        match self {
            ConstantMetricF64::ParameterValue(idx) => Ok(values.get_f64(*idx)?),
            ConstantMetricF64::IndexParameterValue(idx) => Ok(values.get_u64(*idx)? as f64),
            ConstantMetricF64::MultiParameterValue { index, key } => Ok(values.get_multi_f64(*index, key)?),
            ConstantMetricF64::Constant(v) => Ok(*v),
        }
    }

    /// Returns true if the constant value is a [`ConstantMetricF64::Constant`] with a value of zero.
    pub fn is_constant_zero(&self) -> bool {
        match self {
            ConstantMetricF64::Constant(v) => *v == 0.0,
            _ => false,
        }
    }
}

#[derive(Debug, Error)]
pub enum SimpleMetricF64Error {
    #[error("Simple parameter value error.")]
    SimpleParameterValuesError(#[from] SimpleParameterValuesError),
    #[error("Constant metric error.")]
    ConstantMetricError(#[from] ConstantMetricF64Error),
    #[error("Cannot simplify metric to a constant metric.")]
    CannotSimplifyMetric,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SimpleMetricF64 {
    ParameterValue {
        index: SimpleParameterIndex<f64>,
    },
    IndexParameterValue {
        index: SimpleParameterIndex<u64>,
    },
    MultiParameterValue {
        index: SimpleParameterIndex<MultiValue>,
        key: String,
    },
    Constant(ConstantMetricF64),
}

impl SimpleMetricF64 {
    pub fn get_value(&self, values: &SimpleParameterValues) -> Result<f64, SimpleMetricF64Error> {
        match self {
            SimpleMetricF64::ParameterValue { index } => Ok(values.get_f64(*index)?),
            SimpleMetricF64::IndexParameterValue { index } => Ok(values.get_u64(*index)? as f64),
            SimpleMetricF64::MultiParameterValue { index, key } => Ok(values.get_multi_f64(*index, key)?),
            SimpleMetricF64::Constant(m) => Ok(m.get_value(values.get_constant_values())?),
        }
    }

    /// Try to get the constant value of the metric, if it is a constant value.
    pub fn try_get_constant_value(&self, values: &ConstParameterValues) -> Result<Option<f64>, ConstantMetricF64Error> {
        match self {
            SimpleMetricF64::Constant(c) => c.get_value(values).map(Some),
            _ => Ok(None),
        }
    }

    /// Returns true if the metric is a constant value.
    pub fn is_constant(&self) -> bool {
        matches!(self, SimpleMetricF64::Constant(_))
    }

    /// Returns true if the constant value is a [`ConstantMetricF64::Constant`] with a value of zero.
    pub fn is_constant_zero(&self) -> bool {
        match self {
            SimpleMetricF64::Constant(c) => c.is_constant_zero(),
            _ => false,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ParameterValueSource<T> {
    Before(GeneralBeforeValueIndex<T>),
    After(GeneralAfterValueIndex<T>),
    // Returns the value corresponding to the requested phase.
    Requested {
        before: GeneralBeforeValueIndex<T>,
        after: GeneralAfterValueIndex<T>,
    },
}
#[derive(Debug, Error)]
pub enum MetricF64Error {
    #[error("Node index not found: {0}")]
    NodeIndexNotFound(NodeIndex),
    #[error("The metric needs the current time-step, but the state has none.")]
    TimestepNotStarted,
    #[error("Virtual storage node index not found: {0}")]
    VirtualStorageIndexNotFound(VirtualStorageIndex),
    #[error("Error getting node max flow.")]
    NodeGetMaxFlowError(#[source] Box<NodeError>),
    #[error("Error getting node min flow.")]
    NodeGetMinFlowError(#[source] Box<NodeError>),
    #[error("Error getting node max volume.")]
    NodeGetMaxVolumeError(#[source] Box<NodeError>),
    #[error("Error getting node min volume.")]
    NodeGetMinVolumeError(#[source] Box<NodeError>),
    #[error("Error getting node cost.")]
    NodeGetCostError(#[source] Box<NodeError>),
    #[error("Aggregated node index not found: {0}")]
    AggregatedNodeIndexNotFound(AggregatedNodeIndex),
    #[error("Aggregated storage node index not found: {0}")]
    AggregatedStorageNodeIndexNotFound(AggregatedStorageNodeIndex),
    #[error("Network state error.")]
    NetworkStateError(#[from] NetworkStateError),
    #[error("State error.")]
    StateError(#[from] StateError),
    #[error("Simple metric error.")]
    SimpleMetricError(#[from] SimpleMetricF64Error),
    #[error("Cannot simplify metric to a simple metric")]
    CannotSimplifyMetric,
    #[error("General parameter with has no key: {key}")]
    GeneralMultiValueParameterKeyNotFound { key: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetricF64 {
    NodeInFlow(NodeIndex),
    NodeOutFlow(NodeIndex),
    NodeMaxFlow(NodeIndex),
    NodeMinFlow(NodeIndex),
    NodeVolume(NodeIndex),
    NodeProportionalVolume(NodeIndex),
    NodeMaxVolume(NodeIndex),
    NodeMinVolume(NodeIndex),
    NodeCost(NodeIndex),
    AggregatedNodeInFlow(AggregatedNodeIndex),
    AggregatedNodeOutFlow(AggregatedNodeIndex),
    AggregatedNodeMaxFlow(AggregatedNodeIndex),
    AggregatedNodeMinFlow(AggregatedNodeIndex),
    AggregatedStorageNodeVolume(AggregatedStorageNodeIndex),
    AggregatedStorageNodeProportionalVolume(AggregatedStorageNodeIndex),
    AggregatedStorageNodeMaxVolume(AggregatedStorageNodeIndex),
    AggregatedStorageNodeMinVolume(AggregatedStorageNodeIndex),
    EdgeFlow(EdgeIndex),
    MultiEdgeFlow {
        indices: Vec<EdgeIndex>,
        name: String,
    },
    ParameterF64 {
        source: ParameterValueSource<f64>,
    },
    ParameterU64 {
        source: ParameterValueSource<u64>,
    },
    ParameterMulti {
        source: ParameterValueSource<MultiValue>,
        key: String,
    },
    VirtualStorageVolume(VirtualStorageIndex),
    VirtualStorageProportionalVolume(VirtualStorageIndex),
    VirtualStorageMaxVolume(VirtualStorageIndex),
    VirtualStorageMinVolume(VirtualStorageIndex),
    VirtualStorageCost(VirtualStorageIndex),
    MultiNodeInFlow {
        indices: Vec<NodeIndex>,
        name: String,
    },
    MultiNodeOutFlow {
        indices: Vec<NodeIndex>,
        name: String,
    },
    InterNetworkTransfer(MultiNetworkTransferIndex),
    /// An index transfer read as a float.
    InterNetworkTransferU64(MultiNetworkTransferIndex),
    Simple(SimpleMetricF64),
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum CalculationPhase {
    Before,
    After,
}

impl MetricF64 {
    pub fn get_value(&self, network: &Network, state: &State) -> Result<f64, MetricF64Error> {
        match self {
            MetricF64::NodeInFlow(idx) => Ok(state.get_network_state().get_node_in_flow(idx)?),
            MetricF64::NodeOutFlow(idx) => Ok(state.get_network_state().get_node_out_flow(idx)?),
            MetricF64::NodeMaxFlow(idx) => Ok(network
                .get_node(idx)
                .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                .get_max_flow(network, state)
                .map_err(|e| MetricF64Error::NodeGetMaxFlowError(Box::new(e)))?),
            MetricF64::NodeMinFlow(idx) => Ok(network
                .get_node(idx)
                .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                .get_min_flow(network, state)
                .map_err(|e| MetricF64Error::NodeGetMinFlowError(Box::new(e)))?),
            MetricF64::NodeVolume(idx) => Ok(state.get_network_state().get_node_volume(idx)?),
            MetricF64::NodeProportionalVolume(idx) => {
                Ok(state.get_network_state().get_node_proportional_volume(idx)?)
            }
            MetricF64::NodeMaxVolume(idx) => Ok(network
                .get_node(idx)
                .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                .get_max_volume(state)
                .map_err(|e| MetricF64Error::NodeGetMaxVolumeError(Box::new(e)))?),
            MetricF64::NodeMinVolume(idx) => Ok(network
                .get_node(idx)
                .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                .get_min_volume(state)
                .map_err(|e| MetricF64Error::NodeGetMinVolumeError(Box::new(e)))?),
            MetricF64::NodeCost(idx) => Ok(network
                .get_node(idx)
                .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                .get_cost(
                    network,
                    state.get_timestep().ok_or(MetricF64Error::TimestepNotStarted)?,
                    state,
                )
                .map_err(|e| MetricF64Error::NodeGetCostError(Box::new(e)))?),
            MetricF64::AggregatedNodeMaxFlow(idx) => network
                .get_aggregated_node(idx)
                .ok_or(MetricF64Error::AggregatedNodeIndexNotFound(*idx))?
                .get_max_flow(network, state),
            MetricF64::AggregatedNodeMinFlow(idx) => network
                .get_aggregated_node(idx)
                .ok_or(MetricF64Error::AggregatedNodeIndexNotFound(*idx))?
                .get_min_flow(network, state),
            MetricF64::AggregatedStorageNodeMaxVolume(idx) => network
                .get_aggregated_storage_node(*idx)
                .ok_or(MetricF64Error::AggregatedStorageNodeIndexNotFound(*idx))?
                .iter_nodes()
                .map(|idx| {
                    network
                        .get_node(idx)
                        .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                        .get_max_volume(state)
                        .map_err(|e| MetricF64Error::NodeGetMaxVolumeError(Box::new(e)))
                })
                .sum(),
            MetricF64::AggregatedStorageNodeMinVolume(idx) => network
                .get_aggregated_storage_node(*idx)
                .ok_or(MetricF64Error::AggregatedStorageNodeIndexNotFound(*idx))?
                .iter_nodes()
                .map(|idx| {
                    network
                        .get_node(idx)
                        .ok_or(MetricF64Error::NodeIndexNotFound(*idx))?
                        .get_min_volume(state)
                        .map_err(|e| MetricF64Error::NodeGetMinVolumeError(Box::new(e)))
                })
                .sum(),
            MetricF64::AggregatedNodeInFlow(idx) => {
                let node = network
                    .get_aggregated_node(idx)
                    .ok_or(MetricF64Error::AggregatedNodeIndexNotFound(*idx))?;

                let network_state = state.get_network_state();

                let flow = node
                    .iter_nodes()
                    .flat_map(|indices| indices.iter())
                    .map(|idx| network_state.get_node_in_flow(idx))
                    .sum::<Result<_, _>>()?;

                Ok(flow)
            }
            MetricF64::AggregatedNodeOutFlow(idx) => {
                let node = network
                    .get_aggregated_node(idx)
                    .ok_or(MetricF64Error::AggregatedNodeIndexNotFound(*idx))?;

                let network_state = state.get_network_state();

                let flow = node
                    .iter_nodes()
                    .flat_map(|indices| indices.iter())
                    .map(|idx| network_state.get_node_out_flow(idx))
                    .sum::<Result<_, _>>()?;

                Ok(flow)
            }

            MetricF64::EdgeFlow(idx) => Ok(state.get_network_state().get_edge_flow(idx)?),
            MetricF64::MultiEdgeFlow { indices, .. } => {
                let flow = indices
                    .iter()
                    .map(|idx| state.get_network_state().get_edge_flow(idx))
                    .sum::<Result<_, _>>()?;
                Ok(flow)
            }
            MetricF64::ParameterF64 { source } => match source {
                ParameterValueSource::Before(index) => Ok(state.get_general_parameter_f64_before(*index)?),
                ParameterValueSource::After(index) => Ok(state.get_general_parameter_f64_after(*index)?),
                ParameterValueSource::Requested { before, after } => match state.get_calculation_phase() {
                    CalculationPhase::Before => Ok(state.get_general_parameter_f64_before(*before)?),
                    CalculationPhase::After => Ok(state.get_general_parameter_f64_after(*after)?),
                },
            },
            MetricF64::ParameterU64 { source } => match source {
                ParameterValueSource::Before(index) => Ok(state.get_general_parameter_u64_before(*index)? as f64),
                ParameterValueSource::After(index) => Ok(state.get_general_parameter_u64_after(*index)? as f64),
                ParameterValueSource::Requested { before, after } => match state.get_calculation_phase() {
                    CalculationPhase::Before => Ok(state.get_general_parameter_u64_before(*before)? as f64),
                    CalculationPhase::After => Ok(state.get_general_parameter_u64_after(*after)? as f64),
                },
            },
            MetricF64::ParameterMulti { source, key } => {
                let mv = match source {
                    ParameterValueSource::Before(index) => state.get_general_parameter_multi_before(*index)?,
                    ParameterValueSource::After(index) => state.get_general_parameter_multi_after(*index)?,
                    ParameterValueSource::Requested { before, after } => match state.get_calculation_phase() {
                        CalculationPhase::Before => state.get_general_parameter_multi_before(*before)?,
                        CalculationPhase::After => state.get_general_parameter_multi_after(*after)?,
                    },
                };
                let value = mv
                    .get_value(key)
                    .ok_or_else(|| MetricF64Error::GeneralMultiValueParameterKeyNotFound { key: key.clone() })?;
                Ok(*value)
            }
            MetricF64::VirtualStorageVolume(idx) => Ok(state.get_network_state().get_virtual_storage_volume(idx)?),
            MetricF64::VirtualStorageProportionalVolume(idx) => {
                Ok(state.get_network_state().get_virtual_storage_proportional_volume(idx)?)
            }
            MetricF64::VirtualStorageMaxVolume(idx) => Ok(network
                .get_virtual_storage_node(idx)
                .ok_or(MetricF64Error::VirtualStorageIndexNotFound(*idx))?
                .get_max_volume(state)?),
            MetricF64::VirtualStorageMinVolume(idx) => Ok(network
                .get_virtual_storage_node(idx)
                .ok_or(MetricF64Error::VirtualStorageIndexNotFound(*idx))?
                .get_min_volume(state)?),
            // A virtual storage node without a cost costs nothing.
            MetricF64::VirtualStorageCost(idx) => Ok(network
                .get_virtual_storage_node(idx)
                .ok_or(MetricF64Error::VirtualStorageIndexNotFound(*idx))?
                .get_cost(network, state)?
                .unwrap_or(0.0)),
            MetricF64::AggregatedStorageNodeVolume(idx) => {
                let node = network
                    .get_aggregated_storage_node(*idx)
                    .ok_or(MetricF64Error::AggregatedStorageNodeIndexNotFound(*idx))?;

                let network_state = state.get_network_state();

                let volume = node
                    .iter_nodes()
                    .map(|idx| network_state.get_node_volume(idx))
                    .sum::<Result<_, _>>()?;

                Ok(volume)
            }
            MetricF64::AggregatedStorageNodeProportionalVolume(idx) => {
                let node = network
                    .get_aggregated_storage_node(*idx)
                    .ok_or(MetricF64Error::AggregatedStorageNodeIndexNotFound(*idx))?;

                let network_state = state.get_network_state();

                let (volumes, max_volumes): (Vec<_>, Vec<_>) = node
                    .iter_nodes()
                    .map(|idx| {
                        (
                            network_state.get_node_volume(idx),
                            network_state.get_node_max_volume(idx),
                        )
                    })
                    .unzip();

                let volume: f64 = volumes.into_iter().sum::<Result<_, _>>()?;
                let max_volume: f64 = max_volumes.into_iter().sum::<Result<_, _>>()?;

                if max_volume.is_zero() {
                    Ok(1.0)
                } else {
                    Ok(volume / max_volume)
                }
            }
            MetricF64::MultiNodeInFlow { indices, .. } => {
                let flow = indices
                    .iter()
                    .map(|idx| state.get_network_state().get_node_in_flow(idx))
                    .sum::<Result<_, _>>()?;
                Ok(flow)
            }
            MetricF64::MultiNodeOutFlow { indices, .. } => {
                let flow = indices
                    .iter()
                    .map(|idx| state.get_network_state().get_node_out_flow(idx))
                    .sum::<Result<_, _>>()?;
                Ok(flow)
            }
            MetricF64::InterNetworkTransfer(idx) => Ok(state.get_inter_network_transfer_value(*idx)?),
            MetricF64::InterNetworkTransferU64(idx) => Ok(state.get_inter_network_transfer_value_u64(*idx)? as f64),
            MetricF64::Simple(s) => Ok(s.get_value(&state.get_simple_parameter_values())?),
        }
    }

    /// Try to get the constant value of the metric, if it is a constant value.
    pub fn try_get_constant_value(&self, values: &ConstParameterValues) -> Result<Option<f64>, ConstantMetricF64Error> {
        match self {
            MetricF64::Simple(s) => s.try_get_constant_value(values),
            _ => Ok(None),
        }
    }

    pub fn is_constant(&self) -> bool {
        match self {
            MetricF64::Simple(s) => s.is_constant(),
            _ => false,
        }
    }

    /// Returns true if the constant value is a [`ConstantMetricF64::Constant`] with a value of zero.
    pub fn is_constant_zero(&self) -> bool {
        match self {
            MetricF64::Simple(s) => s.is_constant_zero(),
            _ => false,
        }
    }
}

impl TryFrom<MetricF64> for SimpleMetricF64 {
    type Error = MetricF64Error;

    fn try_from(value: MetricF64) -> Result<Self, Self::Error> {
        match value {
            MetricF64::Simple(s) => Ok(s),
            _ => Err(MetricF64Error::CannotSimplifyMetric),
        }
    }
}

impl TryFrom<SimpleMetricF64> for ConstantMetricF64 {
    type Error = SimpleMetricF64Error;

    fn try_from(value: SimpleMetricF64) -> Result<Self, Self::Error> {
        match value {
            SimpleMetricF64::Constant(c) => Ok(c),
            _ => Err(SimpleMetricF64Error::CannotSimplifyMetric),
        }
    }
}

impl TryFrom<MetricF64> for ConstantMetricF64 {
    type Error = MetricF64Error;

    fn try_from(value: MetricF64) -> Result<Self, Self::Error> {
        let simple_metric: SimpleMetricF64 = value.try_into()?;
        let constant_metric: ConstantMetricF64 = simple_metric.try_into()?;
        Ok(constant_metric)
    }
}

/// Try to convert a slice of [`MetricF64`] into a vector of [`ConstantMetricF64`].
/// If any of the metrics cannot be converted, return `None`.
pub fn try_into_constant_metrics_f64(metrics: &[MetricF64]) -> Option<Vec<ConstantMetricF64>> {
    metrics
        .iter()
        .map(|m| m.clone().try_into())
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

/// Try to convert a slice of [`MetricF64`] into a vector of [`SimpleMetricF64`].
/// If any of the metrics cannot be converted, return `None`.
pub fn try_into_simple_metrics_f64(metrics: &[MetricF64]) -> Option<Vec<SimpleMetricF64>> {
    metrics
        .iter()
        .map(|m| m.clone().try_into())
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

impl From<f64> for ConstantMetricF64 {
    fn from(v: f64) -> Self {
        ConstantMetricF64::Constant(v)
    }
}

impl<T> From<T> for SimpleMetricF64
where
    T: Into<ConstantMetricF64>,
{
    fn from(v: T) -> Self {
        SimpleMetricF64::Constant(v.into())
    }
}
impl<T> From<T> for MetricF64
where
    T: Into<SimpleMetricF64>,
{
    fn from(v: T) -> Self {
        MetricF64::Simple(v.into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MetricConsumerPhase {
    #[default]
    Before,
    After,
    Both,
}

#[derive(Debug, Error)]
pub enum MetricF64ResolutionError {
    #[error("Node not found when resolving F64 metric: {node}")]
    NodeNotFound { node: UnresolvedNode },
    #[error("Parameter not found when resolving F64 metric: {parameter}{}", attribute.as_ref().map(|a| format!(" (the {a} is calculated from it)")).unwrap_or_default())]
    ParameterNotFound {
        parameter: ParameterName,
        /// The node attribute the metric reads that is calculated from the parameter, if the
        /// metric reads the parameter through one.
        attribute: Option<Box<str>>,
    },
    #[error("Aggregated node not found when resolving F64 metric: {aggregated_node}")]
    AggregatedNodeNotFound { aggregated_node: UnresolvedNode },
    #[error("Aggregated storage node not found when resolving F64 metric: {aggregated_node}")]
    AggregatedStorageNodeNotFound { aggregated_node: UnresolvedNode },
    #[error("Edge not found when resolving F64 metric: {edge}")]
    EdgeNotFound { edge: UnresolvedEdge },
    #[error("Virtual storage node not found when resolving F64 metric: {node}")]
    VirtualStorageNodeNotFound { node: UnresolvedNode },
    #[error("Inter-network transfer not found when resolving F64 metric: {transfer}")]
    InterNetworkTransferNotFound { transfer: String },
    #[error(
        "Parameter not registered in the correct phase when resolving F64 metric: {parameter}, consumer phase: {consumer_phase:?}, return value: {return_value:?}"
    )]
    ParameterNotRegisteredInCorrectPhase {
        parameter: ParameterName,
        consumer_phase: MetricConsumerPhase,
        return_value: UnresolvedParameterReturnValue,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnresolvedMetricF64 {
    NodeInFlow(UnresolvedNode),
    NodeOutFlow(UnresolvedNode),
    NodeVolume(UnresolvedNode),
    NodeProportionalVolume(UnresolvedNode),
    NodeMaxVolume(UnresolvedNode),
    NodeMinVolume(UnresolvedNode),
    /// The cost of a node per unit of flow, including any virtual storage costs. See
    /// [`crate::node::Node::get_cost`].
    NodeCost(UnresolvedNode),
    NodeMaxFlow(UnresolvedNode),
    NodeMinFlow(UnresolvedNode),
    AggregatedNodeInFlow(UnresolvedNode),
    AggregatedNodeOutFlow(UnresolvedNode),
    AggregatedNodeMaxFlow(UnresolvedNode),
    AggregatedNodeMinFlow(UnresolvedNode),
    AggregatedStorageNodeVolume(UnresolvedNode),
    AggregatedStorageNodeProportionalVolume(UnresolvedNode),
    AggregatedStorageNodeMaxVolume(UnresolvedNode),
    AggregatedStorageNodeMinVolume(UnresolvedNode),
    EdgeFlow(UnresolvedEdge),
    MultiEdgeFlow {
        edges: Vec<UnresolvedEdge>,
        name: String,
    },
    ParameterValue {
        name: ParameterName,
        return_value: UnresolvedParameterReturnValue,
    },
    MultiParameterValue {
        name: ParameterName,
        key: String,
        return_value: UnresolvedParameterReturnValue,
    },
    VirtualStorageVolume(UnresolvedNode),
    VirtualStorageProportionalVolume(UnresolvedNode),
    VirtualStorageMaxVolume(UnresolvedNode),
    VirtualStorageMinVolume(UnresolvedNode),
    VirtualStorageCost(UnresolvedNode),
    MultiNodeInFlow {
        nodes: Vec<UnresolvedNode>,
        name: String,
    },
    MultiNodeOutFlow {
        nodes: Vec<UnresolvedNode>,
        name: String,
    },

    InterNetworkTransfer(String),
    Constant(f64),
}

impl UnresolvedMetricF64 {
    /// The parameter whose 'before' value this metric reads when read in the 'before' phase, if
    /// it reads one.
    pub fn before_parameter(&self) -> Option<&ParameterName> {
        match self {
            Self::ParameterValue { name, return_value } | Self::MultiParameterValue { name, return_value, .. } => {
                match return_value {
                    UnresolvedParameterReturnValue::Before | UnresolvedParameterReturnValue::Both => Some(name),
                    UnresolvedParameterReturnValue::After | UnresolvedParameterReturnValue::AfterOrElseInitial => None,
                }
            }
            _ => None,
        }
    }

    /// Whether this metric, read in the 'before' phase, has the same value throughout a
    /// time-step: a constant, the 'before' value of a parameter, or a node attribute. Other
    /// metrics, such as a node's volume or flow, change when the network is solved.
    ///
    /// A node attribute counts because it is calculated before the network is solved: see
    /// `NetworkBuilder::calculate_attributes_before_solve`.
    pub fn is_fixed_within_timestep(&self) -> bool {
        self.before_parameter().is_some()
            || matches!(
                self,
                Self::Constant(_)
                    | Self::NodeMinFlow(_)
                    | Self::NodeMaxFlow(_)
                    | Self::NodeMinVolume(_)
                    | Self::NodeMaxVolume(_)
                    | Self::NodeCost(_)
                    | Self::AggregatedNodeMinFlow(_)
                    | Self::AggregatedNodeMaxFlow(_)
                    | Self::AggregatedStorageNodeMinVolume(_)
                    | Self::AggregatedStorageNodeMaxVolume(_)
                    | Self::VirtualStorageMinVolume(_)
                    | Self::VirtualStorageMaxVolume(_)
                    | Self::VirtualStorageCost(_)
            )
    }

    /// What this metric is calculated from when it is read in the 'before' phase, if that can
    /// change within a time-step: the 'before' value of a parameter, or a node attribute that
    /// can itself be calculated from parameters.
    ///
    /// Every metric whose resolution calls [`ResolutionMaps::require_attribute_parameters`]
    /// returns that attribute here, so that an attribute calculated from it is too.
    pub fn attribute_dependency(&self, maps: &ResolutionMaps) -> Option<AttributeDependency> {
        if let Some(name) = self.before_parameter() {
            return Some(AttributeDependency::Parameter(name.clone()));
        }
        let attribute = match self {
            Self::NodeMinFlow(node) => DependentAttribute::NodeMinFlow(*maps.nodes.get(node)?),
            Self::NodeMaxFlow(node) => DependentAttribute::NodeMaxFlow(*maps.nodes.get(node)?),
            Self::NodeMinVolume(node) => DependentAttribute::NodeMinVolume(*maps.nodes.get(node)?),
            Self::NodeMaxVolume(node) => DependentAttribute::NodeMaxVolume(*maps.nodes.get(node)?),
            Self::NodeCost(node) => DependentAttribute::NodeCost(*maps.nodes.get(node)?),
            Self::AggregatedNodeMinFlow(node) => {
                DependentAttribute::AggregatedNodeMinFlow(*maps.aggregated_nodes.get(node)?)
            }
            Self::AggregatedNodeMaxFlow(node) => {
                DependentAttribute::AggregatedNodeMaxFlow(*maps.aggregated_nodes.get(node)?)
            }
            Self::AggregatedStorageNodeMinVolume(node) => {
                DependentAttribute::AggregatedStorageNodeMinVolume(*maps.aggregated_storage_nodes.get(node)?)
            }
            Self::AggregatedStorageNodeMaxVolume(node) => {
                DependentAttribute::AggregatedStorageNodeMaxVolume(*maps.aggregated_storage_nodes.get(node)?)
            }
            Self::VirtualStorageMinVolume(node) => {
                DependentAttribute::VirtualStorageMinVolume(*maps.virtual_storage_node.get(node)?)
            }
            Self::VirtualStorageMaxVolume(node) => {
                DependentAttribute::VirtualStorageMaxVolume(*maps.virtual_storage_node.get(node)?)
            }
            Self::VirtualStorageCost(node) => {
                DependentAttribute::VirtualStorageCost(*maps.virtual_storage_node.get(node)?)
            }
            _ => return None,
        };
        Some(AttributeDependency::Attribute(attribute))
    }

    /// Create a new [`Self::ParameterValue`] variant with the given parameter name and a return
    /// value of [`UnresolvedParameterReturnValue::Before`].
    pub fn new_parameter_before<N: Into<ParameterName>>(name: N) -> Self {
        Self::ParameterValue {
            name: name.into(),
            return_value: UnresolvedParameterReturnValue::Before,
        }
    }

    /// Create a new [`Self::MultiParameterValue`] variant with the given parameter name and a return
    /// value of [`UnresolvedParameterReturnValue::Before`].
    pub fn new_parameter_before_key<N: Into<ParameterName>>(name: N, key: &str) -> Self {
        Self::MultiParameterValue {
            name: name.into(),
            key: key.to_string(),
            return_value: UnresolvedParameterReturnValue::Before,
        }
    }

    /// Create a new [`Self::ParameterValue`] variant with the given parameter name and a return
    /// value of [`UnresolvedParameterReturnValue::After`].
    pub fn new_parameter_after<N: Into<ParameterName>>(name: N) -> Self {
        Self::ParameterValue {
            name: name.into(),
            return_value: UnresolvedParameterReturnValue::After,
        }
    }

    /// Create a new [`Self::ParameterValue`] variant with the given parameter name and a return
    /// value of [`UnresolvedParameterReturnValue::AfterOrElseInitial`].
    pub fn new_parameter_after_else_initial<N: Into<ParameterName>>(name: N) -> Self {
        Self::ParameterValue {
            name: name.into(),
            return_value: UnresolvedParameterReturnValue::AfterOrElseInitial,
        }
    }

    /// Create a new [`Self::MultiParameterValue`] variant with the given parameter name and a return
    /// value of [`UnresolvedParameterReturnValue::After`].
    pub fn new_parameter_after_key<N: Into<ParameterName>>(name: N, key: &str) -> Self {
        Self::MultiParameterValue {
            name: name.into(),
            key: key.to_string(),
            return_value: UnresolvedParameterReturnValue::After,
        }
    }

    /// Returns true if the constant value is a [`UnresolvedMetricF64::Constant`].
    pub fn is_constant(&self) -> bool {
        matches!(self, UnresolvedMetricF64::Constant(_))
    }

    /// Returns true if the constant value is a [`UnresolvedMetricF64::Constant`] with a value of zero.
    pub fn is_constant_zero(&self) -> bool {
        matches!(self, UnresolvedMetricF64::Constant(v) if *v == 0.0)
    }

    /// Resolve the [`UnresolvedMetricF64`] into a [`MetricF64`] using the provided [`ResolutionMaps`].
    ///
    /// The `consumer_phase` parameter is used to determine which phase the consumer will be using
    /// the metric in. This is important for resolving parameter metrics, as the phase determines whether
    /// the value of the parameter to use is available. If the consumer phase is
    /// [`MetricConsumerPhase::Before`], the metric will must be available in the "before" phase.
    /// If the consumer phase is [`MetricConsumerPhase::After`], the metric must be available in the
    /// "after" phase.
    /// An error will be returned if the consumer phase is not compatible with what the parameter
    /// supports.
    ///
    /// If any data required to resolve the metric is missing, an error will be returned.
    pub fn resolve(
        &self,
        maps: &ResolutionMaps,
        consumer_phase: MetricConsumerPhase,
    ) -> Result<MetricF64, MetricF64ResolutionError> {
        let m = match self {
            UnresolvedMetricF64::NodeInFlow(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                MetricF64::NodeInFlow(*idx)
            }
            UnresolvedMetricF64::NodeOutFlow(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                MetricF64::NodeOutFlow(*idx)
            }
            UnresolvedMetricF64::NodeVolume(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                MetricF64::NodeVolume(*idx)
            }
            UnresolvedMetricF64::NodeProportionalVolume(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;

                MetricF64::NodeProportionalVolume(*idx)
            }
            UnresolvedMetricF64::NodeMaxVolume(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                maps.require_attribute_parameters(DependentAttribute::NodeMaxVolume(*idx), unresolved, consumer_phase)?;
                MetricF64::NodeMaxVolume(*idx)
            }
            UnresolvedMetricF64::NodeMaxFlow(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                maps.require_attribute_parameters(DependentAttribute::NodeMaxFlow(*idx), unresolved, consumer_phase)?;
                MetricF64::NodeMaxFlow(*idx)
            }
            UnresolvedMetricF64::NodeMinFlow(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                maps.require_attribute_parameters(DependentAttribute::NodeMinFlow(*idx), unresolved, consumer_phase)?;
                MetricF64::NodeMinFlow(*idx)
            }
            UnresolvedMetricF64::NodeMinVolume(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                maps.require_attribute_parameters(DependentAttribute::NodeMinVolume(*idx), unresolved, consumer_phase)?;
                MetricF64::NodeMinVolume(*idx)
            }
            UnresolvedMetricF64::NodeCost(unresolved) => {
                let idx = maps
                    .nodes
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                        node: unresolved.clone(),
                    })?;
                maps.require_attribute_parameters(DependentAttribute::NodeCost(*idx), unresolved, consumer_phase)?;
                MetricF64::NodeCost(*idx)
            }
            UnresolvedMetricF64::AggregatedNodeMaxFlow(unresolved) => {
                let idx = maps.aggregated_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                maps.require_attribute_parameters(
                    DependentAttribute::AggregatedNodeMaxFlow(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::AggregatedNodeMaxFlow(*idx)
            }
            UnresolvedMetricF64::AggregatedNodeMinFlow(unresolved) => {
                let idx = maps.aggregated_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                maps.require_attribute_parameters(
                    DependentAttribute::AggregatedNodeMinFlow(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::AggregatedNodeMinFlow(*idx)
            }
            UnresolvedMetricF64::AggregatedStorageNodeMaxVolume(unresolved) => {
                let idx = maps.aggregated_storage_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedStorageNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                maps.require_attribute_parameters(
                    DependentAttribute::AggregatedStorageNodeMaxVolume(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::AggregatedStorageNodeMaxVolume(*idx)
            }
            UnresolvedMetricF64::AggregatedStorageNodeMinVolume(unresolved) => {
                let idx = maps.aggregated_storage_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedStorageNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                maps.require_attribute_parameters(
                    DependentAttribute::AggregatedStorageNodeMinVolume(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::AggregatedStorageNodeMinVolume(*idx)
            }
            UnresolvedMetricF64::AggregatedNodeInFlow(unresolved) => {
                let idx = maps.aggregated_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                MetricF64::AggregatedNodeInFlow(*idx)
            }
            UnresolvedMetricF64::AggregatedNodeOutFlow(unresolved) => {
                let idx = maps.aggregated_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                MetricF64::AggregatedNodeOutFlow(*idx)
            }
            UnresolvedMetricF64::AggregatedStorageNodeVolume(unresolved) => {
                let idx = maps.aggregated_storage_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedStorageNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                MetricF64::AggregatedStorageNodeVolume(*idx)
            }
            UnresolvedMetricF64::AggregatedStorageNodeProportionalVolume(unresolved) => {
                let idx = maps.aggregated_storage_nodes.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::AggregatedStorageNodeNotFound {
                        aggregated_node: unresolved.clone(),
                    }
                })?;
                MetricF64::AggregatedStorageNodeProportionalVolume(*idx)
            }
            UnresolvedMetricF64::EdgeFlow(unresolved) => {
                let idx = maps
                    .edges
                    .get(unresolved)
                    .ok_or_else(|| MetricF64ResolutionError::EdgeNotFound {
                        edge: unresolved.clone(),
                    })?;
                MetricF64::EdgeFlow(*idx)
            }
            UnresolvedMetricF64::MultiEdgeFlow { edges, name } => {
                let resolved = edges
                    .iter()
                    .map(|unresolved| {
                        maps.edges
                            .get(unresolved)
                            .copied()
                            .ok_or_else(|| MetricF64ResolutionError::EdgeNotFound {
                                edge: unresolved.clone(),
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                MetricF64::MultiEdgeFlow {
                    indices: resolved,
                    name: name.clone(),
                }
            }
            UnresolvedMetricF64::ParameterValue { name, return_value } => {
                match maps.parameters_f64.get(name) {
                    Some(idx) => resolve_parameter_index_f64_to_metric_f64(name, *idx, *return_value, consumer_phase)?,
                    None => {
                        // Not found as a F64 parameter; try index parameter instead.
                        let idx = maps.parameters_u64.get(name).ok_or_else(|| {
                            MetricF64ResolutionError::ParameterNotFound {
                                parameter: name.clone(),
                                attribute: None,
                            }
                        })?;

                        resolve_parameter_index_u64_to_metric_f64(name, *idx, *return_value, consumer_phase)?
                    }
                }
            }
            UnresolvedMetricF64::MultiParameterValue {
                name,
                key,
                return_value,
            } => {
                let idx =
                    maps.parameters_multi
                        .get(name)
                        .ok_or_else(|| MetricF64ResolutionError::ParameterNotFound {
                            parameter: name.clone(),
                            attribute: None,
                        })?;

                resolve_parameter_index_multi_to_metric_f64(name, idx.clone(), key, *return_value, consumer_phase)?
            }
            UnresolvedMetricF64::VirtualStorageVolume(unresolved) => {
                let idx = maps.virtual_storage_node.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::VirtualStorageNodeNotFound {
                        node: unresolved.clone(),
                    }
                })?;

                MetricF64::VirtualStorageVolume(*idx)
            }
            UnresolvedMetricF64::VirtualStorageProportionalVolume(unresolved) => {
                let idx = maps.virtual_storage_node.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::VirtualStorageNodeNotFound {
                        node: unresolved.clone(),
                    }
                })?;

                MetricF64::VirtualStorageProportionalVolume(*idx)
            }
            UnresolvedMetricF64::VirtualStorageMaxVolume(unresolved) => {
                let idx = maps.virtual_storage_node.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::VirtualStorageNodeNotFound {
                        node: unresolved.clone(),
                    }
                })?;

                maps.require_attribute_parameters(
                    DependentAttribute::VirtualStorageMaxVolume(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::VirtualStorageMaxVolume(*idx)
            }
            UnresolvedMetricF64::VirtualStorageMinVolume(unresolved) => {
                let idx = maps.virtual_storage_node.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::VirtualStorageNodeNotFound {
                        node: unresolved.clone(),
                    }
                })?;

                maps.require_attribute_parameters(
                    DependentAttribute::VirtualStorageMinVolume(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::VirtualStorageMinVolume(*idx)
            }
            UnresolvedMetricF64::VirtualStorageCost(unresolved) => {
                let idx = maps.virtual_storage_node.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::VirtualStorageNodeNotFound {
                        node: unresolved.clone(),
                    }
                })?;

                maps.require_attribute_parameters(
                    DependentAttribute::VirtualStorageCost(*idx),
                    unresolved,
                    consumer_phase,
                )?;
                MetricF64::VirtualStorageCost(*idx)
            }
            UnresolvedMetricF64::MultiNodeInFlow { name, nodes: indices } => {
                let resolved = indices
                    .iter()
                    .map(|unresolved| {
                        maps.nodes
                            .get(unresolved)
                            .copied()
                            .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                                node: unresolved.clone(),
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;

                MetricF64::MultiNodeInFlow {
                    indices: resolved,
                    name: name.clone(),
                }
            }
            UnresolvedMetricF64::MultiNodeOutFlow { name, nodes: indices } => {
                let resolved = indices
                    .iter()
                    .map(|unresolved| {
                        maps.nodes
                            .get(unresolved)
                            .copied()
                            .ok_or_else(|| MetricF64ResolutionError::NodeNotFound {
                                node: unresolved.clone(),
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;

                MetricF64::MultiNodeOutFlow {
                    indices: resolved,
                    name: name.clone(),
                }
            }
            UnresolvedMetricF64::InterNetworkTransfer(unresolved) => {
                let idx = maps.inter_network_transfers.get(unresolved).ok_or_else(|| {
                    MetricF64ResolutionError::InterNetworkTransferNotFound {
                        transfer: unresolved.clone(),
                    }
                })?;

                // A float metric can read an index transfer, as it can an index parameter.
                match idx {
                    MultiNetworkTransferRef::F64(idx) => MetricF64::InterNetworkTransfer(*idx),
                    MultiNetworkTransferRef::U64(idx) => MetricF64::InterNetworkTransferU64(*idx),
                }
            }
            UnresolvedMetricF64::Constant(value) => (*value).into(),
        };

        Ok(m)
    }
}

impl From<f64> for UnresolvedMetricF64 {
    fn from(v: f64) -> Self {
        Self::Constant(v)
    }
}

/// Resolve a [`ParameterIndex<f64>`] to a [`MetricF64`] using the provided [`UnresolvedParameterReturnValue`]
/// and [`MetricConsumerPhase`]. This function is used to determine if a parameter can be resolved to a metric
/// based on the phase in which the consumer is using the metric and the return value of the parameter.
///
/// If the parameter cannot be resolved to a metric, an error is returned.
fn resolve_parameter_index_f64_to_metric_f64(
    name: &ParameterName,
    idx: ParameterIndex<f64>,
    parameter_return_value: UnresolvedParameterReturnValue,
    consumer_phase: MetricConsumerPhase,
) -> Result<MetricF64, MetricF64ResolutionError> {
    match idx {
        // Constant and simple can always be resolved to a metric, regardless of the consumer phase
        // as long as the parameter return value is "before".
        ParameterIndex::Const(idx) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(ConstantMetricF64::ParameterValue(idx).into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        ParameterIndex::Simple(idx) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(SimpleMetricF64::ParameterValue { index: idx }.into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        // General parameters must be validated against the consumer phase to determine if they can be resolved to a metric.
        ParameterIndex::General(idx) => {
            let source = resolve_parameter_return_value(idx.before, idx.after, parameter_return_value, consumer_phase)
                .ok_or_else(|| MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })?;

            Ok(MetricF64::ParameterF64 { source })
        }
    }
}

/// Resolve a [`ParameterIndex<u64>`] to a [`MetricF64`] using the provided [`UnresolvedParameterReturnValue`]
/// and [`MetricConsumerPhase`]. This function is used to determine if a parameter can be resolved to a metric
/// based on the phase in which the consumer is using the metric and the return value of the parameter.
///
/// If the parameter cannot be resolved to a metric, an error is returned.
fn resolve_parameter_index_u64_to_metric_f64(
    name: &ParameterName,
    idx: ParameterIndex<u64>,
    parameter_return_value: UnresolvedParameterReturnValue,
    consumer_phase: MetricConsumerPhase,
) -> Result<MetricF64, MetricF64ResolutionError> {
    match idx {
        // Constant and simple can always be resolved to a metric, regardless of the consumer phase
        // as long as the parameter return value is "before".
        ParameterIndex::Const(idx) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(ConstantMetricF64::IndexParameterValue(idx).into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        ParameterIndex::Simple(idx) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(SimpleMetricF64::IndexParameterValue { index: idx }.into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        // General parameters must be validated against the consumer phase to determine if they can be resolved to a metric.
        ParameterIndex::General(idx) => {
            let source = resolve_parameter_return_value(idx.before, idx.after, parameter_return_value, consumer_phase)
                .ok_or_else(|| MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })?;

            Ok(MetricF64::ParameterU64 { source })
        }
    }
}

/// Resolve a [`ParameterIndex<MultiValue>`] to a [`MetricF64`] using the provided [`UnresolvedParameterReturnValue`]
/// and [`MetricConsumerPhase`]. This function is used to determine if a parameter can be resolved to a metric
/// based on the phase in which the consumer is using the metric and the return value of the parameter.
///
/// If the parameter cannot be resolved to a metric, an error is returned.
fn resolve_parameter_index_multi_to_metric_f64(
    name: &ParameterName,
    idx: ParameterIndex<MultiValue>,
    key: &str,
    parameter_return_value: UnresolvedParameterReturnValue,
    consumer_phase: MetricConsumerPhase,
) -> Result<MetricF64, MetricF64ResolutionError> {
    match idx {
        // Constant and simple can always be resolved to a metric, regardless of the consumer phase
        // as long as the parameter return value is "before".
        ParameterIndex::Const(index) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(ConstantMetricF64::MultiParameterValue {
                index,
                key: key.to_string(),
            }
            .into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        ParameterIndex::Simple(index) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(SimpleMetricF64::MultiParameterValue {
                index,
                key: key.to_string(),
            }
            .into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        // General parameters must be validated against the consumer phase to determine if they can be resolved to a metric.
        ParameterIndex::General(idx) => {
            let source = resolve_parameter_return_value(idx.before, idx.after, parameter_return_value, consumer_phase)
                .ok_or_else(|| MetricF64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })?;

            Ok(MetricF64::ParameterMulti {
                source,
                key: key.to_string(),
            })
        }
    }
}

fn resolve_parameter_return_value<T>(
    before: Option<GeneralBeforeValueIndex<T>>,
    after: Option<GeneralAfterValueIndex<T>>,
    requested: UnresolvedParameterReturnValue,
    consumer: MetricConsumerPhase,
) -> Option<ParameterValueSource<T>> {
    match (requested, consumer) {
        (UnresolvedParameterReturnValue::Before, _) => before.map(ParameterValueSource::Before),

        (UnresolvedParameterReturnValue::After, MetricConsumerPhase::After)
        | (UnresolvedParameterReturnValue::AfterOrElseInitial, _) => after.map(ParameterValueSource::After),

        (UnresolvedParameterReturnValue::Both, MetricConsumerPhase::Before) => before.map(ParameterValueSource::Before),

        (UnresolvedParameterReturnValue::Both, MetricConsumerPhase::After) => after.map(ParameterValueSource::After),

        (UnresolvedParameterReturnValue::Both, MetricConsumerPhase::Both) => before
            .zip(after)
            .map(|(before, after)| ParameterValueSource::Requested { before, after }),

        _ => None,
    }
}

#[derive(Debug, Error)]
pub enum ConstantMetricU64Error {
    #[error("Simple parameter value error.")]
    ConstParameterValuesError(#[from] ConstParameterValuesError),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConstantMetricU64 {
    IndexParameterValue(ConstParameterIndex<u64>),
    MultiParameterValue {
        index: ConstParameterIndex<MultiValue>,
        key: String,
    },
    Constant(u64),
}

impl ConstantMetricU64 {
    pub fn get_value(&self, values: &ConstParameterValues) -> Result<u64, ConstantMetricU64Error> {
        match self {
            ConstantMetricU64::IndexParameterValue(idx) => Ok(values.get_u64(*idx)?),
            ConstantMetricU64::MultiParameterValue { index, key } => Ok(values.get_multi_u64(*index, key)?),
            ConstantMetricU64::Constant(v) => Ok(*v),
        }
    }
}

#[derive(Debug, Error)]
pub enum SimpleMetricU64Error {
    #[error("Simple parameter value error.")]
    SimpleParameterValuesError(#[from] SimpleParameterValuesError),
    #[error("Constant metric error.")]
    ConstantMetricError(#[from] ConstantMetricU64Error),
    #[error("Cannot simplify metric to a constant metric")]
    CannotSimplifyMetric,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SimpleMetricU64 {
    IndexParameterValue {
        index: SimpleParameterIndex<u64>,
    },
    MultiParameterValue {
        index: SimpleParameterIndex<MultiValue>,
        key: String,
    },
    Constant(ConstantMetricU64),
}

impl SimpleMetricU64 {
    pub fn get_value(&self, values: &SimpleParameterValues) -> Result<u64, SimpleMetricU64Error> {
        match self {
            SimpleMetricU64::IndexParameterValue { index } => Ok(values.get_u64(*index)?),
            SimpleMetricU64::MultiParameterValue { index, key } => Ok(values.get_multi_u64(*index, key)?),
            SimpleMetricU64::Constant(m) => Ok(m.get_value(values.get_constant_values())?),
        }
    }
}

#[derive(Debug, Error)]
pub enum MetricU64Error {
    #[error("Index parameter not found: {index}")]
    IndexParameterNotFound { index: SimpleParameterIndex<u64> },
    #[error("Multi-parameter not found: {index}, key: {key}")]
    MultiParameterNotFound {
        index: SimpleParameterIndex<MultiValue>,
        key: String,
    },
    #[error("State error.")]
    StateError(#[from] StateError),
    #[error("Simple metric error.")]
    SimpleMetricError(#[from] SimpleMetricU64Error),
    #[error("Cannot simplify metric to a simple metric")]
    CannotSimplifyMetric,
    #[error("General parameter with has no key: {key}")]
    GeneralMultiValueParameterKeyNotFound { key: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetricU64 {
    ParameterU64 {
        source: ParameterValueSource<u64>,
    },
    ParameterMulti {
        source: ParameterValueSource<MultiValue>,
        key: String,
    },
    Simple(SimpleMetricU64),
    InterNetworkTransfer(MultiNetworkTransferIndex),
}

impl MetricU64 {
    pub fn get_value(&self, _network: &Network, state: &State) -> Result<u64, MetricU64Error> {
        match self {
            Self::ParameterU64 { source } => match source {
                ParameterValueSource::Before(index) => Ok(state.get_general_parameter_u64_before(*index)?),
                ParameterValueSource::After(index) => Ok(state.get_general_parameter_u64_after(*index)?),
                ParameterValueSource::Requested { before, after } => match state.get_calculation_phase() {
                    CalculationPhase::Before => Ok(state.get_general_parameter_u64_before(*before)?),
                    CalculationPhase::After => Ok(state.get_general_parameter_u64_after(*after)?),
                },
            },
            Self::ParameterMulti { source, key } => {
                let mv = match source {
                    ParameterValueSource::Before(index) => state.get_general_parameter_multi_before(*index)?,
                    ParameterValueSource::After(index) => state.get_general_parameter_multi_after(*index)?,
                    ParameterValueSource::Requested { before, after } => match state.get_calculation_phase() {
                        CalculationPhase::Before => state.get_general_parameter_multi_before(*before)?,
                        CalculationPhase::After => state.get_general_parameter_multi_after(*after)?,
                    },
                };
                let value = mv
                    .get_index(key)
                    .ok_or_else(|| MetricU64Error::GeneralMultiValueParameterKeyNotFound { key: key.clone() })?;
                Ok(*value)
            }
            Self::Simple(s) => Ok(s.get_value(&state.get_simple_parameter_values())?),
            Self::InterNetworkTransfer(idx) => Ok(state.get_inter_network_transfer_value_u64(*idx)?),
        }
    }
}

impl From<u64> for ConstantMetricU64 {
    fn from(v: u64) -> Self {
        ConstantMetricU64::Constant(v)
    }
}

impl<T> From<T> for SimpleMetricU64
where
    T: Into<ConstantMetricU64>,
{
    fn from(v: T) -> Self {
        SimpleMetricU64::Constant(v.into())
    }
}

impl<T> From<T> for MetricU64
where
    T: Into<SimpleMetricU64>,
{
    fn from(v: T) -> Self {
        MetricU64::Simple(v.into())
    }
}

impl TryFrom<MetricU64> for SimpleMetricU64 {
    type Error = MetricU64Error;

    fn try_from(value: MetricU64) -> Result<Self, Self::Error> {
        match value {
            MetricU64::Simple(s) => Ok(s),
            _ => Err(MetricU64Error::CannotSimplifyMetric),
        }
    }
}

impl TryFrom<SimpleMetricU64> for ConstantMetricU64 {
    type Error = SimpleMetricU64Error;

    fn try_from(value: SimpleMetricU64) -> Result<Self, Self::Error> {
        match value {
            SimpleMetricU64::Constant(c) => Ok(c),
            _ => Err(SimpleMetricU64Error::CannotSimplifyMetric),
        }
    }
}

impl TryFrom<MetricU64> for ConstantMetricU64 {
    type Error = MetricU64Error;

    fn try_from(value: MetricU64) -> Result<Self, Self::Error> {
        let simple_metric: SimpleMetricU64 = value.try_into()?;
        let constant_metric: ConstantMetricU64 = simple_metric.try_into()?;
        Ok(constant_metric)
    }
}

/// Try to convert a slice of [`MetricU64`] into a vector of [`ConstantMetricU64`].
/// If any of the metrics cannot be converted, return `None`.
pub fn try_into_constant_metrics_u64(metrics: &[MetricU64]) -> Option<Vec<ConstantMetricU64>> {
    metrics
        .iter()
        .map(|m| m.clone().try_into())
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

/// Try to convert a slice of [`MetricU64`] into a vector of [`SimpleMetricU64`].
/// If any of the metrics cannot be converted, return `None`.
pub fn try_into_simple_metrics_u64(metrics: &[MetricU64]) -> Option<Vec<SimpleMetricU64>> {
    metrics
        .iter()
        .map(|m| m.clone().try_into())
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

#[derive(Debug, Error)]
pub enum MetricU64ResolutionError {
    #[error("Node not found when resolving U64 metric: {node}")]
    NodeNotFound { node: UnresolvedNode },
    #[error("Parameter not found when resolving U64 metric: {parameter}")]
    ParameterNotFound { parameter: ParameterName },
    #[error("Inter-network transfer not found when resolving U64 metric: {transfer}")]
    InterNetworkTransferNotFound { transfer: String },
    #[error(
        "Inter-network transfer `{transfer}` is a float transfer and cannot be read as an index. Give the transfer `\"type\": \"Index\"` to transfer an index value."
    )]
    InterNetworkTransferNotAnIndex { transfer: String },
    #[error(
        "Parameter not registered in the correct phase when resolving U64 metric: {parameter}, consumer phase: {consumer_phase:?}, return value: {return_value:?}"
    )]
    ParameterNotRegisteredInCorrectPhase {
        parameter: ParameterName,
        consumer_phase: MetricConsumerPhase,
        return_value: UnresolvedParameterReturnValue,
    },
}

#[derive(Debug)]
pub enum UnresolvedMetricU64 {
    ParameterValue {
        name: ParameterName,
        return_value: UnresolvedParameterReturnValue,
    },
    MultiParameterValue {
        name: ParameterName,
        key: String,
        return_value: UnresolvedParameterReturnValue,
    },
    InterNetworkTransfer(String),
    Constant(u64),
}

impl UnresolvedMetricU64 {
    pub fn new_parameter_before<N: Into<ParameterName>>(name: N) -> Self {
        Self::ParameterValue {
            name: name.into(),
            return_value: UnresolvedParameterReturnValue::Before,
        }
    }

    pub fn new_parameter_after<N: Into<ParameterName>>(name: N) -> Self {
        Self::ParameterValue {
            name: name.into(),
            return_value: UnresolvedParameterReturnValue::After,
        }
    }

    pub fn new_parameter_both<N: Into<ParameterName>>(name: N) -> Self {
        Self::ParameterValue {
            name: name.into(),
            return_value: UnresolvedParameterReturnValue::Both,
        }
    }
    pub fn resolve(
        &self,
        resolution_maps: &ResolutionMaps,
        consumer_phase: MetricConsumerPhase,
    ) -> Result<MetricU64, MetricU64ResolutionError> {
        let m = match self {
            UnresolvedMetricU64::ParameterValue { name, return_value } => {
                let idx = resolution_maps.parameters_u64.get(name).ok_or_else(|| {
                    MetricU64ResolutionError::ParameterNotFound {
                        parameter: name.clone(),
                    }
                })?;

                resolve_parameter_index_u64_to_metric_u64(name, *idx, *return_value, consumer_phase)?
            }
            UnresolvedMetricU64::MultiParameterValue {
                name,
                key,
                return_value,
            } => {
                let idx = resolution_maps.parameters_multi.get(name).ok_or_else(|| {
                    MetricU64ResolutionError::ParameterNotFound {
                        parameter: name.clone(),
                    }
                })?;

                resolve_parameter_index_multi_to_metric_u64(name, idx.clone(), key, *return_value, consumer_phase)?
            }
            UnresolvedMetricU64::InterNetworkTransfer(unresolved) => {
                let idx = resolution_maps.inter_network_transfers.get(unresolved).ok_or_else(|| {
                    MetricU64ResolutionError::InterNetworkTransferNotFound {
                        transfer: unresolved.clone(),
                    }
                })?;

                match idx {
                    MultiNetworkTransferRef::U64(idx) => MetricU64::InterNetworkTransfer(*idx),
                    MultiNetworkTransferRef::F64(_) => {
                        return Err(MetricU64ResolutionError::InterNetworkTransferNotAnIndex {
                            transfer: unresolved.clone(),
                        });
                    }
                }
            }
            UnresolvedMetricU64::Constant(value) => (*value).into(),
        };

        Ok(m)
    }
}

impl From<u64> for UnresolvedMetricU64 {
    fn from(v: u64) -> Self {
        Self::Constant(v)
    }
}

/// Resolve a [`ParameterIndex<u64>`] to a [`MetricU64`] using the provided [`UnresolvedParameterReturnValue`]
/// and [`MetricConsumerPhase`]. This function is used to determine if a parameter can be resolved to a metric
/// based on the phase in which the consumer is using the metric and the return value of the parameter.
///
/// If the parameter cannot be resolved to a metric, an error is returned.
fn resolve_parameter_index_u64_to_metric_u64(
    name: &ParameterName,
    idx: ParameterIndex<u64>,
    parameter_return_value: UnresolvedParameterReturnValue,
    consumer_phase: MetricConsumerPhase,
) -> Result<MetricU64, MetricU64ResolutionError> {
    match idx {
        // Constant and simple can always be resolved to a metric, regardless of the consumer phase
        // as long as the parameter return value is "before".
        ParameterIndex::Const(idx) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(ConstantMetricU64::IndexParameterValue(idx).into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricU64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        ParameterIndex::Simple(idx) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(SimpleMetricU64::IndexParameterValue { index: idx }.into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricU64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        // General parameters must be validated against the consumer phase to determine if they can be resolved to a metric.
        ParameterIndex::General(idx) => {
            let source = resolve_parameter_return_value(idx.before, idx.after, parameter_return_value, consumer_phase)
                .ok_or_else(|| MetricU64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })?;

            Ok(MetricU64::ParameterU64 { source })
        }
    }
}

/// Resolve a [`ParameterIndex<MultiValue>`] to a [`MetricU64`] using the provided [`UnresolvedParameterReturnValue`]
/// and [`MetricConsumerPhase`]. This function is used to determine if a parameter can be resolved to a metric
/// based on the phase in which the consumer is using the metric and the return value of the parameter.
///
/// If the parameter cannot be resolved to a metric, an error is returned.
fn resolve_parameter_index_multi_to_metric_u64(
    name: &ParameterName,
    idx: ParameterIndex<MultiValue>,
    key: &str,
    parameter_return_value: UnresolvedParameterReturnValue,
    consumer_phase: MetricConsumerPhase,
) -> Result<MetricU64, MetricU64ResolutionError> {
    match idx {
        // Constant and simple can always be resolved to a metric, regardless of the consumer phase
        // as long as the parameter return value is "before".
        ParameterIndex::Const(index) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(ConstantMetricU64::MultiParameterValue {
                index,
                key: key.to_string(),
            }
            .into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricU64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        ParameterIndex::Simple(index) => match parameter_return_value {
            UnresolvedParameterReturnValue::Before => Ok(SimpleMetricU64::MultiParameterValue {
                index,
                key: key.to_string(),
            }
            .into()),
            UnresolvedParameterReturnValue::After
            | UnresolvedParameterReturnValue::AfterOrElseInitial
            | UnresolvedParameterReturnValue::Both => {
                Err(MetricU64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })
            }
        },
        // General parameters must be validated against the consumer phase to determine if they can be resolved to a metric.
        ParameterIndex::General(idx) => {
            let source = resolve_parameter_return_value(idx.before, idx.after, parameter_return_value, consumer_phase)
                .ok_or_else(|| MetricU64ResolutionError::ParameterNotRegisteredInCorrectPhase {
                    parameter: name.clone(),
                    consumer_phase,
                    return_value: parameter_return_value,
                })?;

            Ok(MetricU64::ParameterMulti {
                source,
                key: key.to_string(),
            })
        }
    }
}
