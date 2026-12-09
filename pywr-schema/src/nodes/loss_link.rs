use crate::error::ComponentConversionError;
use crate::metric::Metric;
use crate::nodes::NodeMeta;
use crate::parameters::Parameter;
use crate::v1::{ConversionData, TryFromV1, try_convert_node_attr, try_convert_node_meta};
use crate::validation::NodeProblem;
#[cfg(feature = "core")]
use crate::{
    error::SchemaError,
    network::LoadArgs,
    nodes::{NodeAttribute, NodeComponent, NodeSlot, attributes::field_not_set},
};
use crate::{mermaid, node_attribute_subset_enum, node_component_subset_enum};
#[cfg(feature = "core")]
use pywr_core::{
    aggregated_node::{ProportionalFactorsBuilder, RatioFactorsBuilder, RelationshipBuilder},
    metric::UnresolvedMetricF64,
    node::UnresolvedNode,
};
use pywr_schema_macros::PywrVisitAll;
use pywr_schema_macros::skip_serializing_none;
use pywr_v1_schema::nodes::LossLinkNode as LossLinkNodeV1;
use schemars::JsonSchema;
use strum::IntoEnumIterator;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

/// The type of loss factor applied.
///
/// Gross losses are typically applied as a proportion of the total flow into a node, whereas
/// net losses are applied as a proportion of the net flow. Please see the documentation for
/// specific nodes (e.g. [`LossLinkNode`]) to understand how the loss factor is applied.
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, JsonSchema, PywrVisitAll, Display, EnumDiscriminants)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(LossFactorType))]
pub enum LossFactor {
    Gross { factor: Metric },
    Net { factor: Metric },
}

impl LossFactor {
    /// Check that a literal factor is one core's proportion or ratio accepts. A zero adds no
    /// loss, so it is allowed.
    pub fn validate(&self) -> Result<(), Vec<NodeProblem>> {
        match self {
            Self::Gross {
                factor: Metric::Literal { value },
            } if *value < 0.0 || *value >= 1.0 => Err(vec![NodeProblem::GrossLossFactorOutOfRange]),
            Self::Net {
                factor: Metric::Literal { value },
            } if *value < 0.0 => Err(vec![NodeProblem::NegativeNetLossFactor]),
            _ => Ok(()),
        }
    }
}

#[cfg(feature = "core")]
impl LossFactor {
    /// Load the loss factor and return a corresponding [`RelationshipBuilder`] if the loss factor is
    /// not a constant zero. If a zero is loaded, then `None` is returned.
    pub fn load(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<Option<Box<dyn RelationshipBuilder>>, SchemaError> {
        match self {
            LossFactor::Gross { factor } => {
                let lf = factor.load(network, args, parent)?;
                // Handle the case where we are given a zero loss factor
                // The aggregated node does not support zero loss factors so filter them here.
                if lf.is_constant_zero() {
                    return Ok(None);
                }
                // Gross losses are configured as a proportion of the net flow
                let mut builder = ProportionalFactorsBuilder::default();
                builder.factor(lf);

                Ok(Some(Box::new(builder)))
            }
            LossFactor::Net { factor } => {
                let lf = factor.load(network, args, parent)?;
                // Handle the case where we are given a zero loss factor
                // The aggregated node does not support zero loss factors so filter them here.
                if lf.is_constant_zero() {
                    return Ok(None);
                }
                // Net losses are configured as a ratio of the net flow
                let mut builder = RatioFactorsBuilder::default();
                builder.factor(1.0.into());
                builder.factor(lf);
                Ok(Some(Box::new(builder)))
            }
        }
    }
}

// This macro generates a subset enum for the `LossLinkNode` attributes.
// It allows for easy conversion between the enum and the `NodeAttribute` type.
node_attribute_subset_enum! {
    pub enum LossLinkNodeAttribute {
        Inflow,
        Outflow,
        Loss,
        /// The value of the `max_net_flow` metric. Requires `max_net_flow` to be defined.
        MaxFlow,
        /// The value of the `min_net_flow` metric. Defaults to 0 if `min_net_flow` is not defined.
        MinFlow,
        /// The cost per unit of net flow, including the costs of any virtual storage nodes.
        Cost,
    }
}

node_component_subset_enum! {
    pub enum LossLinkNodeComponent {
        Inflow,
        Outflow,
        Loss,
    }
}

/// This is used to represent a link with losses.
///
/// The loss is applied using `loss_factor`, which can be applied to either the gross flow
/// (`"Gross"`) or the net flow (`"Net"`). If no loss factor is defined the output node "O" and
/// the associated aggregated node are not created.
///
/// The default output metric for this node is the net flow.
///
#[doc = mermaid!("doc_diagrams/loss-link.mmd")]
///
/// # Available attributes and components
///
/// The enums [`LossLinkNodeAttribute`] and [`LossLinkNodeComponent`] define the available
/// attributes and components for this node. The loss factor is defined by [`LossFactor`].
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Clone, Default, Debug, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct LossLinkNode {
    pub meta: NodeMeta,
    /// Optional local parameters.
    pub parameters: Option<Vec<Parameter>>,
    /// The loss, as a `"Gross"` factor, the proportion of the flow into the node that is lost, or
    /// a `"Net"` factor, the loss as a proportion of the flow leaving the node. Leave it unset for
    /// no loss.
    pub loss_factor: Option<LossFactor>,
    /// The minimum net flow, the flow leaving the node after the loss. Leave it unset for a
    /// minimum of 0.
    pub min_net_flow: Option<Metric>,
    /// The maximum net flow, the flow leaving the node after the loss. Leave it unset for no
    /// limit.
    pub max_net_flow: Option<Metric>,
    /// The cost per unit of net flow, the flow leaving the node after the loss. Leave it unset for
    /// a cost of 0.
    pub net_cost: Option<Metric>,
}

impl LossLinkNode {
    const DEFAULT_ATTRIBUTE: LossLinkNodeAttribute = LossLinkNodeAttribute::Outflow;
    const DEFAULT_COMPONENT: LossLinkNodeComponent = LossLinkNodeComponent::Outflow;

    pub fn default_attribute(&self) -> LossLinkNodeAttribute {
        Self::DEFAULT_ATTRIBUTE
    }

    pub fn default_component(&self) -> LossLinkNodeComponent {
        Self::DEFAULT_COMPONENT
    }

    /// The attributes this node has; `MaxFlow` requires `max_net_flow` to be set.
    pub fn available_attributes(&self) -> Vec<LossLinkNodeAttribute> {
        LossLinkNodeAttribute::iter()
            .filter(|attr| !matches!(attr, LossLinkNodeAttribute::MaxFlow) || self.max_net_flow.is_some())
            .collect()
    }

    pub(crate) fn built_components(&self) -> impl Iterator<Item = LossLinkNodeComponent> + '_ {
        LossLinkNodeComponent::iter().filter(|component| match component {
            LossLinkNodeComponent::Inflow | LossLinkNodeComponent::Outflow => true,
            LossLinkNodeComponent::Loss => self.loss_factor.is_some(),
        })
    }
}

#[cfg(feature = "core")]
impl LossLinkNode {
    fn loss_sub_name(&self) -> UnresolvedNode {
        UnresolvedNode::new(&self.meta.name, "loss")
    }

    fn net_sub_name(&self) -> UnresolvedNode {
        UnresolvedNode::new(&self.meta.name, "net")
    }

    pub fn input_connectors(&self, slot: Option<&NodeSlot>) -> Result<Vec<UnresolvedNode>, SchemaError> {
        if let Some(slot) = slot {
            Err(SchemaError::InputNodeSlotNotSupported { slot: slot.clone() })
        } else {
            // Gross inflow always goes to the net node ...
            let mut input_connectors = vec![self.net_sub_name()];

            // ... but only to the loss node if a loss is defined
            if self.loss_factor.is_some() {
                input_connectors.push(self.loss_sub_name());
            }

            Ok(input_connectors)
        }
    }

    pub fn output_connectors(&self, slot: Option<&NodeSlot>) -> Result<Vec<UnresolvedNode>, SchemaError> {
        if let Some(slot) = slot {
            Err(SchemaError::OutputNodeSlotNotSupported { slot: slot.clone() })
        } else {
            // Only net goes to the downstream.
            Ok(vec![self.net_sub_name()])
        }
    }
    fn agg_sub_name(&self) -> UnresolvedNode {
        UnresolvedNode::new(&self.meta.name, "agg")
    }

    pub fn nodes_for_flow_constraints(
        &self,
        component: Option<NodeComponent>,
    ) -> Result<Vec<UnresolvedNode>, SchemaError> {
        // Use the default attribute if none is specified
        let component = match component {
            Some(c) => c.try_into()?,
            None => Self::DEFAULT_COMPONENT,
        };

        let nodes = match component {
            LossLinkNodeComponent::Inflow => {
                // If the loss node is defined, we need to return both the net and loss nodes
                if self.loss_factor.is_some() {
                    vec![self.net_sub_name(), self.loss_sub_name()]
                } else {
                    vec![self.net_sub_name()]
                }
            }
            LossLinkNodeComponent::Outflow => {
                vec![self.net_sub_name()]
            }
            LossLinkNodeComponent::Loss => {
                if self.loss_factor.is_some() {
                    vec![self.loss_sub_name()]
                } else {
                    vec![]
                }
            }
        };

        Ok(nodes)
    }
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
    ) -> Result<(), SchemaError> {
        let mut net_node = pywr_core::node::NodeBuilder::link(self.net_sub_name());
        // The loss goes to an output node. Making it a link, so a network could use the loss,
        // would need a slot for it in the node's connections.

        if let Some(cost) = &self.net_cost {
            let value = cost.load(network, args, Some(&self.meta.name))?;
            net_node.cost(value);
        }

        if let Some(max_flow) = &self.max_net_flow {
            let value = max_flow.load(network, args, Some(&self.meta.name))?;
            net_node.max_flow(value);
        }

        if let Some(min_flow) = &self.min_net_flow {
            let value = min_flow.load(network, args, Some(&self.meta.name))?;
            net_node.min_flow(value);
        }

        if let Some(loss_factor) = &self.loss_factor {
            let mut loss_node = pywr_core::node::NodeBuilder::output(self.loss_sub_name());
            // This aggregated node will contain the factors to enforce the loss
            let mut agg_node = pywr_core::AggregatedNodeBuilder::new(self.agg_sub_name());

            agg_node.nodes(vec![net_node.name().clone()]);
            agg_node.nodes(vec![loss_node.name().clone()]);

            let factors = loss_factor.load(network, args, Some(&self.meta.name))?;

            if let Some(factors) = factors {
                agg_node.relationship(factors);
            } else {
                // Loaded a constant zero factor; ensure that the loss node has zero flow
                loss_node.max_flow(0.0.into());
            }

            network.agg_node(agg_node);
            network.node(loss_node);
        }
        network.node(net_node);

        Ok(())
    }

    pub fn create_metric(&self, attribute: Option<NodeAttribute>) -> Result<UnresolvedMetricF64, SchemaError> {
        // Use the default attribute if none is specified
        let attr = match attribute {
            Some(attr) => attr.try_into()?,
            None => Self::DEFAULT_ATTRIBUTE,
        };

        let metric = match attr {
            LossLinkNodeAttribute::Inflow => {
                if self.loss_factor.is_some() {
                    let nodes = vec![self.net_sub_name(), self.loss_sub_name()];
                    UnresolvedMetricF64::MultiNodeInFlow {
                        nodes,
                        name: self.meta.name.to_string(),
                    }
                } else {
                    // No loss node defined, so just use the net node
                    UnresolvedMetricF64::NodeInFlow(self.net_sub_name())
                }
            }
            LossLinkNodeAttribute::Outflow => UnresolvedMetricF64::NodeOutFlow(self.net_sub_name()),
            LossLinkNodeAttribute::Loss => {
                if self.loss_factor.is_some() {
                    UnresolvedMetricF64::NodeInFlow(self.loss_sub_name())
                } else {
                    0.0.into()
                }
            }
            LossLinkNodeAttribute::MaxFlow => {
                if self.max_net_flow.is_none() {
                    return Err(field_not_set(attr, &self.meta.name, "max_net_flow"));
                }
                UnresolvedMetricF64::NodeMaxFlow(self.net_sub_name())
            }
            LossLinkNodeAttribute::MinFlow => UnresolvedMetricF64::NodeMinFlow(self.net_sub_name()),
            LossLinkNodeAttribute::Cost => UnresolvedMetricF64::NodeCost(self.net_sub_name()),
        };

        Ok(metric)
    }
}

impl TryFromV1<LossLinkNodeV1> for LossLinkNode {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: LossLinkNodeV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NodeMeta = try_convert_node_meta(v1.meta)?;

        let loss_factor: Option<Metric> =
            try_convert_node_attr(&meta.name, "loss_factor", v1.loss_factor, parent_node, conversion_data)?;
        let loss_factor = loss_factor.map(|factor| LossFactor::Net { factor });

        let net_cost = try_convert_node_attr(&meta.name, "cost", v1.cost, parent_node, conversion_data)?;
        let max_net_flow = try_convert_node_attr(&meta.name, "max_flow", v1.max_flow, parent_node, conversion_data)?;
        let min_net_flow = try_convert_node_attr(&meta.name, "min_flow", v1.min_flow, parent_node, conversion_data)?;

        let n = Self {
            meta,
            parameters: None,
            loss_factor,
            min_net_flow,
            max_net_flow,
            net_cost,
        };
        Ok(n)
    }
}
