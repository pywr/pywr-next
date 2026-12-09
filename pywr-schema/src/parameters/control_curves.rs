#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::error::{ComponentConversionError, ConversionError};
use crate::metric::{Metric, NodeAttrReference, VirtualNodeAttrReference};
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::nodes::NodeAttribute;
use crate::parameters::{ConversionData, ParameterPhase};
use crate::v1::{TryFromV1, TryIntoV2, try_convert_control_curves, try_convert_parameter_attr};
use crate::validation::ParameterProblem;

use crate::meta::NamedMeta;
#[cfg(feature = "core")]
use pywr_core::parameters::ParameterName;
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use pywr_v1_schema::parameters::{
    ControlCurveIndexParameter as ControlCurveIndexParameterV1,
    ControlCurveInterpolatedParameter as ControlCurveInterpolatedParameterV1,
    ControlCurveParameter as ControlCurveParameterV1,
    ControlCurvePiecewiseInterpolatedParameter as ControlCurvePiecewiseInterpolatedParameterV1,
};
use schemars::JsonSchema;

/// Check that a control curve parameter has the number of values its control curves require.
fn check_value_count(required: usize, found: usize) -> Result<(), Vec<ParameterProblem>> {
    if found == required {
        Ok(())
    } else {
        Err(vec![ParameterProblem::ControlCurveValues { required, found }])
    }
}

/// A parameter which varies with a reservoir's storage, the output is interpolated between values set at its control curves.
///
/// The control curves are ordered from the top of the storage down, and `values` gives one value
/// at each edge of each zone: the first at full storage (1.0), one at each control curve, and the
/// last at empty storage (0.0), so there are two more values than curves. Each time-step the
/// value is interpolated linearly between the two values either side of the current
/// `storage_metric`, which should therefore be a proportional volume.
///
/// See also `ControlCurveParameter`, which returns one value per zone without interpolation.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct ControlCurveInterpolatedParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The control curves, ordered from the top of the storage down, usually as proportional
    /// volumes.
    pub control_curves: Vec<Metric>,
    /// The storage compared with the control curves, usually the proportional volume of a storage
    /// node.
    pub storage_metric: Metric,
    /// The values at the edges of the zones: the first at full storage, one at each control curve,
    /// and the last at empty storage, so two more values than control curves.
    pub values: Vec<Metric>,
}

impl ControlCurveInterpolatedParameter {
    /// Check that `values` has one entry per zone edge: two more than the control curves.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_value_count(self.control_curves.len() + 2, self.values.len())
    }
}

#[cfg(feature = "core")]
impl ControlCurveInterpolatedParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.storage_metric.load(network, args, parent)?;

        let control_curves = self
            .control_curves
            .iter()
            .map(|cc| cc.load(network, args, parent))
            .collect::<Result<Vec<_>, _>>()?;

        let values = self
            .values
            .iter()
            .map(|val| val.load(network, args, parent))
            .collect::<Result<Vec<_>, _>>()?;

        let name = ParameterName::new(&self.meta.name, parent);

        let mut p = match self.phase {
            ParameterPhase::Before => {
                pywr_core::parameters::ControlCurveInterpolatedParameterBuilder::before(name, metric)
            }
            ParameterPhase::After => {
                pywr_core::parameters::ControlCurveInterpolatedParameterBuilder::after(name, metric)
            }
            ParameterPhase::Both => pywr_core::parameters::ControlCurveInterpolatedParameterBuilder::both(name, metric),
        };

        for cc in control_curves {
            p.control_curve(cc);
        }

        for v in values {
            p.value(v);
        }

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<ControlCurveInterpolatedParameterV1> for ControlCurveInterpolatedParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ControlCurveInterpolatedParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let control_curves = try_convert_control_curves(
            &meta.name,
            v1.control_curves,
            v1.control_curve,
            parent_node,
            conversion_data,
        )?;

        // Handle the case where neither or both "values" and "parameters" are defined.
        let values = match (v1.values, v1.parameters) {
            (None, None) => {
                return Err(Box::new(ComponentConversionError::Parameter {
                    name: meta.name,
                    attr: "control_curves".to_string(),
                    error: ConversionError::MissingAttribute {
                        attrs: vec!["values".to_string(), "parameters".to_string()],
                    },
                }));
            }
            (Some(_), Some(_)) => {
                return Err(Box::new(ComponentConversionError::Parameter {
                    name: meta.name,
                    attr: "control_curves".to_string(),
                    error: ConversionError::UnexpectedAttribute {
                        attrs: vec!["values".to_string(), "parameters".to_string()],
                    },
                }));
            }
            (Some(values), None) => values.into_iter().map(Metric::from).collect(),
            (None, Some(parameters)) => parameters
                .into_iter()
                .map(|p| try_convert_parameter_attr(&meta.name, "parameters", p, parent_node, conversion_data))
                .collect::<Result<Vec<_>, _>>()?,
        };

        // v1 uses proportional volume for control curves
        let storage_metric = if conversion_data.virtual_nodes.contains(&v1.storage_node) {
            VirtualNodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        } else {
            NodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        };

        let p = Self {
            meta,
            control_curves,
            storage_metric,
            values,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// A parameter that returns an index value according to current volume defined by its control curves.
///
/// The control curves are ordered from the top of the storage down, and each time-step the
/// current value of `storage_metric`, usually a proportional volume, is compared against them.
/// The result is 0 when the storage is at or above the first curve, 1 when it is below the first
/// but at or above the second, and so on, up to the number of curves when it is below them all. The
/// index can then choose a value in another parameter such as an `IndexedArrayParameter`.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct ControlCurveIndexParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The control curves, ordered from the top of the storage down, usually as proportional
    /// volumes.
    pub control_curves: Vec<Metric>,
    /// The storage compared with the control curves, usually the proportional volume of a storage
    /// node.
    pub storage_metric: Metric,
}

impl ControlCurveIndexParameter {
    /// Check that there are `control_curves`; with none, the index is always 0.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        if self.control_curves.is_empty() {
            Err(vec![ParameterProblem::NoControlCurves])
        } else {
            Ok(())
        }
    }
}

#[cfg(feature = "core")]
impl ControlCurveIndexParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.storage_metric.load(network, args, parent)?;
        let name = ParameterName::new(&self.meta.name, parent);

        let mut builder = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::ControlCurveIndexParameterBuilder::before(name, metric),
            ParameterPhase::After => pywr_core::parameters::ControlCurveIndexParameterBuilder::after(name, metric),
            ParameterPhase::Both => pywr_core::parameters::ControlCurveIndexParameterBuilder::both(name, metric),
        };

        for cc in self.control_curves.iter() {
            builder.control_curve(cc.load(network, args, parent)?);
        }

        network.parameters().u64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<ControlCurveIndexParameterV1> for ControlCurveIndexParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ControlCurveIndexParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let control_curves = v1
            .control_curves
            .into_iter()
            .map(|p| try_convert_parameter_attr(&meta.name, "control_curves", p, parent_node, conversion_data))
            .collect::<Result<Vec<_>, _>>()?;

        // v1 uses proportional volume for control curves
        let storage_metric = if conversion_data.virtual_nodes.contains(&v1.storage_node) {
            VirtualNodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        } else {
            NodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        };

        let p = Self {
            meta,
            control_curves,
            storage_metric,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// Pywr v1.x ControlCurveParameter can be an index parameter if it is not given "values"
/// or "parameters" keys.
impl TryFromV1<ControlCurveParameterV1> for ControlCurveIndexParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ControlCurveParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let control_curves = try_convert_control_curves(
            &meta.name,
            v1.control_curves,
            v1.control_curve,
            parent_node,
            conversion_data,
        )?;

        if v1.values.is_some() || v1.parameters.is_some() {
            return Err(Box::new(ComponentConversionError::Parameter {
                name: meta.name,
                attr: "values".to_string(),
                error: ConversionError::UnexpectedAttribute {
                    attrs: vec!["values".to_string(), "parameters".to_string()],
                },
            }));
        };

        // v1 uses proportional volume for control curves
        let storage_node = NodeAttrReference {
            name: v1.storage_node,
            attribute: Some(NodeAttribute::ProportionalVolume),
        };

        let p = Self {
            meta,
            control_curves,
            storage_metric: storage_node.into(),
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// A parameter that returns a different value in each storage zone of a reservoir, as defined by its control curves.
///
/// The control curves are ordered from the top of the storage down, and `values` gives one value
/// per zone, so there is one more value than there are curves. Each time-step the current
/// `storage_metric`, usually a proportional volume, is compared against the curves: the first
/// value applies when the storage is at or above the first curve, the second when it is below
/// the first but at or above the second, and so on, with the last value below every curve.
///
/// See also `ControlCurveInterpolatedParameter`, which interpolates between values instead.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct ControlCurveParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The control curves, ordered from the top of the storage down, usually as proportional
    /// volumes.
    pub control_curves: Vec<Metric>,
    /// The storage compared with the control curves, usually the proportional volume of a storage
    /// node.
    pub storage_metric: Metric,
    /// One value for each zone, from the top zone down, so one more value than control curves.
    pub values: Vec<Metric>,
}

impl ControlCurveParameter {
    /// Check that `values` has one entry per zone: one more than the control curves.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_value_count(self.control_curves.len() + 1, self.values.len())
    }
}

#[cfg(feature = "core")]
impl ControlCurveParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.storage_metric.load(network, args, parent)?;
        let name = ParameterName::new(&self.meta.name, parent);
        let mut builder = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::ControlCurveParameterBuilder::before(name, metric),
            ParameterPhase::After => pywr_core::parameters::ControlCurveParameterBuilder::after(name, metric),
            ParameterPhase::Both => pywr_core::parameters::ControlCurveParameterBuilder::both(name, metric),
        };

        for cc in self.control_curves.iter() {
            builder.control_curve(cc.load(network, args, parent)?);
        }

        for v in self.values.iter() {
            builder.value(v.load(network, args, parent)?);
        }

        network.parameters().f64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<ControlCurveParameterV1> for ControlCurveParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ControlCurveParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let control_curves = try_convert_control_curves(
            &meta.name,
            v1.control_curves,
            v1.control_curve,
            parent_node,
            conversion_data,
        )?;

        let values = if let Some(values) = v1.values {
            values.into_iter().map(Metric::from).collect()
        } else if let Some(parameters) = v1.parameters {
            parameters
                .into_iter()
                .map(|p| try_convert_parameter_attr(&meta.name, "parameters", p, parent_node, conversion_data))
                .collect::<Result<Vec<_>, _>>()?
        } else {
            return Err(Box::new(ComponentConversionError::Parameter {
                name: meta.name,
                attr: "values".to_string(),
                error: ConversionError::MissingAttribute {
                    attrs: vec!["values".to_string(), "parameters".to_string()],
                },
            }));
        };

        // v1 uses proportional volume for control curves
        let storage_metric = if conversion_data.virtual_nodes.contains(&v1.storage_node) {
            VirtualNodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        } else {
            NodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        };

        let p = Self {
            meta,
            control_curves,
            storage_metric,
            values,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// A parameter which varies with a reservoir's storage, the output is interpolated within each zone (defined by the control curves) and between each pair of values.
///
/// The control curves are ordered from the top of the storage down, and `values` gives one pair
/// per zone, so there is one more pair than there are curves. Each pair is the value at the top
/// of the zone and the value at its bottom. The top of the first zone is `maximum` and the bottom
/// of the last zone is `minimum`, which default to 1.0 and 0.0, the bounds of a proportional
/// volume. Each time-step the value is interpolated linearly within the zone that holds the
/// current `storage_metric`. Unlike `ControlCurveInterpolatedParameter`, the value can jump at a
/// control curve, because the zones either side of it need not share a value there.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct ControlCurvePiecewiseInterpolatedParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The control curves, ordered from the top of the storage down, usually as proportional
    /// volumes.
    pub control_curves: Vec<Metric>,
    /// The storage compared with the control curves, usually the proportional volume of a storage
    /// node.
    pub storage_metric: Metric,
    /// One pair of values for each zone, from the top zone down: the value at the top of the zone
    /// and the value at its bottom. There is one more pair than control curves.
    pub values: Vec<[f64; 2]>,
    /// The storage at the bottom of the lowest zone. Leave it unset for 0.0.
    pub minimum: Option<f64>,
    /// The storage at the top of the highest zone. Leave it unset for 1.0.
    pub maximum: Option<f64>,
}

impl ControlCurvePiecewiseInterpolatedParameter {
    pub const DEFAULT_MINIMUM: f64 = 0.0;
    pub const DEFAULT_MAXIMUM: f64 = 1.0;

    /// Check that `values` has one pair per zone: one more than the control curves.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_value_count(self.control_curves.len() + 1, self.values.len())
    }
}

#[cfg(feature = "core")]
impl ControlCurvePiecewiseInterpolatedParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.storage_metric.load(network, args, parent)?;
        let name = ParameterName::new(&self.meta.name, parent);

        let maximum = self.maximum.unwrap_or(Self::DEFAULT_MAXIMUM);
        let minimum = self.minimum.unwrap_or(Self::DEFAULT_MINIMUM);

        let mut builder = match self.phase {
            ParameterPhase::Before => {
                pywr_core::parameters::PiecewiseInterpolatedParameterBuilder::before(name, metric, maximum, minimum)
            }
            ParameterPhase::After => {
                pywr_core::parameters::PiecewiseInterpolatedParameterBuilder::after(name, metric, maximum, minimum)
            }
            ParameterPhase::Both => {
                pywr_core::parameters::PiecewiseInterpolatedParameterBuilder::both(name, metric, maximum, minimum)
            }
        };

        for cc in &self.control_curves {
            builder.control_curve(cc.load(network, args, parent)?);
        }

        for value in &self.values {
            builder.value(*value);
        }

        network.parameters().f64(Box::new(builder));
        Ok(())
    }
}

impl TryFromV1<ControlCurvePiecewiseInterpolatedParameterV1> for ControlCurvePiecewiseInterpolatedParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ControlCurvePiecewiseInterpolatedParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let control_curves = try_convert_control_curves(
            &meta.name,
            v1.control_curves,
            v1.control_curve,
            parent_node,
            conversion_data,
        )?;

        // v1 uses proportional volume for control curves
        let storage_node = if conversion_data.virtual_nodes.contains(&v1.storage_node) {
            VirtualNodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        } else {
            NodeAttrReference {
                name: v1.storage_node,
                attribute: Some(NodeAttribute::ProportionalVolume),
            }
            .into()
        };

        let Some(values) = v1.values else {
            return Err(Box::new(ComponentConversionError::Parameter {
                name: meta.name,
                attr: "values".to_string(),
                error: ConversionError::MissingAttribute {
                    attrs: vec!["values".to_string()],
                },
            }));
        };

        let p = Self {
            meta,
            control_curves,
            storage_metric: storage_node,
            values,
            minimum: v1.minimum,
            maximum: None,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        metric::{Metric, NodeAttrReference},
        parameters::control_curves::ControlCurvePiecewiseInterpolatedParameter,
    };

    #[test]
    fn test_control_curve_piecewise_interpolated() {
        let data = r#"
            {
                "meta": {
                    "name": "My control curve",
                    "comment": "A witty comment"
                },
                "phase": "Before",
                "storage_metric": {
                    "type": "Node",
                    "name": "storage1",
                    "attribute": "ProportionalVolume"
                },
                "control_curves": [
                    {"type": "Parameter", "name": "reservoir_cc"},
                    {"type": "Literal", "value": 0.2}
                ],
                "values": [
                    [-0.1, -1.0],
                    [-100, -200],
                    [-300, -400]
                ],
                "minimum": 0.05
            }
            "#;

        let param: ControlCurvePiecewiseInterpolatedParameter = serde_json::from_str(data).unwrap();

        assert_eq!(
            param.storage_metric,
            Metric::Node(NodeAttrReference {
                name: "storage1".to_string(),
                attribute: Some(crate::nodes::NodeAttribute::ProportionalVolume),
            })
        );
    }
}
