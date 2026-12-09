use crate::metric::Metric;
use crate::nodes::NodeMeta;
use crate::parameters::{HydropowerTargetParameter, Parameter};
#[cfg(feature = "core")]
use crate::{
    error::SchemaError,
    network::LoadArgs,
    nodes::{NodeAttribute, NodeComponent, NodeSlot},
};
use crate::{node_attribute_subset_enum, node_component_subset_enum};
#[cfg(feature = "core")]
use pywr_core::{
    metric::UnresolvedMetricF64,
    node::UnresolvedNode,
    parameters::{HydropowerTargetData, ParameterName},
};
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use schemars::JsonSchema;
use strum_macros::EnumIter;

#[derive(
    serde::Deserialize, serde::Serialize, Clone, Debug, strum_macros::Display, JsonSchema, PywrVisitAll, EnumIter,
)]
pub enum TargetType {
    // set flow derived from the hydropower target as a max_flow
    MaxFlow,
    // set flow derived from the hydropower target as a min_flow
    MinFlow,
    // set flow derived from the hydropower target as min_flow and max_flow (like a catchment)
    Both,
}

// This macro generates a subset enum for the `TurbineNode` attributes.
// It allows for easy conversion between the enum and the `NodeAttribute` type.
node_attribute_subset_enum! {
    pub enum TurbineNodeAttribute {
        Inflow,
        Outflow,
        Power,
        /// The cost per unit of flow, including the costs of any virtual storage nodes.
        Cost,
    }
}

node_component_subset_enum! {
    pub enum TurbineNodeComponent {
        Inflow,
        Outflow,
    }
}

/// This turbine node can be used to set a flow constraint based on a hydropower production target.
/// The turbine elevation, minimum head and efficiency can also be configured.
///
/// # Available attributes and components
///
/// The enums [`TurbineNodeAttribute`] and [`TurbineNodeComponent`] define the available
/// attributes and components for this node.
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct TurbineNode {
    pub meta: NodeMeta,
    /// Optional local parameters.
    pub parameters: Option<Vec<Parameter>>,
    /// The cost per unit of flow through the turbine. Leave it unset for a cost of 0.
    pub cost: Option<Metric>,
    /// Hydropower production target. If set the node's max flow is limited to the flow
    /// calculated using the hydropower equation. If omitted no flow restriction is set.
    /// Units should be in units of energy per day.
    pub target: Option<Metric>,
    /// Which flow constraint the flow calculated from `target` sets: `"MaxFlow"`, `"MinFlow"`, or
    /// `"Both"`, which sets the flow exactly. Leave it unset for `"MaxFlow"`.
    pub target_type: Option<TargetType>,
    /// The elevation of water entering the turbine. The difference of this value with the
    /// `turbine_elevation` gives the working head of the turbine. It can be a constant, a value
    /// from a table, or the value of a parameter, such as a reservoir's level. Leave it unset to
    /// take `turbine_elevation` as the working head.
    pub water_elevation: Option<Metric>,
    /// The elevation of the turbine. The difference between the `water_elevation` and this value
    /// gives the working head of the turbine. Default to `0.0`.
    pub turbine_elevation: f64,
    /// The minimum head for flow to occur. If the working head is less than this value, zero flow
    /// is returned. Default to `0.0`.
    pub min_head: f64,
    /// The efficiency of the turbine. Default to `1.0`.
    pub efficiency: f64,
    /// The density of water. Default to `1000.0`.
    pub water_density: f64,
    /// A factor used to transform the units of flow to be compatible with the hydropower equation.
    /// This should convert flow to units of m<sup>3</sup> day<sup>-1</sup>. Default to `1.0`.
    pub flow_unit_conversion: f64,
    /// A factor used to transform the units of total energy. Defaults to 1e<sup>-6</sup> to
    /// return `MJ`.
    pub energy_unit_conversion: f64,
}

impl Default for TurbineNode {
    fn default() -> Self {
        Self {
            meta: Default::default(),
            parameters: None,
            cost: None,
            target: None,
            target_type: Some(Self::DEFAULT_TARGET_TYPE),
            water_elevation: None,
            turbine_elevation: HydropowerTargetParameter::DEFAULT_TURBINE_ELEVATION,
            min_head: HydropowerTargetParameter::DEFAULT_MIN_HEAD,
            efficiency: HydropowerTargetParameter::DEFAULT_EFFICIENCY,
            water_density: HydropowerTargetParameter::DEFAULT_WATER_DENSITY,
            flow_unit_conversion: HydropowerTargetParameter::DEFAULT_FLOW_UNIT_CONVERSION,
            energy_unit_conversion: HydropowerTargetParameter::DEFAULT_ENERGY_UNIT_CONVERSION,
        }
    }
}

impl TurbineNode {
    const DEFAULT_ATTRIBUTE: TurbineNodeAttribute = TurbineNodeAttribute::Outflow;
    const DEFAULT_COMPONENT: TurbineNodeComponent = TurbineNodeComponent::Outflow;
    pub const DEFAULT_TARGET_TYPE: TargetType = TargetType::MaxFlow;

    pub fn default_attribute(&self) -> TurbineNodeAttribute {
        Self::DEFAULT_ATTRIBUTE
    }

    pub fn default_component(&self) -> TurbineNodeComponent {
        Self::DEFAULT_COMPONENT
    }
}

#[cfg(feature = "core")]
impl TurbineNode {
    /// The pywr-core link node this node adds.
    fn core_node(&self) -> UnresolvedNode {
        UnresolvedNode::new(&self.meta.name, "link")
    }

    pub fn input_connectors(&self, slot: Option<&NodeSlot>) -> Result<Vec<UnresolvedNode>, SchemaError> {
        if let Some(slot) = slot {
            Err(SchemaError::InputNodeSlotNotSupported { slot: slot.clone() })
        } else {
            Ok(vec![self.core_node()])
        }
    }
    pub fn output_connectors(&self, slot: Option<&NodeSlot>) -> Result<Vec<UnresolvedNode>, SchemaError> {
        if let Some(slot) = slot {
            Err(SchemaError::OutputNodeSlotNotSupported { slot: slot.clone() })
        } else {
            Ok(vec![self.core_node()])
        }
    }
    pub fn nodes_for_flow_constraints(
        &self,
        component: Option<NodeComponent>,
    ) -> Result<Vec<UnresolvedNode>, SchemaError> {
        // Use the default component if none is specified
        let component = match component {
            Some(c) => c.try_into()?,
            None => Self::DEFAULT_COMPONENT,
        };
        let name = match component {
            TurbineNodeComponent::Inflow | TurbineNodeComponent::Outflow => self.core_node(),
        };

        Ok(vec![name])
    }
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
    ) -> Result<(), SchemaError> {
        let mut link_node = pywr_core::node::NodeBuilder::link(self.core_node());

        if let Some(cost) = &self.cost {
            let value = cost.load(network, args, Some(&self.meta.name))?;
            link_node.cost(value);
        }

        let name = ParameterName::new("power", Some(self.meta.name.as_str()));
        let target_value = self
            .target
            .as_ref()
            .map(|target| target.load(network, args, Some(&self.meta.name)))
            .transpose()?;

        let water_elevation = self
            .water_elevation
            .as_ref()
            .map(|t| t.load(network, args, Some(&self.meta.name)))
            .transpose()?;

        let inflow_metric = UnresolvedMetricF64::NodeInFlow(self.core_node());

        let turbine_data = HydropowerTargetData {
            actual_flow: Some(inflow_metric),
            target: target_value,
            water_elevation,
            elevation: self.turbine_elevation,
            min_head: self.min_head,
            max_flow: None,
            min_flow: None,
            efficiency: self.efficiency,
            water_density: self.water_density,
            flow_unit_conversion: self.flow_unit_conversion,
            energy_unit_conversion: self.energy_unit_conversion,
        };

        let p = pywr_core::parameters::HydropowerTargetParameterBuilder::new(name.clone(), turbine_data);
        network.parameters().f64(Box::new(p));

        // Only set flow constraints if a target is defined
        if self.target.is_some() {
            let metric = UnresolvedMetricF64::new_parameter_before(name);

            match self.target_type.clone().unwrap_or(Self::DEFAULT_TARGET_TYPE) {
                TargetType::MaxFlow => {
                    link_node.max_flow(metric);
                }
                TargetType::MinFlow => {
                    link_node.min_flow(metric);
                }
                TargetType::Both => {
                    link_node.min_flow(metric.clone());
                    link_node.max_flow(metric);
                }
            }
        }

        network.node(link_node);

        Ok(())
    }

    pub fn create_metric(&self, attribute: Option<NodeAttribute>) -> Result<UnresolvedMetricF64, SchemaError> {
        // Use the default attribute if none is specified
        let attr = match attribute {
            Some(attr) => attr.try_into()?,
            None => Self::DEFAULT_ATTRIBUTE,
        };

        let name = self.core_node();

        let metric = match attr {
            TurbineNodeAttribute::Outflow => UnresolvedMetricF64::NodeOutFlow(name),
            TurbineNodeAttribute::Inflow => UnresolvedMetricF64::NodeInFlow(name),
            TurbineNodeAttribute::Cost => UnresolvedMetricF64::NodeCost(name),
            TurbineNodeAttribute::Power => {
                // Retrieve the parameter created for the hydropower calculation
                let name = ParameterName::new("power", Some(self.meta.name.as_str()));
                UnresolvedMetricF64::new_parameter_after(name)
            }
        };

        Ok(metric)
    }
}
