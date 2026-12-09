use crate::agg_funcs::{AggFunc, IndexAggFunc};
use crate::error::ComponentConversionError;
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::metric::{IndexMetric, Metric};
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::{ConversionData, ParameterPhase};
use crate::v1::{TryFromV1, TryIntoV2, try_convert_parameter_attr};
use crate::validation::ParameterProblem;
#[cfg(feature = "core")]
use pywr_core::parameters::ParameterName;
use pywr_schema_macros::PywrVisitAll;
use pywr_v1_schema::parameters::{
    AggregatedIndexParameter as AggregatedIndexParameterV1, AggregatedParameter as AggregatedParameterV1,
};
use schemars::JsonSchema;
use std::collections::HashMap;

/// Schema for a parameter that aggregates metrics using a user specified function.
///
/// Each time-step the aggregation is updated using the current values of the referenced metrics.
/// The available aggregation functions are defined by the [`AggFunc`] enum.
///
/// This parameter definition is applied to a network using [`AggregatedParameter`].
///
/// See also [`AggregatedIndexParameter`] for aggregation of integer values.
///
/// # Examples
///
/// The example below shows the definition of an [`AggregatedParameter`] that sums the values
/// from a variety of sources:
///  - a literal constant: 3.1415,
///  - a constant value from the table "demands" with reference "my-node",
///  - the current value of the parameter "my-other-parameter",
///  - the current volume of the node "my-reservoir", and
///  - the current value of the inline monthly profile, named "my-monthly-profile".
///
/// ```json
#[doc = include_str!("doc_examples/aggregated_1.json")]
/// ```

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct AggregatedParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// How the values of `metrics` are combined, such as `"Sum"`, `"Mean"`, `"Max"` or `"Min"`.
    pub agg_func: AggFunc,
    /// The values to combine.
    pub metrics: Vec<Metric>,
}

impl AggregatedParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        let mut problems = self.agg_func.validate().err().unwrap_or_default();
        if self.metrics.is_empty() {
            problems.push(ParameterProblem::NoMetrics);
        }

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl AggregatedParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let name = ParameterName::new(&self.meta.name, parent);
        let agg_func = self.agg_func.load(args.data_path)?;

        let mut builder = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::AggregatedParameterBuilder::before(name, agg_func),
            ParameterPhase::After => pywr_core::parameters::AggregatedParameterBuilder::after(name, agg_func),
            ParameterPhase::Both => pywr_core::parameters::AggregatedParameterBuilder::both(name, agg_func),
        };

        for metric in &self.metrics {
            let m = metric.load(network, args, parent)?;
            builder.metric(m);
        }

        network.parameters().f64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<AggregatedParameterV1> for AggregatedParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: AggregatedParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let metrics = v1
            .parameters
            .into_iter()
            .map(|p| try_convert_parameter_attr(&meta.name, "parameters", p, parent_node, conversion_data))
            .collect::<Result<Vec<_>, _>>()?;

        let p = Self {
            meta,
            agg_func: v1.agg_func.into(),
            metrics,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// A parameter that combines several index values into one, such as their sum or the maximum or minimum.
///
/// Each time-step the current values of `metrics` are combined using `agg_func`: their sum,
/// product, minimum or maximum; `"Any"`, which is 1 if any value is non-zero and otherwise 0;
/// `"All"`, which is 1 if every value is non-zero and otherwise 0; or a Python function. The
/// result is an index, a whole number, so it can choose a value in another parameter such as an
/// `IndexedArrayParameter`.
///
/// See also `AggregatedParameter`, which combines decimal values.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct AggregatedIndexParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// How the values of `metrics` are combined, such as `"Sum"`, `"Max"`, `"Min"`, `"Any"` or
    /// `"All"`.
    pub agg_func: IndexAggFunc,
    /// The index values to combine.
    pub metrics: Vec<IndexMetric>,
}

impl AggregatedIndexParameter {
    pub fn node_references(&self) -> HashMap<&str, &str> {
        HashMap::new()
    }

    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        if self.metrics.is_empty() {
            Err(vec![ParameterProblem::NoMetrics])
        } else {
            Ok(())
        }
    }
}

#[cfg(feature = "core")]
impl AggregatedIndexParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let name = ParameterName::new(&self.meta.name, parent);
        let agg_func = self.agg_func.load(args.data_path)?;

        let mut builder = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::AggregatedIndexParameterBuilder::before(name, agg_func),
            ParameterPhase::After => pywr_core::parameters::AggregatedIndexParameterBuilder::after(name, agg_func),
            ParameterPhase::Both => pywr_core::parameters::AggregatedIndexParameterBuilder::both(name, agg_func),
        };

        for metric in &self.metrics {
            let m = metric.load(network, args, parent)?;
            builder.metric(m);
        }

        network.parameters().u64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<AggregatedIndexParameterV1> for AggregatedIndexParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: AggregatedIndexParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let metrics = v1
            .parameters
            .into_iter()
            .map(|p| try_convert_parameter_attr(&meta.name, "parameters", p, parent_node, conversion_data))
            .collect::<Result<Vec<_>, _>>()?;

        let p = Self {
            meta,
            phase: ParameterPhase::Before,
            agg_func: v1.agg_func.into(),
            metrics,
        };
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use crate::parameters::aggregated::AggregatedParameter;
    use crate::visit::VisitMetrics;

    #[test]
    fn test_aggregated() {
        let data = r#"
            {
                "meta": {
                    "name": "my-agg-param",
                    "comment": "Take the minimum of two parameters"
                },
                "agg_func": {
                  "type": "Min"
                },
                "phase": "Before",
                "metrics": [
                  {
                    "type": "Parameter",
                    "name": "First parameter"
                  },
                  {
                    "type": "Parameter",
                    "name":"Second parameter"
                  }
                ]
            }
            "#;

        let param: AggregatedParameter = serde_json::from_str(data).unwrap();

        let mut count_metrics = 0;
        param.visit_metrics(&mut |_metric| {
            count_metrics += 1;
        });

        assert_eq!(count_metrics, 2);
    }
}
