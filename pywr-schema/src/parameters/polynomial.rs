use crate::error::ComponentConversionError;
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::metric::{Metric, NodeAttrReference};
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::nodes::NodeAttribute;
use crate::parameters::{ConversionData, ParameterPhase};
use crate::v1::{TryFromV1, TryIntoV2};
use crate::validation::ParameterProblem;
#[cfg(feature = "core")]
use pywr_core::parameters::ParameterName;
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use pywr_v1_schema::parameters::Polynomial1DParameter as Polynomial1DParameterV1;
use schemars::JsonSchema;

/// A parameter that applies a polynomial to another value, such as a reservoir's volume.
///
/// Each time-step the current value of `metric` is first scaled and offset, as
/// x = value × `scale` + `offset`, with `scale` defaulting to 1 and `offset` to 0. The
/// parameter then returns c<sub>0</sub> + c<sub>1</sub>x + c<sub>2</sub>x<sup>2</sup> + …, where
/// c<sub>0</sub>, c<sub>1</sub>, c<sub>2</sub> and so on are the entries of `coefficients` in
/// order: the first is the constant term, and each later one multiplies the next power of x.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct Polynomial1DParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value the polynomial is applied to, such as a reservoir's volume.
    pub metric: Metric,
    /// The coefficients of the polynomial, from the constant term up: the first is the constant,
    /// the second multiplies x, the third x<sup>2</sup>, and so on.
    pub coefficients: Vec<f64>,
    /// The factor `metric` is multiplied by before the polynomial is applied. Leave it unset
    /// for 1.0.
    pub scale: Option<f64>,
    /// The amount added to `metric`, after `scale`, before the polynomial is applied. Leave it
    /// unset for 0.0.
    pub offset: Option<f64>,
}

impl Polynomial1DParameter {
    pub const DEFAULT_SCALE: f64 = 1.0;
    pub const DEFAULT_OFFSET: f64 = 0.0;

    /// Check that there are `coefficients`; with none, the polynomial is always 0.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        if self.coefficients.is_empty() {
            Err(vec![ParameterProblem::NoCoefficients])
        } else {
            Ok(())
        }
    }
}

#[cfg(feature = "core")]
impl Polynomial1DParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.metric.load(network, args, parent)?;
        let name = ParameterName::new(&self.meta.name, parent);
        let coefficients = self.coefficients.clone();
        let scale = self.scale.unwrap_or(Self::DEFAULT_SCALE);
        let offset = self.offset.unwrap_or(Self::DEFAULT_OFFSET);

        let builder = match self.phase {
            ParameterPhase::Before => {
                pywr_core::parameters::Polynomial1DParameterBuilder::before(name, metric, coefficients, scale, offset)
            }
            ParameterPhase::After => {
                pywr_core::parameters::Polynomial1DParameterBuilder::after(name, metric, coefficients, scale, offset)
            }
            ParameterPhase::Both => {
                pywr_core::parameters::Polynomial1DParameterBuilder::both(name, metric, coefficients, scale, offset)
            }
        };

        network.parameters().f64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<Polynomial1DParameterV1> for Polynomial1DParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: Polynomial1DParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        // pywr v1 reads the absolute volume unless `use_proportional_volume` is true.
        let attribute = match v1.use_proportional_volume.unwrap_or(false) {
            true => Some(NodeAttribute::ProportionalVolume),
            false => Some(NodeAttribute::Volume),
        };

        let metric = Metric::Node(NodeAttrReference {
            name: v1.storage_node,
            attribute,
        });

        Ok(Self {
            meta: v1.meta.try_into_v2(parent_node, conversion_data)?,
            metric,
            coefficients: v1.coefficients,
            scale: v1.scale,
            offset: v1.offset,
            phase: ParameterPhase::Before,
        })
    }
}
