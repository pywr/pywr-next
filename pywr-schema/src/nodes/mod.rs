//! This module contains the definition of all nodes in the model.
//!
//! Nodes are the main components of a Pywr network. They are connected to each other by [`crate::edge::Edge`]s
//! and can have various constraints and parameters. Each node type has its own specific
//! implementation, that defines its behaviour in the overall model.
//!
//! The valid nodes are defined in the [`Node`] enum, which is a tagged union of all the
//! node types. For more information on the individual nodes, see their individual modules.
//!
//! # Attributes
//!
//! Node attributes are properties that nodes can have, such as volume, cost, or flow. These attributes
//! are defined in the [`NodeAttribute`] enum, which is a tagged union of all the possible attributes.
//! Not all nodes have all attributes, and an error will be raised if an attribute is requested that
//! is not supported by the node.
//!
//! Each node can convert a subset of the attributes into a [`pywr_core::metric::MetricF64`], which can then be used
//! in calculations in the model. For example, by other parameters or in output [`crate::metric_sets::MetricSet`]s.
//!
//! # Components
//!
//! Similarly to attributes, nodes can have components that refer to particular sub-components of the node.
//! This is useful for nodes that have multiple components, such as a [`ReservoirNode`]. The purpose
//! of the component is to give a more fine-grained control over the node's behaviour when used
//! in constraints.
//!
//! Certain nodes, such as [`VirtualStorageNode`] or [`ReservoirNode`], refer to other nodes in the model
//! and have a special representation in the model. In this case the components are used to determine
//! how the referred to node behaves. For example, [`VirtualStorageNode`] representing a licence may
//! wish to use the inflow (gross) or outflow (net) from a [`WaterTreatmentWorksNode`]. The component
//! is used to determine which of these values is used in the constraint.
//!
//! # Slots
//!
//! Some nodes have multiple input or output connectors, which are referred to as "slots". These
//! are used to connect to different parts of the node. For example, a [`ReservoirNode`] has
//! output slots for connecting either the spill, compensation or storage itself.
//!
mod abstraction;
mod attributes;
mod components;
mod core;
mod delay;
mod demand;
mod loss_link;
mod piecewise_link;
mod piecewise_storage;
mod placeholder;
mod reservoir;
mod river;
mod river_gauge;
mod river_split_with_gauge;
mod slots;
mod turbine;
mod water_treatment_works;
// `virtual` is a reserved keyword in Rust, so we use `virtual_nodes` as the module name
mod virtual_nodes;

use crate::error::{ComponentConversionError, ConversionError, SchemaError};
use crate::metric::Metric;
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::{Parameter, validate_each_parameter};
use crate::util::duplicates;
use crate::v1::{ConversionData, TryFromV1, TryIntoV2};
use crate::validation::{EdgeProblem, NodeProblem, NodeReferenceProblem};
use crate::visit::{Reference, ReferenceMut, VisitMetrics, VisitPaths, VisitReferences};
pub use abstraction::{AbstractionNode, AbstractionNodeAttribute, AbstractionNodeComponent, AbstractionOutputNodeSlot};
pub use attributes::NodeAttribute;
pub use components::NodeComponent;
pub use core::{
    CatchmentNode, CatchmentNodeAttribute, CatchmentNodeComponent, InputNode, InputNodeAttribute, InputNodeComponent,
    LinkNode, LinkNodeAttribute, LinkNodeComponent, OutputNode, OutputNodeAttribute, OutputNodeComponent,
    SoftConstraint, StorageInitialVolume, StorageInitialVolumeType, StorageNode, StorageNodeAttribute,
};
pub use delay::{DelayNode, DelayNodeAttribute, DelayNodeComponent};
pub use demand::{DemandNode, DemandNodeAttribute, DemandNodeComponent};
pub use loss_link::{LossFactor, LossFactorType, LossLinkNode, LossLinkNodeAttribute, LossLinkNodeComponent};
pub use piecewise_link::{
    PiecewiseLinkNode, PiecewiseLinkNodeAttribute, PiecewiseLinkNodeComponent, PiecewiseLinkStep,
};
pub use piecewise_storage::{PiecewiseStorageNode, PiecewiseStorageNodeAttribute, PiecewiseStore};
pub use placeholder::PlaceholderNode;
#[cfg(feature = "core")]
use pywr_core::{metric::UnresolvedMetricF64, node::UnresolvedNode};
use pywr_schema_macros::{PywrFromAllOtherVariants, PywrIntoType, PywrVisitAll};
use pywr_v1_schema::nodes::{
    CoreNode as CoreNodeV1, Node as NodeV1, NodeMeta as NodeMetaV1, NodePosition as NodePositionV1,
};
pub use reservoir::{
    Bathymetry, BathymetryType, Compensation, Evaporation, Leakage, OutflowNodeType, Rainfall, ReservoirNode,
    ReservoirNodeAttribute, ReservoirNodeComponent, ReservoirOutputNodeSlot, Spill,
};
pub use river::{
    MuskingumInitialCondition, MuskingumInitialConditionType, RiverNode, RiverNodeAttribute, RiverNodeComponent,
    RoutingMethod, RoutingMethodType,
};
pub use river_gauge::{RiverGaugeNode, RiverGaugeNodeAttribute, RiverGaugeNodeComponent};
pub use river_split_with_gauge::{
    RiverSplit, RiverSplitWithGaugeNode, RiverSplitWithGaugeNodeAttribute, RiverSplitWithGaugeNodeComponent,
    RiverSplitWithGaugeOutputNodeSlot,
};
use schemars::JsonSchema;
pub use slots::NodeSlot;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use strum::IntoEnumIterator;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};
pub use turbine::{TargetType, TurbineNode, TurbineNodeAttribute, TurbineNodeComponent};
pub use virtual_nodes::{
    AggregatedNode, AggregatedNodeAttribute, AggregatedStorageNode, AggregatedStorageNodeAttribute, AnnualReset,
    Relationship, RelationshipType, RollingWindow, RollingWindowType, SeasonalReset, VirtualNode, VirtualNodeType,
    VirtualStorageCostAggregation, VirtualStorageCostAggregationType, VirtualStorageNode, VirtualStorageNodeAttribute,
    VirtualStorageReset, VirtualStorageResetType, VirtualStorageResetVolume, VirtualStorageResetVolumeType,
};
pub use water_treatment_works::{
    WaterTreatmentWorksNode, WaterTreatmentWorksNodeAttribute, WaterTreatmentWorksNodeComponent,
};

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Copy, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct NodePosition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schematic: Option<(f32, f32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geographic: Option<(f32, f32)>,
}

impl NodePosition {
    /// Apply an offset to the schematic position of the node.
    ///
    /// If the node does not have a schematic position, the offset will be applied to the default position of (0.0, 0.0).
    pub fn apply_schematic_offset(&mut self, offset: (f32, f32)) {
        if let Some((x, y)) = &mut self.schematic {
            *x += offset.0;
            *y += offset.1;
        } else {
            self.schematic = Some(offset);
        }
    }

    /// Apply an offset to the geographic position of the node.
    ///
    /// If the node does not have a geographic position, the offset will be applied to the default position of (0.0, 0.0).
    pub fn apply_geographic_offset(&mut self, offset: (f32, f32)) {
        if let Some((lat, lon)) = &mut self.geographic {
            *lat += offset.0;
            *lon += offset.1;
        } else {
            self.geographic = Some(offset);
        }
    }
}

impl From<NodePositionV1> for NodePosition {
    fn from(v1: NodePositionV1) -> Self {
        Self {
            schematic: v1.schematic,
            geographic: v1.geographic,
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct NodeMeta {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<NodePosition>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub tags: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Box<crate::meta::ComponentProvenance>>,
}

impl crate::meta::ComponentMeta for NodeMeta {
    fn provenance(&self) -> Option<&crate::meta::ComponentProvenance> {
        self.provenance.as_deref()
    }

    fn set_provenance(&mut self, provenance: crate::meta::ComponentProvenance) {
        self.provenance = Some(Box::new(provenance));
    }

    fn clear_provenance(&mut self) {
        self.provenance = None;
    }
}

impl NodeMeta {
    pub fn apply_schematic_offset(&mut self, offset: (f32, f32)) {
        if let Some(position) = &mut self.position {
            position.apply_schematic_offset(offset);
        } else {
            self.position = Some(NodePosition {
                schematic: Some(offset),
                geographic: None,
            });
        }
    }

    pub fn apply_geographic_offset(&mut self, offset: (f32, f32)) {
        if let Some(position) = &mut self.position {
            position.apply_geographic_offset(offset);
        } else {
            self.position = Some(NodePosition {
                schematic: None,
                geographic: Some(offset),
            });
        }
    }
}

impl TryFrom<NodeMetaV1> for NodeMeta {
    type Error = ConversionError;

    fn try_from(v1: NodeMetaV1) -> Result<Self, Self::Error> {
        Ok(Self {
            name: v1.name,
            comment: v1.comment,
            position: v1.position.map(|p| p.into()),
            tags: crate::v1::convert_tags(v1.tags)?,
            provenance: None,
        })
    }
}

/// Create a blank [`Node`] of the given type.
///
/// Every field of the returned node is at its default value, including the node's name.
impl From<NodeType> for Node {
    fn from(node_type: NodeType) -> Self {
        match node_type {
            NodeType::Input => Node::Input(InputNode::default()),
            NodeType::Link => Node::Link(LinkNode::default()),
            NodeType::Output => Node::Output(OutputNode::default()),
            NodeType::Demand => Node::Demand(DemandNode::default()),
            NodeType::Storage => Node::Storage(StorageNode::default()),
            NodeType::Catchment => Node::Catchment(CatchmentNode::default()),
            NodeType::RiverGauge => Node::RiverGauge(RiverGaugeNode::default()),
            NodeType::LossLink => Node::LossLink(LossLinkNode::default()),
            NodeType::Delay => Node::Delay(DelayNode::default()),
            NodeType::PiecewiseLink => Node::PiecewiseLink(PiecewiseLinkNode::default()),
            NodeType::PiecewiseStorage => Node::PiecewiseStorage(PiecewiseStorageNode::default()),
            NodeType::River => Node::River(RiverNode::default()),
            NodeType::RiverSplitWithGauge => Node::RiverSplitWithGauge(RiverSplitWithGaugeNode::default()),
            NodeType::WaterTreatmentWorks => Node::WaterTreatmentWorks(WaterTreatmentWorksNode::default()),
            NodeType::Turbine => Node::Turbine(TurbineNode::default()),
            NodeType::Reservoir => Node::Reservoir(ReservoirNode::default()),
            NodeType::Placeholder => Node::Placeholder(PlaceholderNode::default()),
            NodeType::Abstraction => Node::Abstraction(AbstractionNode::default()),
        }
    }
}

/// The main enum for all nodes in the model.
#[derive(
    serde::Deserialize,
    serde::Serialize,
    Clone,
    EnumDiscriminants,
    Debug,
    JsonSchema,
    Display,
    PywrFromAllOtherVariants,
    PywrIntoType,
)]
#[pywr_from_all_other_variants(files(
    "src/nodes/abstraction.rs",
    "src/nodes/core.rs",
    "src/nodes/demand.rs",
    "src/nodes/delay.rs",
    "src/nodes/loss_link.rs",
    "src/nodes/piecewise_link.rs",
    "src/nodes/piecewise_storage.rs",
    "src/nodes/placeholder.rs",
    "src/nodes/reservoir.rs",
    "src/nodes/river.rs",
    "src/nodes/river_gauge.rs",
    "src/nodes/river_split_with_gauge.rs",
    "src/nodes/turbine.rs",
    "src/nodes/water_treatment_works.rs",
))]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
// This creates a separate enum called `NodeType` that is available in this module.
#[strum_discriminants(name(NodeType))]
// This is currently required by the `Reservoir` node. Rather than box it
#[allow(clippy::large_enum_variant)]
pub enum Node {
    Input(InputNode),
    Link(LinkNode),
    Output(OutputNode),
    Demand(DemandNode),
    Storage(StorageNode),
    Catchment(CatchmentNode),
    RiverGauge(RiverGaugeNode),
    LossLink(LossLinkNode),
    Delay(DelayNode),
    PiecewiseLink(PiecewiseLinkNode),
    PiecewiseStorage(PiecewiseStorageNode),
    River(RiverNode),
    RiverSplitWithGauge(RiverSplitWithGaugeNode),
    WaterTreatmentWorks(WaterTreatmentWorksNode),
    Turbine(TurbineNode),
    Reservoir(ReservoirNode),
    Placeholder(PlaceholderNode),
    Abstraction(AbstractionNode),
}

impl Node {
    pub fn name(&self) -> &str {
        self.meta().name.as_str()
    }

    pub fn position(&self) -> Option<&NodePosition> {
        self.meta().position.as_ref()
    }

    pub fn node_type(&self) -> NodeType {
        // Implementation provided by the `EnumDiscriminants` derive macro.
        self.into()
    }

    pub fn is_placeholder(&self) -> bool {
        matches!(self, Self::Placeholder(_))
    }

    /// Returns true if this node is a storage, as the members of an [`AggregatedStorageNode`]
    /// must be.
    pub fn is_storage(&self) -> bool {
        match self {
            Node::Storage(_) | Node::PiecewiseStorage(_) | Node::Reservoir(_) => true,
            Node::Input(_)
            | Node::Link(_)
            | Node::Output(_)
            | Node::Demand(_)
            | Node::Catchment(_)
            | Node::RiverGauge(_)
            | Node::LossLink(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::River(_)
            | Node::RiverSplitWithGauge(_)
            | Node::WaterTreatmentWorks(_)
            | Node::Turbine(_)
            | Node::Placeholder(_)
            | Node::Abstraction(_) => false,
        }
    }

    pub fn meta(&self) -> &NodeMeta {
        match self {
            Node::Input(n) => &n.meta,
            Node::Link(n) => &n.meta,
            Node::Output(n) => &n.meta,
            Node::Demand(n) => &n.meta,
            Node::Storage(n) => &n.meta,
            Node::Catchment(n) => &n.meta,
            Node::RiverGauge(n) => &n.meta,
            Node::LossLink(n) => &n.meta,
            Node::River(n) => &n.meta,
            Node::RiverSplitWithGauge(n) => &n.meta,
            Node::WaterTreatmentWorks(n) => &n.meta,
            Node::PiecewiseLink(n) => &n.meta,
            Node::PiecewiseStorage(n) => &n.meta,
            Node::Delay(n) => &n.meta,
            Node::Turbine(n) => &n.meta,
            Node::Reservoir(n) => n.meta(),
            Node::Placeholder(n) => &n.meta,
            Node::Abstraction(n) => &n.meta,
        }
    }

    /// Get a mutable reference to the node's metadata.
    pub fn meta_mut(&mut self) -> &mut NodeMeta {
        match self {
            Node::Input(n) => &mut n.meta,
            Node::Link(n) => &mut n.meta,
            Node::Output(n) => &mut n.meta,
            Node::Demand(n) => &mut n.meta,
            Node::Storage(n) => &mut n.meta,
            Node::Catchment(n) => &mut n.meta,
            Node::RiverGauge(n) => &mut n.meta,
            Node::LossLink(n) => &mut n.meta,
            Node::River(n) => &mut n.meta,
            Node::RiverSplitWithGauge(n) => &mut n.meta,
            Node::WaterTreatmentWorks(n) => &mut n.meta,
            Node::PiecewiseLink(n) => &mut n.meta,
            Node::PiecewiseStorage(n) => &mut n.meta,
            Node::Delay(n) => &mut n.meta,
            Node::Turbine(n) => &mut n.meta,
            Node::Reservoir(n) => n.meta_mut(),
            Node::Placeholder(n) => &mut n.meta,
            Node::Abstraction(n) => &mut n.meta,
        }
    }

    /// Returns true if this node can be the `to_node` of an edge.
    ///
    /// [`Node::Input`] and [`Node::Catchment`] are built as a `pywr-core` input node, which
    /// rejects any incoming edge with `NodeBuilderError::UnexpectedIncomingEdges`. Every other
    /// node type can receive flow — including [`Node::Delay`] and a routing [`Node::River`],
    /// which are built from a core input *and* output node but wire their inflow to the output.
    pub fn accepts_inflow(&self) -> bool {
        match self {
            Node::Input(_) | Node::Catchment(_) => false,
            Node::Link(_)
            | Node::Output(_)
            | Node::Demand(_)
            | Node::Storage(_)
            | Node::RiverGauge(_)
            | Node::LossLink(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::PiecewiseStorage(_)
            | Node::River(_)
            | Node::RiverSplitWithGauge(_)
            | Node::WaterTreatmentWorks(_)
            | Node::Turbine(_)
            | Node::Reservoir(_)
            | Node::Placeholder(_)
            | Node::Abstraction(_) => true,
        }
    }

    /// Returns true if this node can be the `from_node` of an edge.
    ///
    /// [`Node::Output`] and [`Node::Demand`] are built as a `pywr-core` output node, which rejects
    /// any outgoing edge with `NodeBuilderError::UnexpectedOutgoingEdges`. Every other node type
    /// either is, or expands to, a node that can provide flow — including [`Node::Delay`] and a
    /// routing [`Node::River`], which take their outflow from a core input node.
    pub fn provides_outflow(&self) -> bool {
        match self {
            Node::Output(_) => false,
            Node::Demand(_) => false,
            Node::Input(_)
            | Node::Link(_)
            | Node::Storage(_)
            | Node::Catchment(_)
            | Node::RiverGauge(_)
            | Node::LossLink(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::PiecewiseStorage(_)
            | Node::River(_)
            | Node::RiverSplitWithGauge(_)
            | Node::WaterTreatmentWorks(_)
            | Node::Turbine(_)
            | Node::Reservoir(_)
            | Node::Placeholder(_)
            | Node::Abstraction(_) => true,
        }
    }

    /// Get any input (or "to") slots that this node has.
    pub fn iter_input_slots(&self) -> Option<Box<dyn Iterator<Item = NodeSlot> + '_>> {
        match self {
            Node::Input(_) => None,
            Node::Link(_) => None,
            Node::Output(_) => None,
            Node::Demand(_) => None,
            Node::Storage(_) => None,
            Node::Catchment(_) => None,
            Node::RiverGauge(_) => None,
            Node::LossLink(_) => None,
            Node::Delay(_) => None,
            Node::PiecewiseLink(_) => None,
            Node::PiecewiseStorage(_) => None,
            Node::River(_) => None,
            Node::RiverSplitWithGauge(_) => None,
            Node::WaterTreatmentWorks(_) => None,
            Node::Turbine(_) => None,
            Node::Reservoir(_) => None,
            Node::Placeholder(_) => None,
            Node::Abstraction(_) => None,
        }
    }

    /// Validate the provided input slot converting it into a [`NodeSlot`] if a default is available.
    ///
    /// [`None`] is returned if the node does not support slots and the provided slot is [`None`].
    /// If the node does support slots, then the provided slot is validated and returned as a [`NodeSlot`].
    /// If the provided slot is [`None`] and the node has a default slot, then the default slot is returned.
    ///
    /// [`Node::Placeholder`] nodes will accept any slot and return it as a [`NodeSlot`].
    pub fn validate_input_slot(&self, slot: Option<&NodeSlot>) -> Result<Option<NodeSlot>, SchemaError> {
        match self {
            Node::Input(_)
            | Node::Link(_)
            | Node::Output(_)
            | Node::Demand(_)
            | Node::Storage(_)
            | Node::Catchment(_)
            | Node::RiverGauge(_)
            | Node::LossLink(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::PiecewiseStorage(_)
            | Node::River(_)
            | Node::RiverSplitWithGauge(_)
            | Node::WaterTreatmentWorks(_)
            | Node::Turbine(_)
            | Node::Reservoir(_)
            | Node::Abstraction(_) => match slot {
                Some(s) => Err(SchemaError::InputNodeSlotNotSupported { slot: s.clone() }),
                None => Ok(None),
            },
            Node::Placeholder(_) => Ok(slot.cloned()),
        }
    }

    /// Get any output (or "from") slots that this node has.
    pub fn iter_output_slots(&self) -> Option<Box<dyn Iterator<Item = NodeSlot> + '_>> {
        match self {
            Node::Input(_) => None,
            Node::Link(_) => None,
            Node::Output(_) => None,
            Node::Demand(_) => None,
            Node::Storage(_) => None,
            Node::Catchment(_) => None,
            Node::RiverGauge(_) => None,
            Node::LossLink(_) => None,
            Node::Delay(_) => None,
            Node::PiecewiseLink(_) => None,
            Node::PiecewiseStorage(_) => None,
            Node::River(_) => None,
            Node::RiverSplitWithGauge(n) => Some(Box::new(n.iter_output_slots().map(|s| s.into()))),
            Node::WaterTreatmentWorks(_) => None,
            Node::Turbine(_) => None,
            Node::Reservoir(n) => Some(Box::new(n.iter_output_slots().map(|s| s.into()))),
            Node::Placeholder(_) => None,
            Node::Abstraction(n) => Some(Box::new(n.iter_output_slots().map(|s| s.into()))),
        }
    }

    /// Validate the provided output slot converting it into a [`NodeSlot`] if a default is available.
    ///
    /// [`None`] is returned if the node does not support slots and the provided slot is [`None`].
    /// If the node does support slots, then the provided slot is validated and returned as a [`NodeSlot`].
    /// If the provided slot is [`None`] and the node has a default slot, then the default slot is returned.
    ///
    /// [`Node::Placeholder`] nodes will accept any slot and return it as a [`NodeSlot`].
    pub fn validate_output_slot(&self, slot: Option<&NodeSlot>) -> Result<Option<NodeSlot>, SchemaError> {
        match self {
            Node::Input(_)
            | Node::Link(_)
            | Node::Output(_)
            | Node::Demand(_)
            | Node::Storage(_)
            | Node::Catchment(_)
            | Node::RiverGauge(_)
            | Node::LossLink(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::PiecewiseStorage(_)
            | Node::River(_)
            | Node::WaterTreatmentWorks(_)
            | Node::Turbine(_) => match slot {
                Some(s) => Err(SchemaError::OutputNodeSlotNotSupported { slot: s.clone() }),
                None => Ok(None),
            },
            Node::Placeholder(_) => Ok(slot.cloned()),
            Node::RiverSplitWithGauge(n) => n.output_slot(slot).map(|s| Some(s.into())),
            Node::Reservoir(n) => n.output_slot(slot).map(|s| Some(s.into())),
            Node::Abstraction(n) => n.output_slot(slot).map(|s| Some(s.into())),
        }
    }

    /// Check that this node can be the `from_node` of an edge leaving through `slot`: that it
    /// provides flow, then that it has the slot.
    pub fn validate_edge_from(&self, slot: Option<&NodeSlot>) -> Result<(), EdgeProblem> {
        if !self.provides_outflow() {
            return Err(EdgeProblem::NoOutflow {
                name: self.name().to_string(),
                node_type: self.node_type(),
            });
        }

        if let Some(slot) = slot {
            self.validate_output_slot(Some(slot))
                .map_err(|_| EdgeProblem::UnknownFromSlot {
                    name: self.name().to_string(),
                    node_type: self.node_type(),
                    slot: slot.clone(),
                    valid: self.iter_output_slots().map(|slots| slots.collect()),
                })?;
        }

        Ok(())
    }

    /// Check that this node can be the `to_node` of an edge arriving through `slot`: that it
    /// receives flow, then that it has the slot.
    pub fn validate_edge_to(&self, slot: Option<&NodeSlot>) -> Result<(), EdgeProblem> {
        if !self.accepts_inflow() {
            return Err(EdgeProblem::NoInflow {
                name: self.name().to_string(),
                node_type: self.node_type(),
            });
        }

        if let Some(slot) = slot {
            self.validate_input_slot(Some(slot))
                .map_err(|_| EdgeProblem::UnknownToSlot {
                    name: self.name().to_string(),
                    node_type: self.node_type(),
                    slot: slot.clone(),
                    valid: self.iter_input_slots().map(|slots| slots.collect()),
                })?;
        }

        Ok(())
    }

    pub fn default_attribute(&self) -> NodeAttribute {
        match self {
            Node::Input(n) => n.default_attribute().into(),
            Node::Link(n) => n.default_attribute().into(),
            Node::Output(n) => n.default_attribute().into(),
            Node::Demand(n) => n.default_attribute().into(),
            Node::Storage(n) => n.default_attribute().into(),
            Node::Catchment(n) => n.default_attribute().into(),
            Node::RiverGauge(n) => n.default_attribute().into(),
            Node::LossLink(n) => n.default_attribute().into(),
            Node::River(n) => n.default_attribute().into(),
            Node::RiverSplitWithGauge(n) => n.default_attribute().into(),
            Node::WaterTreatmentWorks(n) => n.default_attribute().into(),
            Node::PiecewiseLink(n) => n.default_attribute().into(),
            Node::PiecewiseStorage(n) => n.default_attribute().into(),
            Node::Delay(n) => n.default_attribute().into(),
            Node::Turbine(n) => n.default_attribute().into(),
            Node::Reservoir(n) => n.default_attribute().into(),
            Node::Placeholder(n) => n.default_attribute(),
            Node::Abstraction(n) => n.default_attribute().into(),
        }
    }

    /// Returns the attributes that this node has.
    pub fn attributes(&self) -> Vec<NodeAttribute> {
        match self {
            Node::Input(n) => n.available_attributes().into_iter().map(Into::into).collect(),
            Node::Link(n) => n.available_attributes().into_iter().map(Into::into).collect(),
            Node::Output(n) => n.available_attributes().into_iter().map(Into::into).collect(),
            Node::Demand(_) => DemandNodeAttribute::iter().map(Into::into).collect(),
            Node::Storage(_) => StorageNodeAttribute::iter().map(Into::into).collect(),
            Node::Catchment(_) => CatchmentNodeAttribute::iter().map(Into::into).collect(),
            Node::RiverGauge(_) => RiverGaugeNodeAttribute::iter().map(Into::into).collect(),
            Node::LossLink(n) => n.available_attributes().into_iter().map(Into::into).collect(),
            Node::River(_) => RiverNodeAttribute::iter().map(Into::into).collect(),
            Node::RiverSplitWithGauge(_) => RiverSplitWithGaugeNodeAttribute::iter().map(Into::into).collect(),
            Node::WaterTreatmentWorks(n) => n.available_attributes().into_iter().map(Into::into).collect(),
            Node::PiecewiseLink(_) => PiecewiseLinkNodeAttribute::iter().map(Into::into).collect(),
            Node::PiecewiseStorage(_) => PiecewiseStorageNodeAttribute::iter().map(Into::into).collect(),
            Node::Delay(_) => DelayNodeAttribute::iter().map(Into::into).collect(),
            Node::Turbine(_) => TurbineNodeAttribute::iter().map(Into::into).collect(),
            Node::Reservoir(_) => ReservoirNodeAttribute::iter().map(Into::into).collect(),
            Node::Placeholder(_) => Vec::new(),
            Node::Abstraction(_) => AbstractionNodeAttribute::iter().map(Into::into).collect(),
        }
    }

    /// Check that a metric can read this node's `attribute`, `None` being its default. A
    /// placeholder takes any reference.
    pub fn validate_reference(&self, attribute: Option<NodeAttribute>) -> Result<(), NodeReferenceProblem> {
        if self.is_placeholder() {
            return Ok(());
        }

        let Some(attribute) = attribute else {
            return Ok(());
        };
        let supported = self.attributes();

        if supported.contains(&attribute) {
            Ok(())
        } else {
            Err(NodeReferenceProblem::AttributeNotSupported { attribute, supported })
        }
    }

    /// Returns the default component for the node, if defined.
    pub fn default_component(&self) -> Option<NodeComponent> {
        match self {
            Node::Input(n) => Some(n.default_component().into()),
            Node::Link(n) => Some(n.default_component().into()),
            Node::Output(n) => Some(n.default_component().into()),
            Node::Demand(n) => Some(n.default_component().into()),
            Node::Catchment(n) => Some(n.default_component().into()),
            Node::Storage(_) => None,
            Node::RiverGauge(n) => Some(n.default_component().into()),
            Node::LossLink(n) => Some(n.default_component().into()),
            Node::Delay(n) => Some(n.default_component().into()),
            Node::PiecewiseLink(n) => Some(n.default_component().into()),
            Node::PiecewiseStorage(_) => None,
            Node::River(n) => Some(n.default_component().into()),
            Node::RiverSplitWithGauge(n) => Some(n.default_component().into()),
            Node::WaterTreatmentWorks(n) => Some(n.default_component().into()),
            Node::Turbine(n) => Some(n.default_component().into()),
            Node::Reservoir(n) => Some(n.default_component().into()),
            Node::Placeholder(_) => None,
            Node::Abstraction(n) => Some(n.default_component().into()),
        }
    }

    /// Returns the components that nodes of this type have. See [`Node::built_components`] for
    /// the ones this node builds.
    pub fn components(&self) -> Vec<NodeComponent> {
        match self {
            Node::Input(_) => InputNodeComponent::iter().map(Into::into).collect(),
            Node::Link(_) => LinkNodeComponent::iter().map(Into::into).collect(),
            Node::Output(_) => OutputNodeComponent::iter().map(Into::into).collect(),
            Node::Demand(_) => DemandNodeComponent::iter().map(Into::into).collect(),
            Node::Catchment(_) => CatchmentNodeComponent::iter().map(Into::into).collect(),
            Node::Storage(_) => Vec::new(),
            Node::RiverGauge(_) => RiverGaugeNodeComponent::iter().map(Into::into).collect(),
            Node::LossLink(_) => LossLinkNodeComponent::iter().map(Into::into).collect(),
            Node::Delay(_) => DelayNodeComponent::iter().map(Into::into).collect(),
            Node::PiecewiseLink(_) => PiecewiseLinkNodeComponent::iter().map(Into::into).collect(),
            Node::PiecewiseStorage(_) => Vec::new(),
            Node::River(_) => RiverNodeComponent::iter().map(Into::into).collect(),
            Node::RiverSplitWithGauge(_) => RiverSplitWithGaugeNodeComponent::iter().map(Into::into).collect(),
            Node::WaterTreatmentWorks(_) => WaterTreatmentWorksNodeComponent::iter().map(Into::into).collect(),
            Node::Turbine(_) => TurbineNodeComponent::iter().map(Into::into).collect(),
            Node::Reservoir(_) => ReservoirNodeComponent::iter().map(Into::into).collect(),
            Node::Placeholder(_) => Vec::new(),
            Node::Abstraction(_) => AbstractionNodeComponent::iter().map(Into::into).collect(),
        }
    }

    /// Returns the components this node builds, the only ones a virtual node's member can name.
    /// A reservoir builds `Compensation` only when `compensation` is set, for example.
    pub fn built_components(&self) -> Vec<NodeComponent> {
        match self {
            Node::LossLink(n) => n.built_components().map(Into::into).collect(),
            Node::River(n) => n.built_components().map(Into::into).collect(),
            Node::WaterTreatmentWorks(n) => n.built_components().map(Into::into).collect(),
            Node::Reservoir(n) => n.built_components().map(Into::into).collect(),
            Node::Input(_)
            | Node::Link(_)
            | Node::Output(_)
            | Node::Demand(_)
            | Node::Catchment(_)
            | Node::Storage(_)
            | Node::RiverGauge(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::PiecewiseStorage(_)
            | Node::RiverSplitWithGauge(_)
            | Node::Turbine(_)
            | Node::Placeholder(_)
            | Node::Abstraction(_) => self.components(),
        }
    }

    /// Get the locally defined parameters for this node.
    ///
    /// This does **not** return which parameters this node might reference, but rather
    /// the parameters that are defined on this node itself.
    pub fn local_parameters(&self) -> Option<&[Parameter]> {
        match self {
            Node::Input(n) => n.parameters.as_deref(),
            Node::Link(n) => n.parameters.as_deref(),
            Node::Output(n) => n.parameters.as_deref(),
            Node::Demand(n) => n.parameters.as_deref(),
            Node::Storage(n) => n.parameters.as_deref(),
            Node::Catchment(n) => n.parameters.as_deref(),
            Node::RiverGauge(n) => n.parameters.as_deref(),
            Node::LossLink(n) => n.parameters.as_deref(),
            Node::River(n) => n.parameters.as_deref(),
            Node::RiverSplitWithGauge(n) => n.parameters.as_deref(),
            Node::WaterTreatmentWorks(n) => n.parameters.as_deref(),
            Node::PiecewiseLink(n) => n.parameters.as_deref(),
            Node::PiecewiseStorage(n) => n.parameters.as_deref(),
            Node::Delay(n) => n.parameters.as_deref(),
            Node::Turbine(n) => n.parameters.as_deref(),
            Node::Reservoir(n) => n.parameters.as_deref(),
            Node::Placeholder(_) => None,
            Node::Abstraction(n) => n.parameters.as_deref(),
        }
    }

    pub fn local_parameters_mut(&mut self) -> Option<&mut [Parameter]> {
        match self {
            Node::Input(n) => n.parameters.as_deref_mut(),
            Node::Link(n) => n.parameters.as_deref_mut(),
            Node::Output(n) => n.parameters.as_deref_mut(),
            Node::Demand(n) => n.parameters.as_deref_mut(),
            Node::Storage(n) => n.parameters.as_deref_mut(),
            Node::Catchment(n) => n.parameters.as_deref_mut(),
            Node::RiverGauge(n) => n.parameters.as_deref_mut(),
            Node::LossLink(n) => n.parameters.as_deref_mut(),
            Node::River(n) => n.parameters.as_deref_mut(),
            Node::RiverSplitWithGauge(n) => n.parameters.as_deref_mut(),
            Node::WaterTreatmentWorks(n) => n.parameters.as_deref_mut(),
            Node::PiecewiseLink(n) => n.parameters.as_deref_mut(),
            Node::PiecewiseStorage(n) => n.parameters.as_deref_mut(),
            Node::Delay(n) => n.parameters.as_deref_mut(),
            Node::Turbine(n) => n.parameters.as_deref_mut(),
            Node::Reservoir(n) => n.parameters.as_deref_mut(),
            Node::Placeholder(_) => None,
            Node::Abstraction(n) => n.parameters.as_deref_mut(),
        }
    }

    /// Get local parameter by name.
    pub fn get_local_parameter(&self, name: &str) -> Option<&Parameter> {
        self.local_parameters()
            .and_then(|params| params.iter().find(|p| p.name() == name))
    }

    /// Check the node's own fields, its local parameters' names, and their fields, and return
    /// every problem found, in that order. A value in a table is not loaded, so it is not checked.
    pub fn validate(&self) -> Result<(), Vec<NodeProblem>> {
        let mut problems = match self {
            Node::LossLink(LossLinkNode { loss_factor, .. })
            | Node::River(RiverNode { loss_factor, .. })
            | Node::WaterTreatmentWorks(WaterTreatmentWorksNode { loss_factor, .. }) => {
                loss_factor.as_ref().map_or(Ok(()), LossFactor::validate)
            }
            Node::Storage(n) => n.validate(),
            Node::PiecewiseStorage(n) => n.validate(),
            Node::RiverSplitWithGauge(n) => n.validate(),
            Node::Reservoir(n) => n.validate(),
            Node::Input(_)
            | Node::Link(_)
            | Node::Output(_)
            | Node::Demand(_)
            | Node::Catchment(_)
            | Node::RiverGauge(_)
            | Node::Delay(_)
            | Node::PiecewiseLink(_)
            | Node::Turbine(_)
            | Node::Placeholder(_)
            | Node::Abstraction(_) => Ok(()),
        }
        .err()
        .unwrap_or_default();

        let locals = self.local_parameters().unwrap_or_default();

        problems.extend(duplicates(locals, Parameter::name).into_iter().map(|(name, count)| {
            NodeProblem::DuplicateLocalParameterName {
                name: name.to_string(),
                count,
            }
        }));

        problems.extend(validate_each_parameter(locals).map(|(parameter, problem)| {
            NodeProblem::InvalidLocalParameter {
                parameter: parameter.to_string(),
                problem,
            }
        }));

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl Node {
    /// Get the input connectors for this node.
    ///
    /// The `slot` argument is used for nodes that have multiple input connectors. If the node
    /// does not have multiple input connectors, then a [`SchemaError`] is returned.
    ///
    /// The input connectors are returned as a vector of unresolved node names.
    ///
    pub fn input_connectors(&self, slot: Option<&NodeSlot>) -> Result<Vec<UnresolvedNode>, SchemaError> {
        match self {
            Node::Input(n) => n.input_connectors(slot),
            Node::Link(n) => n.input_connectors(slot),
            Node::Output(n) => n.input_connectors(slot),
            Node::Demand(n) => n.input_connectors(slot),
            Node::Storage(n) => n.input_connectors(slot),
            Node::Catchment(n) => n.input_connectors(slot),
            Node::RiverGauge(n) => n.input_connectors(slot),
            Node::LossLink(n) => n.input_connectors(slot),
            Node::River(n) => n.input_connectors(slot),
            Node::RiverSplitWithGauge(n) => n.input_connectors(slot),
            Node::WaterTreatmentWorks(n) => n.input_connectors(slot),
            Node::PiecewiseLink(n) => n.input_connectors(slot),
            Node::PiecewiseStorage(n) => n.input_connectors(slot),
            Node::Delay(n) => n.input_connectors(slot),
            Node::Turbine(n) => n.input_connectors(slot),
            Node::Reservoir(n) => n.input_connectors(slot),
            // Deliberately do not take a slot for Placeholder nodes so they can be used with any slot
            Node::Placeholder(n) => n.input_connectors(),
            Node::Abstraction(n) => n.input_connectors(slot),
        }
    }

    /// Get the output connectors for this node.
    ///
    /// The `slot` argument is used for nodes that have multiple output connectors. If the node
    /// does not have multiple output connectors, then a [`SchemaError`] is returned.
    ///
    /// The output connectors are returned as a vector of unresolved node names.
    ///
    pub fn output_connectors(&self, slot: Option<&NodeSlot>) -> Result<Vec<UnresolvedNode>, SchemaError> {
        match self {
            Node::Input(n) => n.output_connectors(slot),
            Node::Link(n) => n.output_connectors(slot),
            Node::Output(n) => n.output_connectors(slot),
            Node::Demand(n) => n.output_connectors(slot),
            Node::Storage(n) => n.output_connectors(slot),
            Node::Catchment(n) => n.output_connectors(slot),
            Node::RiverGauge(n) => n.output_connectors(slot),
            Node::LossLink(n) => n.output_connectors(slot),
            Node::River(n) => n.output_connectors(slot),
            Node::RiverSplitWithGauge(n) => n.output_connectors(slot),
            Node::WaterTreatmentWorks(n) => n.output_connectors(slot),
            Node::PiecewiseLink(n) => n.output_connectors(slot),
            Node::PiecewiseStorage(n) => n.output_connectors(slot),
            Node::Delay(n) => n.output_connectors(slot),
            Node::Turbine(n) => n.output_connectors(slot),
            Node::Reservoir(n) => n.output_connectors(slot),
            // Deliberately do not take a slot for Placeholder nodes so they can be used with any slot
            Node::Placeholder(n) => n.output_connectors(),
            Node::Abstraction(n) => n.output_connectors(slot),
        }
    }
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
    ) -> Result<(), SchemaError> {
        match self {
            Node::Input(n) => n.add_to_network(network, args),
            Node::Link(n) => n.add_to_network(network, args),
            Node::Output(n) => n.add_to_network(network, args),
            Node::Demand(n) => n.add_to_network(network, args),
            Node::Storage(n) => n.add_to_network(network, args),
            Node::Catchment(n) => n.add_to_model(network, args),
            Node::RiverGauge(n) => n.add_to_network(network, args),
            Node::LossLink(n) => n.add_to_network(network, args),
            Node::River(n) => n.add_to_network(network, args),
            Node::RiverSplitWithGauge(n) => n.add_to_network(network, args),
            Node::WaterTreatmentWorks(n) => n.add_to_network(network, args),
            Node::PiecewiseLink(n) => n.add_to_network(network, args),
            Node::PiecewiseStorage(n) => n.add_to_network(network, args),
            Node::Delay(n) => n.add_to_model(network, args),
            Node::Turbine(n) => n.add_to_network(network, args),
            Node::Reservoir(n) => n.add_to_network(network, args),
            Node::Placeholder(n) => n.add_to_network(),
            Node::Abstraction(n) => n.add_to_network(network, args),
        }
    }

    /// Get the nodes for flow constraints that this node has added to the network.
    ///
    /// This is used to determine which core nodes should be used when this node is used
    /// in a flow constraint. Depending on the node type, this may return multiple
    /// node indices, for example if node contains multiple internal components. The node
    /// indices may also be different depending on the `component` argument, which is used
    /// to determine which component of the node is used in the flow constraint.
    ///
    /// If the node is not allowed in flow constraints it should return [`SchemaError::NodeNotAllowedInFlowConstraint`].
    pub fn nodes_for_flow_constraints(
        &self,
        component: Option<NodeComponent>,
    ) -> Result<Vec<UnresolvedNode>, SchemaError> {
        match self {
            Node::Input(n) => n.nodes_for_flow_constraints(component),
            Node::Link(n) => n.nodes_for_flow_constraints(component),
            Node::Output(n) => n.nodes_for_flow_constraints(component),
            Node::Demand(n) => n.nodes_for_flow_constraints(component),
            Node::Storage(_) => Err(SchemaError::NodeNotAllowedInFlowConstraint),
            Node::Catchment(n) => n.nodes_for_flow_constraints(component),
            Node::RiverGauge(n) => n.nodes_for_flow_constraints(component),
            Node::LossLink(n) => n.nodes_for_flow_constraints(component),
            Node::River(n) => n.nodes_for_flow_constraints(component),
            Node::RiverSplitWithGauge(n) => n.nodes_for_flow_constraints(component),
            Node::WaterTreatmentWorks(n) => n.nodes_for_flow_constraints(component),
            Node::PiecewiseLink(n) => n.nodes_for_flow_constraints(component),
            Node::PiecewiseStorage(_) => Err(SchemaError::NodeNotAllowedInFlowConstraint),
            Node::Delay(n) => n.nodes_for_flow_constraints(component),
            Node::Turbine(n) => n.nodes_for_flow_constraints(component),
            Node::Reservoir(n) => n.nodes_for_flow_constraints(component),
            Node::Placeholder(n) => n.nodes_for_flow_constraints(),
            Node::Abstraction(n) => n.nodes_for_flow_constraints(component),
        }
    }

    /// Get the nodes for storage nodes for this node.
    ///
    /// This is used to determine which core nodes should be used when this node is used
    /// in an [`AggregatedStorageNode`].
    ///
    /// If the node is not allowed in storage constraints it should return [`SchemaError::NodeNotAllowedInStorageConstraint`].
    pub fn nodes_for_storage_constraints(&self) -> Result<Vec<UnresolvedNode>, SchemaError> {
        match self {
            Node::Input(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::Link(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::Output(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::Demand(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::Storage(n) => n.nodes_for_storage_constraints(),
            Node::Catchment(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::RiverGauge(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::LossLink(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::River(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::RiverSplitWithGauge(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::WaterTreatmentWorks(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::PiecewiseLink(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::PiecewiseStorage(n) => n.nodes_for_storage_constraints(),
            Node::Delay(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::Turbine(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
            Node::Reservoir(n) => n.node_indices_for_storage_constraints(),
            Node::Placeholder(n) => n.nodes_for_storage_constraints(),
            Node::Abstraction(_) => Err(SchemaError::NodeNotAllowedInStorageConstraint),
        }
    }

    /// Create a metric for the given attribute on this node.
    pub fn create_metric(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        attribute: Option<NodeAttribute>,
    ) -> Result<UnresolvedMetricF64, SchemaError> {
        match self {
            Node::Input(n) => n.create_metric(attribute),
            Node::Link(n) => n.create_metric(attribute),
            Node::Output(n) => n.create_metric(attribute),
            Node::Demand(n) => n.create_metric(network, attribute),
            Node::Storage(n) => n.create_metric(attribute),
            Node::Catchment(n) => n.create_metric(attribute),
            Node::RiverGauge(n) => n.create_metric(attribute),
            Node::LossLink(n) => n.create_metric(attribute),
            Node::River(n) => n.create_metric(attribute),
            Node::RiverSplitWithGauge(n) => n.create_metric(attribute),
            Node::WaterTreatmentWorks(n) => n.create_metric(attribute),
            Node::PiecewiseLink(n) => n.create_metric(attribute),
            Node::PiecewiseStorage(n) => n.create_metric(attribute),
            Node::Delay(n) => n.create_metric(attribute),
            Node::Turbine(n) => n.create_metric(attribute),
            Node::Reservoir(n) => n.create_metric(attribute),
            Node::Placeholder(n) => n.create_metric(),
            Node::Abstraction(n) => n.create_metric(attribute),
        }
    }
}

impl TryFromV1<NodeV1> for NodeOrVirtualNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: NodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        match v1 {
            NodeV1::Core(n) => {
                let nv2: Self = n.try_into_v2(parent_node, conversion_data)?;
                Ok(nv2)
            }
            NodeV1::Custom(n) => Err(Box::new(ComponentConversionError::Node {
                name: n.meta.name,
                attr: "".to_string(),
                error: ConversionError::CustomTypeNotSupported { ty: n.ty },
            })),
        }
    }
}

pub enum NodeOrVirtualNode {
    Node(Box<Node>),
    Virtual(Box<VirtualNode>),
}

#[cfg(feature = "core")]
impl NodeOrVirtualNode {
    pub fn add_to_model(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
    ) -> Result<(), SchemaError> {
        match self {
            NodeOrVirtualNode::Node(n) => n.add_to_network(network, args),
            NodeOrVirtualNode::Virtual(n) => n.add_to_network(network, args),
        }
    }
}

impl From<Node> for NodeOrVirtualNode {
    fn from(n: Node) -> Self {
        Self::Node(Box::new(n))
    }
}

impl From<VirtualNode> for NodeOrVirtualNode {
    fn from(n: VirtualNode) -> Self {
        Self::Virtual(Box::new(n))
    }
}

impl TryFromV1<Box<CoreNodeV1>> for NodeOrVirtualNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: Box<CoreNodeV1>,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let n = match *v1 {
            CoreNodeV1::Input(n) => Node::Input(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::Link(n) => Node::Link(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::Output(n) => Node::Output(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::Storage(n) => Node::Storage(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::Reservoir(n) => Node::Storage(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::Catchment(n) => Node::Catchment(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::RiverGauge(n) => Node::RiverGauge(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::LossLink(n) => Node::LossLink(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::River(n) => Node::River(n.try_into()?).into(),
            CoreNodeV1::RiverSplitWithGauge(n) => {
                Node::RiverSplitWithGauge(n.try_into_v2(parent_node, conversion_data)?).into()
            }
            CoreNodeV1::Aggregated(n) => VirtualNode::Aggregated(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::AggregatedStorage(n) => VirtualNode::AggregatedStorage(n.try_into()?).into(),
            CoreNodeV1::VirtualStorage(n) => {
                VirtualNode::VirtualStorage(n.try_into_v2(parent_node, conversion_data)?).into()
            }
            CoreNodeV1::AnnualVirtualStorage(n) => {
                VirtualNode::VirtualStorage(n.try_into_v2(parent_node, conversion_data)?).into()
            }
            CoreNodeV1::PiecewiseLink(n) => Node::PiecewiseLink(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::MultiSplitLink(n) => {
                return Err(Box::new(ComponentConversionError::Node {
                    name: n.meta.name,
                    attr: "".to_string(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "MultiSplitLink nodes cannot be converted; rebuild them from Link nodes with an Aggregated node to set the split factors.".to_string(),
                    },
                }));
            }
            CoreNodeV1::BreakLink(n) => Node::Link(n.try_into_v2(parent_node, conversion_data)?).into(),
            CoreNodeV1::Delay(n) => Node::Delay(n.try_into()?).into(),
            CoreNodeV1::RiverSplit(n) => {
                return Err(Box::new(ComponentConversionError::Node {
                    name: n.meta.name,
                    attr: "".to_string(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "RiverSplit nodes cannot be converted; consider a RiverSplitWithGauge node without an `mrf` instead.".to_string(),
                    },
                }));
            }
            CoreNodeV1::MonthlyVirtualStorage(n) => {
                VirtualNode::VirtualStorage(n.try_into_v2(parent_node, conversion_data)?).into()
            }
            CoreNodeV1::SeasonalVirtualStorage(n) => {
                VirtualNode::VirtualStorage(n.try_into_v2(parent_node, conversion_data)?).into()
            }
            CoreNodeV1::RollingVirtualStorage(n) => {
                VirtualNode::VirtualStorage(n.try_into_v2(parent_node, conversion_data)?).into()
            }
        };

        Ok(n)
    }
}

impl VisitMetrics for Node {
    fn visit_metrics<F: FnMut(&Metric)>(&self, visitor: &mut F) {
        match self {
            Node::Input(n) => n.visit_metrics(visitor),
            Node::Link(n) => n.visit_metrics(visitor),
            Node::Output(n) => n.visit_metrics(visitor),
            Node::Demand(n) => n.visit_metrics(visitor),
            Node::Storage(n) => n.visit_metrics(visitor),
            Node::Catchment(n) => n.visit_metrics(visitor),
            Node::RiverGauge(n) => n.visit_metrics(visitor),
            Node::LossLink(n) => n.visit_metrics(visitor),
            Node::River(n) => n.visit_metrics(visitor),
            Node::RiverSplitWithGauge(n) => n.visit_metrics(visitor),
            Node::WaterTreatmentWorks(n) => n.visit_metrics(visitor),
            Node::PiecewiseLink(n) => n.visit_metrics(visitor),
            Node::PiecewiseStorage(n) => n.visit_metrics(visitor),
            Node::Delay(n) => n.visit_metrics(visitor),
            Node::Turbine(n) => n.visit_metrics(visitor),
            Node::Reservoir(n) => n.visit_metrics(visitor),
            Node::Placeholder(n) => n.visit_metrics(visitor),
            Node::Abstraction(n) => n.visit_metrics(visitor),
        }
    }

    fn visit_metrics_mut<F: FnMut(&mut Metric)>(&mut self, visitor: &mut F) {
        match self {
            Node::Input(n) => n.visit_metrics_mut(visitor),
            Node::Link(n) => n.visit_metrics_mut(visitor),
            Node::Output(n) => n.visit_metrics_mut(visitor),
            Node::Demand(n) => n.visit_metrics_mut(visitor),
            Node::Storage(n) => n.visit_metrics_mut(visitor),
            Node::Catchment(n) => n.visit_metrics_mut(visitor),
            Node::RiverGauge(n) => n.visit_metrics_mut(visitor),
            Node::LossLink(n) => n.visit_metrics_mut(visitor),
            Node::River(n) => n.visit_metrics_mut(visitor),
            Node::RiverSplitWithGauge(n) => n.visit_metrics_mut(visitor),
            Node::WaterTreatmentWorks(n) => n.visit_metrics_mut(visitor),
            Node::PiecewiseLink(n) => n.visit_metrics_mut(visitor),
            Node::PiecewiseStorage(n) => n.visit_metrics_mut(visitor),
            Node::Delay(n) => n.visit_metrics_mut(visitor),
            Node::Turbine(n) => n.visit_metrics_mut(visitor),
            Node::Reservoir(n) => n.visit_metrics_mut(visitor),
            Node::Placeholder(n) => n.visit_metrics_mut(visitor),
            Node::Abstraction(n) => n.visit_metrics_mut(visitor),
        }
    }
}

impl VisitPaths for Node {
    fn visit_paths<F: FnMut(&Path)>(&self, visitor: &mut F) {
        match self {
            Node::Input(n) => n.visit_paths(visitor),
            Node::Link(n) => n.visit_paths(visitor),
            Node::Output(n) => n.visit_paths(visitor),
            Node::Demand(n) => n.visit_paths(visitor),
            Node::Storage(n) => n.visit_paths(visitor),
            Node::Catchment(n) => n.visit_paths(visitor),
            Node::RiverGauge(n) => n.visit_paths(visitor),
            Node::LossLink(n) => n.visit_paths(visitor),
            Node::River(n) => n.visit_paths(visitor),
            Node::RiverSplitWithGauge(n) => n.visit_paths(visitor),
            Node::WaterTreatmentWorks(n) => n.visit_paths(visitor),
            Node::PiecewiseLink(n) => n.visit_paths(visitor),
            Node::PiecewiseStorage(n) => n.visit_paths(visitor),
            Node::Delay(n) => n.visit_paths(visitor),
            Node::Turbine(n) => n.visit_paths(visitor),
            Node::Reservoir(n) => n.visit_paths(visitor),
            Node::Placeholder(n) => n.visit_paths(visitor),
            Node::Abstraction(n) => n.visit_paths(visitor),
        }
    }

    fn visit_paths_mut<F: FnMut(&mut PathBuf)>(&mut self, visitor: &mut F) {
        match self {
            Node::Input(n) => n.visit_paths_mut(visitor),
            Node::Link(n) => n.visit_paths_mut(visitor),
            Node::Output(n) => n.visit_paths_mut(visitor),
            Node::Demand(n) => n.visit_paths_mut(visitor),
            Node::Storage(n) => n.visit_paths_mut(visitor),
            Node::Catchment(n) => n.visit_paths_mut(visitor),
            Node::RiverGauge(n) => n.visit_paths_mut(visitor),
            Node::LossLink(n) => n.visit_paths_mut(visitor),
            Node::River(n) => n.visit_paths_mut(visitor),
            Node::RiverSplitWithGauge(n) => n.visit_paths_mut(visitor),
            Node::WaterTreatmentWorks(n) => n.visit_paths_mut(visitor),
            Node::PiecewiseLink(n) => n.visit_paths_mut(visitor),
            Node::PiecewiseStorage(n) => n.visit_paths_mut(visitor),
            Node::Delay(n) => n.visit_paths_mut(visitor),
            Node::Turbine(n) => n.visit_paths_mut(visitor),
            Node::Reservoir(n) => n.visit_paths_mut(visitor),
            Node::Placeholder(n) => n.visit_paths_mut(visitor),
            Node::Abstraction(n) => n.visit_paths_mut(visitor),
        }
    }
}

impl VisitReferences for Node {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        match self {
            Node::Input(n) => n.visit_references(visitor),
            Node::Link(n) => n.visit_references(visitor),
            Node::Output(n) => n.visit_references(visitor),
            Node::Demand(n) => n.visit_references(visitor),
            Node::Storage(n) => n.visit_references(visitor),
            Node::Catchment(n) => n.visit_references(visitor),
            Node::RiverGauge(n) => n.visit_references(visitor),
            Node::LossLink(n) => n.visit_references(visitor),
            Node::River(n) => n.visit_references(visitor),
            Node::RiverSplitWithGauge(n) => n.visit_references(visitor),
            Node::WaterTreatmentWorks(n) => n.visit_references(visitor),
            Node::PiecewiseLink(n) => n.visit_references(visitor),
            Node::PiecewiseStorage(n) => n.visit_references(visitor),
            Node::Delay(n) => n.visit_references(visitor),
            Node::Turbine(n) => n.visit_references(visitor),
            Node::Reservoir(n) => n.visit_references(visitor),
            Node::Placeholder(n) => n.visit_references(visitor),
            Node::Abstraction(n) => n.visit_references(visitor),
        }
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        match self {
            Node::Input(n) => n.visit_references_mut(visitor),
            Node::Link(n) => n.visit_references_mut(visitor),
            Node::Output(n) => n.visit_references_mut(visitor),
            Node::Demand(n) => n.visit_references_mut(visitor),
            Node::Storage(n) => n.visit_references_mut(visitor),
            Node::Catchment(n) => n.visit_references_mut(visitor),
            Node::RiverGauge(n) => n.visit_references_mut(visitor),
            Node::LossLink(n) => n.visit_references_mut(visitor),
            Node::River(n) => n.visit_references_mut(visitor),
            Node::RiverSplitWithGauge(n) => n.visit_references_mut(visitor),
            Node::WaterTreatmentWorks(n) => n.visit_references_mut(visitor),
            Node::PiecewiseLink(n) => n.visit_references_mut(visitor),
            Node::PiecewiseStorage(n) => n.visit_references_mut(visitor),
            Node::Delay(n) => n.visit_references_mut(visitor),
            Node::Turbine(n) => n.visit_references_mut(visitor),
            Node::Reservoir(n) => n.visit_references_mut(visitor),
            Node::Placeholder(n) => n.visit_references_mut(visitor),
            Node::Abstraction(n) => n.visit_references_mut(visitor),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::metric::Metric;
    use crate::nodes::{Node, NodeOrVirtualNode, NodeType};
    use crate::v1::{ConversionData, TryIntoV2};
    use pywr_v1_schema::nodes::Node as NodeV1;
    use std::fs;
    use std::path::PathBuf;
    use strum::IntoEnumIterator;

    /// [`Node::validate`] should pass every default node, refuse a node breaking each rule, and
    /// pass one where a rule could be too strict.
    #[test]
    fn test_validate_checks_each_rule() {
        use crate::validation::NodeProblem::*;
        use crate::validation::{InitialVolumeProblem, ParameterProblem};
        use serde_json::json;

        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            assert_eq!(node.validate(), Ok(()), "a default {node_type}");
        }

        let x = |value: f64| json!({ "type": "Literal", "value": value });
        let not_literal = json!({ "type": "Parameter", "name": "p" });
        let steps = |curves: Vec<serde_json::Value>| {
            json!(
                curves
                    .into_iter()
                    .map(|curve| json!({ "control_curve": curve }))
                    .collect::<Vec<_>>()
            )
        };

        let cases = [
            (
                NodeType::Reservoir,
                json!({ "rainfall": { "data": x(1.0) }, "evaporation": { "data": x(1.0) } }),
                vec![NoSurfaceArea("rainfall"), NoSurfaceArea("evaporation")],
            ),
            (
                NodeType::PiecewiseStorage,
                json!({ "steps": steps(vec![x(-0.1), x(1.5)]) }),
                vec![ControlCurveOutOfRange { step: 0 }, ControlCurveOutOfRange { step: 1 }],
            ),
            (
                NodeType::PiecewiseStorage,
                json!({ "steps": steps(vec![x(0.5), x(0.25)]) }),
                vec![ControlCurveDecreases { step: 1 }],
            ),
            // Equal curves make an empty store, and only neighbouring literals are compared.
            (
                NodeType::PiecewiseStorage,
                json!({ "steps": steps(vec![x(0.5), x(0.5), not_literal.clone(), x(0.25)]) }),
                vec![],
            ),
            (
                NodeType::RiverSplitWithGauge,
                json!({ "splits": [{ "factor": x(0.0) }, { "factor": x(1.0) }, { "factor": x(0.5) }] }),
                vec![SplitFactorOutOfRange { split: 0 }, SplitFactorOutOfRange { split: 1 }],
            ),
            // The river takes the rest, so the literal factors must leave it a share.
            (
                NodeType::RiverSplitWithGauge,
                json!({ "splits": [{ "factor": x(0.5) }, { "factor": not_literal.clone() }, { "factor": x(0.5) }] }),
                vec![SplitFactorsSumToOneOrMore],
            ),
            (
                NodeType::RiverSplitWithGauge,
                json!({ "splits": [{ "factor": x(0.5), "slot_name": "a" }, { "factor": x(0.25), "slot_name": "a" }] }),
                vec![DuplicateSlotName {
                    slot: "a".to_string(),
                    count: 2,
                }],
            ),
            (
                NodeType::LossLink,
                json!({ "loss_factor": { "type": "Gross", "factor": x(1.0) } }),
                vec![GrossLossFactorOutOfRange],
            ),
            // A zero adds no loss, and a net loss can exceed the flow.
            (
                NodeType::LossLink,
                json!({ "loss_factor": { "type": "Gross", "factor": x(0.0) } }),
                vec![],
            ),
            (
                NodeType::LossLink,
                json!({ "loss_factor": { "type": "Net", "factor": x(2.0) } }),
                vec![],
            ),
            (
                NodeType::River,
                json!({ "loss_factor": { "type": "Net", "factor": x(-0.1) } }),
                vec![NegativeNetLossFactor],
            ),
            // An unset `max_volume` is `f64::MAX`, which a proportion above 1 exceeds.
            (
                NodeType::Storage,
                json!({ "initial_volume": { "type": "Proportional", "proportion": 1.5 } }),
                vec![InitialVolume(InitialVolumeProblem::AboveMax)],
            ),
            (
                NodeType::Storage,
                json!({ "min_volume": x(10.0), "initial_volume": { "type": "Absolute", "volume": 5.0 } }),
                vec![InitialVolume(InitialVolumeProblem::BelowMin)],
            ),
            // A bound from a metric is not compared.
            (
                NodeType::Storage,
                json!({ "max_volume": not_literal, "initial_volume": { "type": "Absolute", "volume": 150.0 } }),
                vec![],
            ),
            (
                NodeType::PiecewiseStorage,
                json!({ "max_volume": x(100.0), "initial_volume": { "type": "Absolute", "volume": 150.0 } }),
                vec![InitialVolume(InitialVolumeProblem::AboveMax)],
            ),
            (
                NodeType::Reservoir,
                json!({ "max_volume": x(100.0), "initial_volume": { "type": "Absolute", "volume": 150.0 } }),
                vec![InitialVolume(InitialVolumeProblem::AboveMax)],
            ),
            // Its own problems come before its local parameters'.
            (
                NodeType::LossLink,
                json!({
                    "loss_factor": { "type": "Gross", "factor": x(1.0) },
                    "parameters": [{
                        "meta": { "name": "drawdown" },
                        "type": "UniformDrawdownProfile",
                        "reset_day": { "type": "Literal", "value": 30 },
                        "reset_month": { "type": "Literal", "value": 2 }
                    }]
                }),
                vec![
                    GrossLossFactorOutOfRange,
                    InvalidLocalParameter {
                        parameter: "drawdown".to_string(),
                        problem: ParameterProblem::NotADate { day: 30, month: 2 },
                    },
                ],
            ),
            (
                NodeType::Link,
                json!({
                    "parameters": [
                        { "meta": { "name": "x" }, "type": "Constant", "value": x(1.0) },
                        { "meta": { "name": "x" }, "type": "Constant", "value": x(2.0) }
                    ]
                }),
                vec![DuplicateLocalParameterName {
                    name: "x".to_string(),
                    count: 2,
                }],
            ),
        ];

        for (node_type, fields, problems) in cases {
            let mut data = serde_json::to_value(Node::from(node_type)).unwrap();
            for (field, value) in fields.as_object().unwrap() {
                data[field] = value.clone();
            }
            let node: Node = serde_json::from_value(data.clone()).unwrap();

            let expected = if problems.is_empty() { Ok(()) } else { Err(problems) };
            assert_eq!(node.validate(), expected, "{data}");
        }
    }

    /// [`Node::validate_reference`] should refuse an attribute the node does not have, and pass the
    /// default attribute and a placeholder.
    #[test]
    fn test_validate_reference_checks_each_rule() {
        use crate::nodes::NodeAttribute::{Outflow, Volume};
        use crate::validation::NodeReferenceProblem::*;

        let link = Node::from(NodeType::Link);
        let placeholder = Node::from(NodeType::Placeholder);

        let cases = [
            (&link, None, Ok(())),
            (&link, Some(Outflow), Ok(())),
            (
                &link,
                Some(Volume),
                Err(AttributeNotSupported {
                    attribute: Volume,
                    supported: link.attributes(),
                }),
            ),
            (&placeholder, Some(Volume), Ok(())),
        ];

        for (node, attribute, expected) in cases {
            assert_eq!(
                node.validate_reference(attribute),
                expected,
                "{} reading {attribute:?}",
                node.node_type()
            );
        }
    }

    /// [`Node::validate_edge_from`] and [`Node::validate_edge_to`] should refuse a node that
    /// cannot pass flow that way before checking its slot, and pass a slot the node has.
    #[test]
    fn test_validate_edge_ends_check_flow_then_slot() {
        use crate::nodes::NodeSlot::{Spill, Storage};
        use crate::validation::EdgeProblem::*;

        let node = |node_type: NodeType| {
            let mut node = Node::from(node_type);
            node.meta_mut().name = node_type.to_string();
            node
        };

        let from_cases = [
            (NodeType::Link, None, Ok(())),
            (NodeType::Reservoir, Some(Storage), Ok(())),
            (
                NodeType::Output,
                Some(Spill),
                Err(NoOutflow {
                    name: "Output".to_string(),
                    node_type: NodeType::Output,
                }),
            ),
            (
                NodeType::Link,
                Some(Spill),
                Err(UnknownFromSlot {
                    name: "Link".to_string(),
                    node_type: NodeType::Link,
                    slot: Spill,
                    valid: None,
                }),
            ),
        ];

        for (node_type, slot, expected) in from_cases {
            assert_eq!(
                node(node_type).validate_edge_from(slot.as_ref()),
                expected,
                "from {node_type} through {slot:?}"
            );
        }

        let to_cases = [
            (NodeType::Link, None, Ok(())),
            (NodeType::Placeholder, Some(Storage), Ok(())),
            (
                NodeType::Input,
                Some(Storage),
                Err(NoInflow {
                    name: "Input".to_string(),
                    node_type: NodeType::Input,
                }),
            ),
            (
                NodeType::Output,
                Some(Storage),
                Err(UnknownToSlot {
                    name: "Output".to_string(),
                    node_type: NodeType::Output,
                    slot: Storage,
                    valid: None,
                }),
            ),
        ];

        for (node_type, slot, expected) in to_cases {
            assert_eq!(
                node(node_type).validate_edge_to(slot.as_ref()),
                expected,
                "to {node_type} through {slot:?}"
            );
        }
    }

    /// Every [`NodeType`] should convert to the [`Node`] variant it discriminates.
    #[test]
    fn test_node_from_node_type() {
        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            assert_eq!(node.node_type(), node_type);
        }
    }

    /// Node payloads convert into other node payloads, preserving shared fields.
    #[test]
    fn test_node_payload_conversions() {
        let input = super::InputNode {
            meta: super::NodeMeta {
                name: "source".into(),
                ..Default::default()
            },
            max_flow: Some(Metric::Literal { value: 10.0 }),
            ..Default::default()
        };
        let output: super::OutputNode = input.into();
        assert_eq!(output.meta.name, "source");
        assert!(output.max_flow.is_some());

        let delay: super::DelayNode = output.into();
        assert_eq!(delay.meta.name, "source");
        match delay.delay {
            crate::parameters::ConstantValue::Literal { value } => {
                assert_eq!(value, crate::parameters::DEFAULT_DELAY)
            }
            _ => panic!("expected the default delay"),
        }

        let placeholder: super::PlaceholderNode = delay.into();
        assert_eq!(placeholder.meta.name, "source");
    }

    /// A field that is optional in one payload and required in the other moves when it has a value.
    #[test]
    fn test_node_payload_conversions_between_optional_and_required() {
        let input = super::InputNode {
            max_flow: Some(Metric::Literal { value: 10.0 }),
            ..Default::default()
        };
        let demand: super::DemandNode = input.into();
        assert!(matches!(demand.max_flow, Metric::Literal { value } if value == 10.0));

        let input: super::InputNode = demand.into();
        assert!(matches!(input.max_flow, Some(Metric::Literal { value }) if value == 10.0));

        // An unset optional field leaves the required field at its default.
        let demand: super::DemandNode = super::InputNode::default().into();
        assert!(matches!(demand.max_flow, Metric::Literal { value } if value == 0.0));
    }

    /// The storage fields of a reservoir move to and from a storage node.
    #[test]
    fn test_reservoir_storage_conversions() {
        let storage = super::StorageNode {
            meta: super::NodeMeta {
                name: "store".into(),
                ..Default::default()
            },
            max_volume: Some(Metric::Literal { value: 100.0 }),
            ..Default::default()
        };
        let reservoir: super::ReservoirNode = storage.into();
        assert_eq!(reservoir.meta.name, "store");
        assert!(matches!(reservoir.max_volume, Some(Metric::Literal { value }) if value == 100.0));

        let storage: super::StorageNode = reservoir.into();
        assert_eq!(storage.meta.name, "store");
        assert!(matches!(storage.max_volume, Some(Metric::Literal { value }) if value == 100.0));
    }

    #[test]
    fn test_node_into_type_all_pairs() {
        for source_type in NodeType::iter() {
            let mut source = Node::from(source_type);
            source.meta_mut().name = "source".to_string();

            for target_type in NodeType::iter() {
                let converted = source.clone().into_type(target_type);
                assert_eq!(converted.node_type(), target_type);
                assert_eq!(converted.name(), "source", "{source_type} -> {target_type}");
            }
        }
    }

    /// The mutable metadata accessor should reach the metadata of every node variant.
    #[test]
    fn test_node_meta_mut() {
        for node_type in NodeType::iter() {
            let mut node: Node = node_type.into();
            node.meta_mut().name = "renamed".to_string();
            assert_eq!(node.name(), "renamed");
        }
    }

    /// A node should not list the same attribute twice.
    #[test]
    fn test_attributes_are_unique() {
        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            let attributes = node.attributes();

            for (i, attribute) in attributes.iter().enumerate() {
                assert!(
                    !attributes[i + 1..].contains(attribute),
                    "{node_type} lists the attribute {attribute} more than once"
                );
            }
        }
    }

    /// The attributes a node lists should be exactly those its build accepts.
    ///
    /// This pins the schema-only list to [`Node::create_metric`], which is where an unsupported
    /// attribute is refused, so that the two cannot drift apart.
    #[cfg(feature = "core")]
    #[test]
    fn test_attributes_match_create_metric() {
        use crate::SchemaError;
        use crate::nodes::NodeAttribute;
        use pywr_core::network::NetworkBuilder;

        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            let attributes = node.attributes();

            for attribute in NodeAttribute::iter() {
                let mut builder = NetworkBuilder::default();
                let result = node.create_metric(&mut builder, Some(attribute));

                if attributes.contains(&attribute) {
                    assert!(
                        !matches!(result, Err(SchemaError::NodeAttributeNotSupported { .. })),
                        "{node_type} lists the attribute {attribute} but refuses it in a metric"
                    );
                } else {
                    assert!(
                        result.is_err(),
                        "{node_type} does not list the attribute {attribute} but accepts it in a metric"
                    );
                }
            }
        }
    }

    /// A node's default component, where it has one, should be among its components.
    #[test]
    fn test_default_component_is_a_component() {
        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            let components = node.components();

            match node.default_component() {
                Some(default) => assert!(
                    components.contains(&default),
                    "{node_type}'s default component {default} is not in its components"
                ),
                None => assert!(
                    components.is_empty(),
                    "{node_type} has components but no default component"
                ),
            }
        }
    }

    /// A node should not list the same component twice.
    #[test]
    fn test_components_are_unique() {
        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            let components = node.components();

            for (i, component) in components.iter().enumerate() {
                assert!(
                    !components[i + 1..].contains(component),
                    "{node_type} lists the component {component} more than once"
                );
            }
        }
    }

    /// The components a node lists should be exactly those its build accepts.
    ///
    /// This pins the schema-only list to [`Node::nodes_for_flow_constraints`], which is
    /// where an unsupported component is refused, so that the two cannot drift apart.
    #[cfg(feature = "core")]
    #[test]
    fn test_components_match_flow_constraints() {
        use crate::nodes::NodeComponent;

        for node_type in NodeType::iter() {
            let node: Node = node_type.into();
            let components = node.components();

            for component in NodeComponent::iter() {
                let result = node.nodes_for_flow_constraints(Some(component));

                if components.contains(&component) {
                    assert!(
                        result.is_ok(),
                        "{node_type} lists the component {component} but refuses it in a flow constraint"
                    );
                } else {
                    assert!(
                        result.is_err(),
                        "{node_type} does not list the component {component} but accepts it in a flow constraint"
                    );
                }
            }
        }
    }

    /// [`Node::is_storage`] should agree with [`Node::nodes_for_storage_constraints`], so that the
    /// two cannot drift apart.
    #[cfg(feature = "core")]
    #[test]
    fn test_is_storage_matches_storage_constraints() {
        for node_type in NodeType::iter() {
            let node: Node = node_type.into();

            assert_eq!(
                node.is_storage(),
                node.nodes_for_storage_constraints().is_ok(),
                "{node_type} is_storage disagrees with its build"
            );
        }
    }

    #[test]
    fn test_ts_inline() {
        let node_data = r#"
        {
            "name": "catchment1",
            "type": "Input",
            "max_flow": {
                "type": "dataframe",
                "url" : "time-series1.csv",
                "parse_dates": true,
                "dayfirst": true,
                "index_col": 0,
                "column": "Data"
            }
        }
        "#;

        let v1_node: NodeV1 = serde_json::from_str(node_data).unwrap();

        let mut conversion_data = ConversionData::default();

        let node_ts: NodeOrVirtualNode = v1_node.try_into_v2(None, &mut conversion_data).unwrap();

        let node_ts = match node_ts {
            NodeOrVirtualNode::Node(n) => n,
            _ => panic!("Expected Node"),
        };

        let input_node = match *node_ts {
            Node::Input(n) => n,
            _ => panic!("Expected InputNode"),
        };

        let expected_name = String::from("catchment1-p0");

        match input_node.max_flow {
            Some(Metric::TimeSeries(ts)) => {
                assert_eq!(ts.name(), &expected_name)
            }
            _ => panic!("Expected TimeSeries"),
        };

        assert_eq!(conversion_data.time_series.len(), 1);
        assert_eq!(conversion_data.time_series[0].name(), &expected_name);
    }

    #[test]
    fn test_ts_inline_nested() {
        let node_data = r#"
        {
            "name": "catchment1",
            "type": "Input",
            "max_flow": {
                "type": "aggregated",
                "agg_func": "product",
                "parameters": [
                    {
                        "type": "constant",
                        "value": 0.9
                    },
                    {
                        "type": "dataframe",
                        "url" : "time-series1.csv",
                        "parse_dates": true,
                        "dayfirst": true,
                        "index_col": 0,
                        "column": "Data"
                    },
                    {
                        "type": "constant",
                        "value": 0.9
                    },
                    {
                        "type": "dataframe",
                        "url" : "time-series2.csv",
                        "parse_dates": true,
                        "dayfirst": true,
                        "index_col": 0,
                        "column": "Data"
                    }
                ]
            }
        }
        "#;

        let v1_node: NodeV1 = serde_json::from_str(node_data).unwrap();

        let mut conversion_data = ConversionData::default();
        let node_ts: NodeOrVirtualNode = v1_node.try_into_v2(None, &mut conversion_data).unwrap();

        let node_ts = match node_ts {
            NodeOrVirtualNode::Node(n) => n,
            _ => panic!("Expected Node"),
        };

        let input_node = match *node_ts {
            Node::Input(n) => n,
            _ => panic!("Expected InputNode"),
        };

        let expected_name1 = "catchment1-p2";
        let expected_name2 = "catchment1-p4";

        match input_node.max_flow {
            Some(Metric::Parameter(parameter_ref)) => assert_eq!(&parameter_ref.name, "catchment1-p0"),
            _ => panic!("Expected TimeSeries"),
        };

        assert_eq!(conversion_data.parameters.len(), 3);

        assert_eq!(conversion_data.time_series.len(), 2);
        assert_eq!(conversion_data.time_series[0].name(), expected_name1);
        assert_eq!(conversion_data.time_series[1].name(), expected_name2);
    }

    #[test]
    fn test_doc_examples() {
        let mut doc_examples = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        doc_examples.push("src/nodes/doc_examples");

        for entry in fs::read_dir(doc_examples).unwrap() {
            let p = entry.unwrap().path();
            if p.is_file() {
                let data = fs::read_to_string(&p).unwrap_or_else(|_| panic!("Failed to read file: {p:?}",));

                let value: serde_json::Value =
                    serde_json::from_str(&data).unwrap_or_else(|_| panic!("Failed to deserialize: {p:?}",));

                match value {
                    serde_json::Value::Object(_) => {
                        let _ = serde_json::from_value::<Node>(value)
                            .unwrap_or_else(|_| panic!("Failed to deserialize: {p:?}",));
                    }
                    serde_json::Value::Array(_) => {
                        let _ = serde_json::from_value::<Vec<Node>>(value)
                            .unwrap_or_else(|_| panic!("Failed to deserialize: {p:?}",));
                    }
                    _ => panic!("Expected JSON object or array: {p:?}",),
                }
            }
        }
    }
}
