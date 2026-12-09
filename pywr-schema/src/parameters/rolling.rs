use crate::agg_funcs::{AggFunc, IndexAggFunc};
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::metric::{IndexMetric, Metric, NodeAttrReference};
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::v1::TryIntoV2;
use crate::validation::ParameterProblem;
use crate::{ComponentConversionError, ConversionData, ConversionError, TryFromV1};
#[cfg(feature = "core")]
use pywr_core::parameters::ParameterName;
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use pywr_v1_schema::parameters::RollingMeanFlowNodeParameter as RollingMeanFlowNodeParameterV1;
use schemars::JsonSchema;

/// A parameter that computes a rolling value based on a specified metric over a defined window size.
///
/// The past values are combined using `agg_func`, such as their sum, mean, maximum or minimum.
/// If `min_values` is not specified, it defaults to the `window_size`, meaning that the rolling
/// value will only be computed once enough values are available. Prior to the first `min_values`
/// being reached, the parameter will return the `initial_value`.
///
/// # Rust API
///
/// The available aggregation functions are defined by the [`AggFunc`] enum.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct RollingParameter {
    pub meta: NamedMeta,
    /// The value whose past values are combined.
    pub metric: Metric,
    /// The number of past time-steps' values of `metric` that are combined.
    pub window_size: u64,
    /// The value returned until `min_values` values of `metric` have been recorded.
    pub initial_value: f64,
    /// The number of values of `metric` needed before they are combined. Leave it unset for
    /// `window_size`.
    pub min_values: Option<u64>,
    /// How the past values are combined, such as `"Sum"`, `"Mean"`, `"Max"` or `"Min"`.
    pub agg_func: AggFunc,
}

/// Check that the window holds a value, and can hold `min_values` of them.
fn check_window(window_size: u64, min_values: Option<u64>) -> Result<(), Vec<ParameterProblem>> {
    let mut problems = Vec::new();

    if window_size == 0 {
        problems.push(ParameterProblem::ZeroWindowSize);
    }
    if let Some(min_values) = min_values.filter(|min_values| *min_values > window_size) {
        problems.push(ParameterProblem::MinValuesAboveWindow {
            min_values,
            window_size,
        });
    }

    if problems.is_empty() { Ok(()) } else { Err(problems) }
}

impl RollingParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        let mut problems = check_window(self.window_size, self.min_values)
            .err()
            .unwrap_or_default();
        problems.extend(self.agg_func.validate().err().unwrap_or_default());

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl RollingParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.metric.load(network, args, parent)?;
        let p = pywr_core::parameters::RollingParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            metric,
            self.window_size as usize,
            self.initial_value,
            self.min_values.unwrap_or(self.window_size) as usize,
            self.agg_func.load(args.data_path)?,
        );

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

/// A parameter that computes a rolling value based on a specified index metric over a defined window size.
///
/// The past values are combined using `agg_func`, such as their sum, maximum, minimum, `"Any"` or
/// `"All"`. If `min_values` is not specified, it defaults to the `window_size`, meaning that the
/// rolling value will only be computed once enough values are available. Prior to the first
/// `min_values` being reached, the parameter will return the `initial_value`.
///
/// # Rust API
///
/// The available aggregation functions are defined by the [`IndexAggFunc`] enum.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct RollingIndexParameter {
    pub meta: NamedMeta,
    /// The index value whose past values are combined.
    pub metric: IndexMetric,
    /// The number of past time-steps' values of `metric` that are combined.
    pub window_size: u64,
    /// The index returned until `min_values` values of `metric` have been recorded.
    pub initial_value: u64,
    /// The number of values of `metric` needed before they are combined. Leave it unset for
    /// `window_size`.
    pub min_values: Option<u64>,
    /// How the past values are combined, such as `"Sum"`, `"Max"`, `"Min"`, `"Any"` or `"All"`.
    pub agg_func: IndexAggFunc,
}

impl RollingIndexParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_window(self.window_size, self.min_values)
    }
}

#[cfg(feature = "core")]
impl RollingIndexParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.metric.load(network, args, parent)?;
        let p = pywr_core::parameters::RollingParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            metric,
            self.window_size as usize,
            self.initial_value,
            self.min_values.unwrap_or(self.window_size) as usize,
            self.agg_func.load(args.data_path)?,
        );
        network.parameters().u64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<RollingMeanFlowNodeParameterV1> for RollingParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: RollingMeanFlowNodeParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let window_size = match (v1.timesteps, v1.days) {
            (Some(timesteps), None) => timesteps as u64,
            (None, Some(_)) => {
                return Err(Box::new(ComponentConversionError::Parameter {
                        attr: "days".to_string(),
                        name: meta.name.clone(),
                        error: ConversionError::UnsupportedFeature {
                            feature: "`RollingMeanFlowNodeParameter` days window size must be specified as a number of time-steps. Use `window_size` in the updated schema, or convert a v1.x parameter with the `timesteps` attribute.".to_string(),
                        },
                    }));
            }
            (Some(_), Some(_)) => {
                return Err(Box::new(ComponentConversionError::Parameter {
                    attr: "timesteps".to_string(),
                    name: meta.name.clone(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "`RollingMeanFlowNodeParameter` cannot have both `timesteps` and `days` specified. Use `window_size` in the updated schema, or correct the v1.x definition.".to_string(),
                    },
                }));
            }
            (None, None) => {
                return Err(Box::new(ComponentConversionError::Parameter {
                    attr: "timesteps".to_string(),
                    name: meta.name.clone(),
                    error: ConversionError::UnsupportedFeature {
                        feature: "`RollingMeanFlowNodeParameter` must have `timesteps` specified. Use `window_size` in the updated schema.".to_string(),
                    },
                }));
            }
        };

        // Convert the node reference to a metric
        let node_ref = NodeAttrReference {
            name: v1.node,
            attribute: None,
        };
        let metric = Metric::Node(node_ref);

        // pywr 1 does not support interpolation
        let p = Self {
            meta,
            metric,
            window_size,
            initial_value: v1.initial_flow.unwrap_or_default(),
            min_values: None,
            agg_func: AggFunc::Mean,
        };
        Ok(p)
    }
}
