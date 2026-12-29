//! Conversion traits for converting from Pywr v1 to v2 schema.
//!
//! This module contains traits for converting from Pywr v1 schema to Pywr v2 schema.
//! The traits are implemented for all types that can be converted. Due to differences in
//! the schemas some conversions may extract [`Parameter`]s and [`TimeSeries`] from the
//! original data. This is primarily due to the fact that the v2 schema does not support
//! inline (and unnamed) parameters, and includes a separate time series section.
//!
//! The struct [`ConversionData`] is used to store these extracted parameters and time series.
//! It also tracks a count of unnamed parameters and time series. This is used during conversion
//! of meta-data to provide a unique name for unnamed parameters and time series.

use std::collections::{HashMap, HashSet};

use crate::ConversionError;
use crate::error::ComponentConversionError;
use crate::meta::NamedMeta;
use crate::metric::Metric;
use crate::nodes::{NodeMeta, StorageInitialVolume};
use crate::parameters::{ConstantFloatVec, Parameter};
use crate::time_series::TimeSeries;
use pywr_v1_schema::nodes::NodeMeta as NodeMetaV1;
use pywr_v1_schema::parameters::{
    CoreParameter as CoreParameterV1, ExternalDataRef, Parameter as ParameterV1, ParameterMeta as ParameterMetaV1,
    ParameterValue, ParameterValues, TableDataRef,
};

/// Counters for unnamed parameters and time series.
#[derive(Default)]
pub struct ConversionData {
    unnamed_count: usize,
    pub virtual_nodes: Vec<String>,
    pub parameters: Vec<Parameter>,
    pub time_series: Vec<TimeSeries>,
    /// The names of the v1 model's constant parameters.
    pub constant_parameters: HashSet<String>,
}

impl ConversionData {
    pub fn reset_count(&mut self) {
        self.unnamed_count = 0;
    }

    /// Whether a v1 value is known not to change during a run.
    fn is_constant(&self, value: &ParameterValue) -> bool {
        match value {
            ParameterValue::Constant(_) | ParameterValue::Table(_) => true,
            ParameterValue::Reference(name) => self.constant_parameters.contains(name),
            ParameterValue::Inline(parameter) => is_constant_parameter(parameter),
        }
    }
}

/// Whether a v1 parameter is a constant parameter.
pub(crate) fn is_constant_parameter(parameter: &ParameterV1) -> bool {
    matches!(parameter, ParameterV1::Core(p) if matches!(p.as_ref(), CoreParameterV1::Constant(_)))
}

pub trait TryFromV1<T>: Sized {
    type Error;
    fn try_from_v1(v1: T, parent_node: Option<&str>, conversion_data: &mut ConversionData)
    -> Result<Self, Self::Error>;
}
impl<T, U> TryFromV1<Option<U>> for Option<T>
where
    T: TryFromV1<U>,
{
    type Error = T::Error;
    fn try_from_v1(
        v1: Option<U>,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        v1.map(|v| v.try_into_v2(parent_node, conversion_data)).transpose()
    }
}

pub trait TryIntoV2<T> {
    type Error;
    fn try_into_v2(self, parent_node: Option<&str>, conversion_data: &mut ConversionData) -> Result<T, Self::Error>;
}

// TryFromV1Parameter implies TryIntoV2Parameter
impl<T, U> TryIntoV2<U> for T
where
    U: TryFromV1<T>,
{
    type Error = U::Error;

    fn try_into_v2(self, parent_node: Option<&str>, conversion_data: &mut ConversionData) -> Result<U, Self::Error> {
        U::try_from_v1(self, parent_node, conversion_data)
    }
}

/// Convert v1 metadata tags (arbitrary JSON values) to v2 tags (string values).
///
/// Returns an error if any tag value is not a string.
pub(crate) fn convert_tags(
    tags: Option<HashMap<String, serde_json::Value>>,
) -> Result<HashMap<String, String>, ConversionError> {
    tags.unwrap_or_default()
        .into_iter()
        .map(|(k, v)| match v {
            serde_json::Value::String(s) => Ok((k, s)),
            other => Err(ConversionError::UnexpectedType {
                expected: "String".to_string(),
                actual: match other {
                    serde_json::Value::Null => "Null",
                    serde_json::Value::Bool(_) => "Bool",
                    serde_json::Value::Number(_) => "Number",
                    serde_json::Value::Array(_) => "Array",
                    serde_json::Value::Object(_) => "Object",
                    serde_json::Value::String(_) => unreachable!(),
                }
                .to_string(),
            }),
        })
        .collect()
}

impl TryFromV1<ParameterMetaV1> for NamedMeta {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ParameterMetaV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let name = v1.name.unwrap_or_else(|| {
            let pname = match parent_node {
                Some(pn) => format!("{pn}-p{}", conversion_data.unnamed_count),
                None => format!("unnamed-{}", conversion_data.unnamed_count),
            };
            conversion_data.unnamed_count += 1;
            pname
        });

        let tags = convert_tags(v1.tags).map_err(|error| {
            Box::new(ComponentConversionError::Parameter {
                attr: "tags".to_string(),
                name: name.clone(),
                error,
            })
        })?;

        Ok(Self {
            name,
            comment: v1.comment,
            tags,
            provenance: None,
        })
    }
}

impl TryFromV1<Option<ParameterMetaV1>> for NamedMeta {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: Option<ParameterMetaV1>,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        match v1 {
            Some(meta) => meta.try_into_v2(parent_node, conversion_data),
            None => {
                let meta = Self {
                    name: format!("unnamed-{}", conversion_data.unnamed_count),
                    comment: None,
                    tags: HashMap::new(),
                    provenance: None,
                };
                conversion_data.unnamed_count += 1;
                Ok(meta)
            }
        }
    }
}

/// Helper function to convert a node attribute from v1 to v2.
pub fn try_convert_node_attr<V1, V2>(
    name: &str,
    attr: &str,
    v1_value: V1,
    parent_node: Option<&str>,
    conversion_data: &mut ConversionData,
) -> Result<V2, Box<ComponentConversionError>>
where
    V1: TryIntoV2<V2, Error = ConversionError>,
{
    v1_value
        .try_into_v2(parent_node.or(Some(name)), conversion_data)
        .map_err(|error| {
            Box::new(ComponentConversionError::Node {
                attr: attr.to_string(),
                name: name.to_string(),
                error,
            })
        })
}

/// Helper function to convert a parameter attribute from v1 to v2.
pub fn try_convert_parameter_attr<V1, V2>(
    name: &str,
    attr: &str,
    v1_value: V1,
    parent_node: Option<&str>,
    conversion_data: &mut ConversionData,
) -> Result<V2, Box<ComponentConversionError>>
where
    V1: TryIntoV2<V2, Error = ConversionError>,
{
    v1_value
        .try_into_v2(parent_node.or(Some(name)), conversion_data)
        .map_err(|error| {
            Box::new(ComponentConversionError::Parameter {
                attr: attr.to_string(),
                name: name.to_string(),
                error,
            })
        })
}

/// Helper function to convert node meta from v1 to v2.
///
/// Returns an error if any tag value is not a string.
pub fn try_convert_node_meta(v1: NodeMetaV1) -> Result<NodeMeta, Box<ComponentConversionError>> {
    let name = v1.name.clone();
    NodeMeta::try_from(v1).map_err(|error| {
        Box::new(ComponentConversionError::Node {
            attr: "tags".to_string(),
            name,
            error,
        })
    })
}

/// Helper function to convert initial storage from v1 to v2.
///
/// If both the absolute and proportional volumes are given then, as in v1, the proportional volume
/// is used unless `v1_max_volume` is a parameter that can change during a run.
pub fn try_convert_initial_storage(
    name: &str,
    attr: &str,
    v1_initial_volume: Option<f64>,
    v1_initial_volume_pc: Option<f64>,
    v1_max_volume: Option<&ParameterValue>,
    conversion_data: &ConversionData,
) -> Result<StorageInitialVolume, Box<ComponentConversionError>> {
    match (v1_initial_volume, v1_initial_volume_pc) {
        (Some(volume), Some(_)) if v1_max_volume.is_some_and(|v| !conversion_data.is_constant(v)) => {
            Ok(StorageInitialVolume::Absolute { volume })
        }
        (_, Some(proportion)) => Ok(StorageInitialVolume::Proportional { proportion }),
        (Some(volume), None) => Ok(StorageInitialVolume::Absolute { volume }),
        (None, None) => Err(Box::new(ComponentConversionError::Node {
            attr: attr.to_string(),
            name: name.to_string(),
            error: ConversionError::MissingAttribute {
                attrs: vec!["initial_volume".to_string(), "initial_volume_pc".to_string()],
            },
        })),
    }
}

pub fn try_convert_values(
    name: &str,
    v1_values: Option<Vec<f64>>,
    v1_external: Option<ExternalDataRef>,
    v1_table_ref: Option<TableDataRef>,
) -> Result<ConstantFloatVec, Box<ComponentConversionError>> {
    let values: ConstantFloatVec = if let Some(values) = v1_values {
        ConstantFloatVec::Literal { values }
    } else if let Some(_external) = v1_external {
        return Err(Box::new(ComponentConversionError::Parameter {
            name: name.to_string(),
            attr: "url".to_string(),
            error: ConversionError::UnsupportedFeature {
                feature: "External data references are not supported in Pywr v2. Please use a table instead."
                    .to_string(),
            },
        }));
    } else if let Some(table_ref) = v1_table_ref {
        ConstantFloatVec::Table(
            table_ref
                .try_into()
                .map_err(|error| ComponentConversionError::Parameter {
                    name: name.to_string(),
                    attr: "table".to_string(),
                    error,
                })?,
        )
    } else {
        return Err(Box::new(ComponentConversionError::Parameter {
            name: name.to_string(),
            attr: "table".to_string(),
            error: ConversionError::MissingAttribute {
                attrs: vec!["values".to_string(), "table".to_string(), "url".to_string()],
            },
        }));
    };

    Ok(values)
}

pub fn try_convert_control_curves(
    name: &str,
    v1_control_curves: Option<ParameterValues>,
    v1_control_curve: Option<ParameterValue>,
    parent_node: Option<&str>,
    conversion_data: &mut ConversionData,
) -> Result<Vec<Metric>, Box<ComponentConversionError>> {
    let control_curves = if let Some(control_curves) = v1_control_curves {
        control_curves
            .into_iter()
            .map(|p| try_convert_parameter_attr(name, "control_curves", p, parent_node, conversion_data))
            .collect::<Result<Vec<_>, _>>()?
    } else if let Some(control_curve) = v1_control_curve {
        vec![try_convert_parameter_attr(
            name,
            "control_curve",
            control_curve,
            parent_node,
            conversion_data,
        )?]
    } else {
        return Err(Box::new(ComponentConversionError::Parameter {
            name: name.to_string(),
            attr: "control_curves".to_string(),
            error: ConversionError::MissingAttribute {
                attrs: vec!["control_curves".to_string(), "control_curve".to_string()],
            },
        }));
    };

    Ok(control_curves)
}

#[cfg(test)]
mod tests {
    use super::{ConversionData, convert_tags, try_convert_initial_storage};
    use crate::ConversionError;
    use crate::network::NetworkSchema;
    use crate::nodes::{StorageInitialVolume, VirtualNode, VirtualStorageReset};
    use std::collections::HashMap;

    #[test]
    fn convert_tags_none_is_empty() {
        assert!(convert_tags(None).unwrap().is_empty());
    }

    #[test]
    fn convert_tags_string_values_ok() {
        let tags = HashMap::from([("group".to_string(), serde_json::json!("supply"))]);
        let converted = convert_tags(Some(tags)).unwrap();
        assert_eq!(converted.get("group").map(String::as_str), Some("supply"));
    }

    #[test]
    fn convert_tags_non_string_value_errors() {
        let tags = HashMap::from([("priority".to_string(), serde_json::json!(5))]);
        let err = convert_tags(Some(tags)).unwrap_err();
        assert!(matches!(err, ConversionError::UnexpectedType { .. }));
    }

    /// When both initial volumes are given, v1 uses the proportional one unless the maximum volume
    /// can change during a run.
    #[test]
    fn initial_volume_choice_matches_v1() {
        for (max_volume, expect_proportional) in [
            (serde_json::json!(100.0), true),
            (serde_json::json!("a-constant"), true),
            (serde_json::json!({"type": "constant", "value": 100.0}), true),
            (serde_json::json!("a-profile"), false),
        ] {
            let v1: pywr_v1_schema::PywrNetwork = serde_json::from_value(serde_json::json!({
                "nodes": [{
                    "name": "licence",
                    "type": "annualvirtualstorage",
                    "nodes": [],
                    "max_volume": max_volume,
                    "initial_volume": 80.0,
                    "initial_volume_pc": 0.5
                }],
                "edges": [],
                "parameters": {
                    "a-constant": {"type": "constant", "value": 100.0},
                    "a-profile": {"type": "monthlyprofile", "values": vec![100.0; 12]}
                }
            }))
            .unwrap();

            let (network, errors) = NetworkSchema::from_v1(v1);
            assert!(errors.is_empty(), "{errors:?}");
            let virtual_nodes = network.virtual_nodes.unwrap();
            let VirtualNode::VirtualStorage(node) = &virtual_nodes[0] else {
                panic!("Expected a virtual storage node");
            };
            match node.initial_volume {
                StorageInitialVolume::Proportional { proportion } => {
                    assert!(expect_proportional, "{max_volume}");
                    assert_eq!(proportion, 0.5);
                }
                StorageInitialVolume::Absolute { volume } => {
                    assert!(!expect_proportional, "{max_volume}");
                    assert_eq!(volume, 80.0);
                }
            }
        }
    }

    /// The outer `None` is a conversion error.
    #[test]
    fn initial_months_are_converted() {
        for (months, v1_initial_months, expected) in [
            (3, 0, Some(None)),
            (3, 2, Some(Some(2))),
            // v1 resets in the first time-step
            (3, 3, Some(Some(3))),
            // v1 never resets
            (3, 4, None),
        ] {
            let v1: pywr_v1_schema::PywrNetwork = serde_json::from_value(serde_json::json!({
                "nodes": [{
                    "name": "licence",
                    "type": "monthlyvirtualstorage",
                    "nodes": [],
                    "max_volume": 100.0,
                    "initial_volume": 80.0,
                    "months": months,
                    "initial_months": v1_initial_months
                }],
                "edges": []
            }))
            .unwrap();

            let (network, errors) = NetworkSchema::from_v1(v1);
            let converted = network.virtual_nodes.map(|nodes| match &nodes[0] {
                VirtualNode::VirtualStorage(node) => match node.reset {
                    Some(VirtualStorageReset::Monthly { initial_months, .. }) => initial_months,
                    _ => panic!("Expected a monthly reset"),
                },
                _ => panic!("Expected a virtual storage node"),
            });
            assert_eq!(converted, expected, "initial_months: {v1_initial_months}");
            assert_eq!(errors.is_empty(), expected.is_some());
        }
    }

    /// v1 starts a rolling virtual storage empty when it has no initial volume.
    #[test]
    fn rolling_virtual_storage_without_initial_volume_is_empty() {
        let v1: pywr_v1_schema::PywrNetwork = serde_json::from_value(serde_json::json!({
            "nodes": [{
                "name": "licence",
                "type": "rollingvirtualstorage",
                "nodes": [],
                "max_volume": 100.0,
                "timesteps": 30
            }],
            "edges": []
        }))
        .unwrap();

        let (network, errors) = NetworkSchema::from_v1(v1);
        assert!(errors.is_empty(), "{errors:?}");
        let virtual_nodes = network.virtual_nodes.unwrap();
        let VirtualNode::VirtualStorage(node) = &virtual_nodes[0] else {
            panic!("Expected a virtual storage node");
        };
        assert!(matches!(node.initial_volume, StorageInitialVolume::Absolute { volume } if volume == 0.0));
    }

    #[test]
    fn initial_volume_with_only_one_given() {
        let data = ConversionData::default();
        assert!(matches!(
            try_convert_initial_storage("n", "a", Some(80.0), None, None, &data).unwrap(),
            StorageInitialVolume::Absolute { .. }
        ));
        assert!(matches!(
            try_convert_initial_storage("n", "a", None, Some(0.5), None, &data).unwrap(),
            StorageInitialVolume::Proportional { .. }
        ));
        assert!(try_convert_initial_storage("n", "a", None, None, None, &data).is_err());
    }
}
