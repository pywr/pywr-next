#[cfg(feature = "core")]
use crate::SchemaError;
use crate::error::ComponentConversionError;
use crate::meta::NamedMeta;
use crate::metric::Metric;
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::ConversionData;
use crate::v1::{TryFromV1, TryIntoV2, try_convert_parameter_attr};
use crate::validation::ParameterProblem;
#[cfg(feature = "core")]
use pywr_core::parameters::{HydropowerTargetData, ParameterName};
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use pywr_v1_schema::parameters::HydropowerTargetParameter as HydropowerTargetParameterV1;
use schemars::JsonSchema;

/// A parameter that returns flow from a hydropower generation target.
///
/// This parameter calculates the flow required to generate a given hydropower production target `P`. It
/// is intended to be used on a node representing a turbine where a particular production target
/// is required at each time-step. The parameter uses the following (hydropower) equation to calculate
/// the flow `q` required to produce `P`:
///
/// q = P / ( C<sub>E</sub> * ρ * g * H * δ * C<sub>F</sub>)
///
/// where:
///  - `q` is the flow needed to achieve `P`.
///  - `P` is the desired hydropower production target.
///  - C<sub>E</sub> is a coefficient to convert the energy unit.
///  - `ρ` is the water density.
///  - `g` is the gravitational acceleration (9.81 m s<sup>-2</sup>).
///  - `H` is the turbine head. If `water_elevation` is given, then the head is the difference between `water_elevation`
///    and `turbine_elevation`. If `water_elevation` is not provided, then the head is simply `turbine_elevation`.
///  - `δ` is the turbine efficiency.
///  - C<sub>E</sub> is a coefficient to convert the flow unit. Use the `flow_unit_conversion` parameter to convert `q`
///    from units of m<sup>3</sup> day<sup>-1</sup> to those used by the model.
///
/// # JSON Examples
/// The example below shows the definition of a [`HydropowerTargetParameter`] in JSON.
///
/// ```json
#[doc = include_str!("doc_examples/hydropower.json")]
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct HydropowerTargetParameter {
    pub meta: NamedMeta,
    /// The flow through the turbine node. If provided, this is used as the actual flow to
    /// compute the actual power output in the "after" method of the parameter. This is optional
    /// and if not provided then no power output is calculated.
    pub actual_flow: Option<Metric>,
    /// Hydropower production target. This can be a constant, a value from a table, a
    /// parameter name or an inline parameter (see [`Metric`]). Units should be in
    /// units of energy per day. If not provided, no flow will be calculated.
    pub target: Option<Metric>,
    /// The elevation of water entering the turbine. The difference of this
    /// value with the `turbine_elevation` gives the working head of the turbine. This is optional
    /// and can be a constant, a value from a table, a parameter name or an inline parameter
    /// (see [`Metric`]).
    pub water_elevation: Option<Metric>,
    /// The elevation of the turbine. The difference between the `water_elevation` and this value
    /// gives the working head of the turbine. Default to `0.0`.
    pub turbine_elevation: Option<f64>,
    /// The minimum head for flow to occur. If the working head is less than this value, zero flow
    /// is returned. Default to `0.0`.
    pub min_head: Option<f64>,
    /// The upper bound on the calculated flow. If set the flow returned by this
    /// parameter will be at most this value. This is optional and can be a constant, a value from
    /// a table, a parameter name or an inline parameter (see [`Metric`]).
    pub max_flow: Option<Metric>,
    /// The lower bound on the calculated flow. If set the flow returned by this
    /// parameter will be at least this value. This is optional and can be a constant, a value from
    /// a table, a parameter name or an inline parameter (see [`Metric`]).
    pub min_flow: Option<Metric>,
    /// The efficiency of the turbine. Default to `1.0`.
    pub efficiency: Option<f64>,
    /// The density of water. Default to `1000.0`.
    pub water_density: Option<f64>,
    /// A factor used to transform the units of flow to be compatible with the equation above.
    /// This should convert flow to units of m<sup>3</sup> day<sup>-1</sup>. Default to `1.0`.
    pub flow_unit_conversion: Option<f64>,
    /// A factor used to transform the units of total energy. Defaults to 1e<sup>-6</sup> to
    /// return `MJ`.
    pub energy_unit_conversion: Option<f64>,
}

impl HydropowerTargetParameter {
    pub const DEFAULT_TURBINE_ELEVATION: f64 = 0.0;
    pub const DEFAULT_MIN_HEAD: f64 = 0.0;
    pub const DEFAULT_EFFICIENCY: f64 = 1.0;
    pub const DEFAULT_WATER_DENSITY: f64 = 1000.0;
    pub const DEFAULT_FLOW_UNIT_CONVERSION: f64 = 1.0;
    pub const DEFAULT_ENERGY_UNIT_CONVERSION: f64 = 1e-6;

    /// Check that the parameter has a flow to calculate from, bounds only a `target`, and that
    /// its constants are above 0: core divides by them, and a negative flow is an error.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        let mut problems = Vec::new();

        if self.target.is_none() {
            if self.actual_flow.is_none() {
                problems.push(ParameterProblem::NoTargetOrActualFlow);
            }
            if self.min_flow.is_some() {
                problems.push(ParameterProblem::FlowBoundWithoutTarget("min_flow"));
            }
            if self.max_flow.is_some() {
                problems.push(ParameterProblem::FlowBoundWithoutTarget("max_flow"));
            }
        }

        let constants = [
            ("efficiency", self.efficiency),
            ("water_density", self.water_density),
            ("flow_unit_conversion", self.flow_unit_conversion),
            ("energy_unit_conversion", self.energy_unit_conversion),
        ];
        for (field, value) in constants {
            if value.is_some_and(|value| value <= 0.0) {
                problems.push(ParameterProblem::NotPositive(field));
            }
        }

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl HydropowerTargetParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let target = self
            .target
            .as_ref()
            .map(|t| t.load(network, args, parent))
            .transpose()?;
        let water_elevation = self
            .water_elevation
            .as_ref()
            .map(|t| t.load(network, args, parent))
            .transpose()?;
        let max_flow = self
            .max_flow
            .as_ref()
            .map(|t| t.load(network, args, parent))
            .transpose()?;
        let min_flow = self
            .min_flow
            .as_ref()
            .map(|t| t.load(network, args, parent))
            .transpose()?;
        let actual_flow = self
            .actual_flow
            .as_ref()
            .map(|t| t.load(network, args, parent))
            .transpose()?;

        let turbine_data = HydropowerTargetData {
            actual_flow,
            target,
            water_elevation,
            elevation: self.turbine_elevation.unwrap_or(Self::DEFAULT_TURBINE_ELEVATION),
            min_head: self.min_head.unwrap_or(Self::DEFAULT_MIN_HEAD),
            max_flow,
            min_flow,
            efficiency: self.efficiency.unwrap_or(Self::DEFAULT_EFFICIENCY),
            water_density: self.water_density.unwrap_or(Self::DEFAULT_WATER_DENSITY),
            flow_unit_conversion: self.flow_unit_conversion.unwrap_or(Self::DEFAULT_FLOW_UNIT_CONVERSION),
            energy_unit_conversion: self
                .energy_unit_conversion
                .unwrap_or(Self::DEFAULT_ENERGY_UNIT_CONVERSION),
        };
        let p = pywr_core::parameters::HydropowerTargetParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            turbine_data,
        );

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<HydropowerTargetParameterV1> for HydropowerTargetParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: HydropowerTargetParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;
        let target = try_convert_parameter_attr(&meta.name, "target", v1.target, parent_node, conversion_data)?;
        let water_elevation = try_convert_parameter_attr(
            &meta.name,
            "water_elevation_parameter",
            v1.water_elevation_parameter,
            parent_node,
            conversion_data,
        )?;

        let min_flow = try_convert_parameter_attr(&meta.name, "min_flow", v1.min_flow, parent_node, conversion_data)?;
        let max_flow = try_convert_parameter_attr(&meta.name, "max_flow", v1.max_flow, parent_node, conversion_data)?;

        Ok(Self {
            meta,
            target: Some(target),
            actual_flow: None,
            water_elevation,
            turbine_elevation: v1.turbine_elevation,
            min_head: v1.min_head,
            max_flow,
            min_flow,
            efficiency: v1.efficiency,
            water_density: v1.density,
            flow_unit_conversion: v1.flow_unit_conversion,
            energy_unit_conversion: v1.energy_unit_conversion,
        })
    }
}
