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
use pywr_v1_schema::parameters::IndexedArrayParameter as IndexedArrayParameterV1;
use schemars::JsonSchema;

/// A parameter that chooses one of several values using an index, such as a storage zone or a drought level.
///
/// Each time-step the current value of `index_metric` picks an entry of `metrics`, counting from
/// 0, and the parameter returns that entry's current value. It is commonly paired with a
/// `ControlCurveIndexParameter`, to apply a different value in each storage zone. The model
/// stops with an error if the index is past the end of `metrics`.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct IndexedArrayParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The values to choose from. `index_metric` picks one, counting from 0.
    #[serde(alias = "params")]
    pub metrics: Vec<Metric>,
    /// The index that picks an entry of `metrics`, such as a `ControlCurveIndexParameter`.
    pub index_metric: IndexMetric,
}

impl IndexedArrayParameter {
    /// Check that `metrics` is not empty, and has an entry for a literal `index_metric`.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        let count = self.metrics.len();

        if count == 0 {
            return Err(vec![ParameterProblem::NoMetrics]);
        }

        match self.index_metric {
            IndexMetric::Constant { value } if value >= count as u64 => {
                Err(vec![ParameterProblem::IndexOutOfRange { index: value, count }])
            }
            _ => Ok(()),
        }
    }
}

#[cfg(feature = "core")]
impl IndexedArrayParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let index_parameter = self.index_metric.load(network, args, parent)?;

        let name = ParameterName::new(&self.meta.name, parent);

        let mut builder = match self.phase {
            ParameterPhase::Before => {
                pywr_core::parameters::IndexedArrayParameterBuilder::before(name, index_parameter)
            }
            ParameterPhase::After => pywr_core::parameters::IndexedArrayParameterBuilder::after(name, index_parameter),
            ParameterPhase::Both => pywr_core::parameters::IndexedArrayParameterBuilder::both(name, index_parameter),
        };

        for metric in &self.metrics {
            let m = metric.load(network, args, parent)?;
            builder.metric(m);
        }

        network.parameters().f64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<IndexedArrayParameterV1> for IndexedArrayParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: IndexedArrayParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let metrics = v1
            .parameters
            .into_iter()
            .map(|p| try_convert_parameter_attr(&meta.name, "parameters", p, parent_node, conversion_data))
            .collect::<Result<Vec<_>, _>>()?;

        let index_parameter = try_convert_parameter_attr(
            &meta.name,
            "index_parameter",
            v1.index_parameter,
            parent_node,
            conversion_data,
        )?;

        let p = Self {
            meta,
            index_metric: index_parameter,
            metrics,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}
