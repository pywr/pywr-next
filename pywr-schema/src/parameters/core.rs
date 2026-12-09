use crate::error::ComponentConversionError;
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::metric::Metric;
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::{ConstantFloatVec, ConstantValue, ConversionData, ParameterPhase};
use crate::v1::{TryFromV1, TryIntoV2, try_convert_parameter_attr, try_convert_values};
use crate::validation::ParameterProblem;
use crate::visit::{Reference, ReferenceMut, VisitReferences};
#[cfg(feature = "core")]
use pywr_core::parameters::ParameterName;
use pywr_schema_macros::{PywrVisitAll, PywrVisitMetrics, PywrVisitPaths, skip_serializing_none};
use pywr_v1_schema::parameters::{
    ConstantParameter as ConstantParameterV1, ConstantScenarioParameter as ConstantScenarioParameterV1,
    DivisionParameter as DivisionParameterV1, MaxParameter as MaxParameterV1, MinParameter as MinParameterV1,
    NegativeMaxParameter as NegativeMaxParameterV1, NegativeMinParameter as NegativeMinParameterV1,
    NegativeParameter as NegativeParameterV1,
};
use schemars::JsonSchema;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

/// Activation function or transformation to apply to variable value.
///
/// These different functions are used to specify how a variable value is transformed
/// before being used in a network. These transformations can be useful for optimisation
/// algorithms to represent a, for example, binary-like variable in a continuous domain. Each
/// activation function requires different data to parameterize the function's behaviour.
///
#[derive(
    serde::Deserialize, serde::Serialize, Debug, Clone, Copy, JsonSchema, PywrVisitAll, Display, EnumDiscriminants,
)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(ActivationFunctionType))]
pub enum ActivationFunction {
    /// A unit or null transformation.
    ///
    /// ```rust
    /// # use pywr_schema::parameters::ActivationFunction;
    /// let data = r#"
    ///     {
    ///         "type": "Unit",
    ///         "min": 0.0,
    ///         "max": 10.0
    ///     }"#;
    /// let a: ActivationFunction = serde_json::from_str(data)?;
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    Unit { min: f64, max: f64 },
    /// A linear rectifier function, or ramp function.
    ///
    /// ```rust
    /// # use pywr_schema::parameters::ActivationFunction;
    /// let data = r#"
    ///     {
    ///         "type": "Rectifier",
    ///         "min": 0.0,
    ///         "max": 10.0
    ///     }"#;
    /// let a: ActivationFunction = serde_json::from_str(data)?;
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    Rectifier {
        /// Minimum output of the function (i.e. when x is 0.0)
        min: f64,
        /// Maximum output of the function (i.e. when x is 1.0).
        max: f64,
        /// Value to return in the negative part of the function (defaults to zero).
        off_value: Option<f64>,
    },
    /// A binary-step function.
    ///
    /// ```rust
    /// # use pywr_schema::parameters::ActivationFunction;
    /// let data = r#"
    ///     {
    ///         "type": "BinaryStep",
    ///         "on_value": 0.0,
    ///         "off_value": 10.0
    ///     }"#;
    /// let a: ActivationFunction = serde_json::from_str(data)?;
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    BinaryStep {
        /// Value to return in the positive part of the function.
        on_value: f64,
        /// Value to return in the negative part of the function (defaults to zero).
        off_value: Option<f64>,
    },
    /// A logistic, or S, function.
    ///
    /// ```rust
    /// # use pywr_schema::parameters::ActivationFunction;
    /// let data = r#"
    ///     {
    ///         "type": "Logistic",
    ///         "growth_rate": 1.0,
    ///         "max": 10.0
    ///     }"#;
    /// let a: ActivationFunction = serde_json::from_str(data)?;
    /// # Ok::<(), serde_json::Error>(())
    /// ```
    Logistic { growth_rate: f64, max: f64 },
}

impl ActivationFunction {
    pub const DEFAULT_OFF_VALUE: f64 = 0.0;
}

#[cfg(feature = "core")]
impl From<ActivationFunction> for pywr_core::parameters::ActivationFunction {
    fn from(a: ActivationFunction) -> Self {
        match a {
            ActivationFunction::Unit { min, max } => pywr_core::parameters::ActivationFunction::Unit { min, max },
            ActivationFunction::Rectifier { min, max, off_value } => {
                pywr_core::parameters::ActivationFunction::Rectifier {
                    min,
                    max,
                    neg_value: off_value.unwrap_or(ActivationFunction::DEFAULT_OFF_VALUE),
                }
            }
            ActivationFunction::BinaryStep { on_value, off_value } => {
                pywr_core::parameters::ActivationFunction::BinaryStep {
                    pos_value: on_value,
                    neg_value: off_value.unwrap_or(ActivationFunction::DEFAULT_OFF_VALUE),
                }
            }
            ActivationFunction::Logistic { growth_rate, max } => {
                pywr_core::parameters::ActivationFunction::Logistic { growth_rate, max }
            }
        }
    }
}

/// Settings for a variable value.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct VariableSettings {
    /// Is this parameter an active variable?
    pub is_active: bool,
    /// The activation function to use for the variable.
    pub activation: ActivationFunction,
}

/// A constant parameter.
///
/// This is the most basic type of parameter which represents a single constant value.
///
/// # JSON Examples
///
/// A simple example:
/// ```json
#[doc = include_str!("doc_examples/constant_simple.json")]
/// ```
///
/// An example specifying the parameter as a variable and defining the activation function:
/// ```json
#[doc = include_str!("doc_examples/constant_variable.json")]
/// ```
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct ConstantParameter {
    /// Meta-data.
    pub meta: NamedMeta,
    /// The value the parameter should return.
    ///
    /// In the simple case this will be the value used by the network. However, if an activation
    /// function is specified this value will be the `x` value for that activation function.
    pub value: ConstantValue<f64>,
    /// Optional settings for configuring how the value of this parameter can be varied. This
    /// is used by, for example, external algorithms to optimise the value of the parameter.
    pub variable: Option<VariableSettings>,
}

#[cfg(feature = "core")]
impl ConstantParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let name = ParameterName::new(&self.meta.name, parent);
        let builder = pywr_core::parameters::ConstantParameterBuilder::new(name, self.value.load(args.tables)?);
        network.parameters().f64(Box::new(builder));
        Ok(())
    }
}

impl TryFromV1<ConstantParameterV1> for ConstantParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ConstantParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let value = if let Some(v) = v1.value {
            v.into()
        } else if let Some(tbl) = v1.table {
            ConstantValue::Table(tbl.try_into().map_err(|error| ComponentConversionError::Parameter {
                name: meta.name.clone(),
                attr: "table".to_string(),
                error,
            })?)
        } else {
            0.0.into()
        };

        let p = Self {
            meta,
            value,
            variable: None, // v1 variable settings are not converted; see the migration guide.
        };
        Ok(p)
    }
}

/// A constant scenario parameter.
///
/// A parameter that provides a constant value for each scenario in a scenario group.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitMetrics, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct ConstantScenarioParameter {
    pub meta: NamedMeta,
    /// The values the parameter should return.
    ///
    /// The length of this array must match the number of scenarios in the scenario group.
    pub values: ConstantFloatVec,
    /// The name of the scenario group
    pub scenario_group: String,
}

impl VisitReferences for ConstantScenarioParameter {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        self.values.visit_references(visitor);
        visitor(Reference::ScenarioGroup(&self.scenario_group));
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        self.values.visit_references_mut(visitor);
        visitor(ReferenceMut::ScenarioGroup(&mut self.scenario_group));
    }
}

#[cfg(feature = "core")]
impl ConstantScenarioParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let name = ParameterName::new(&self.meta.name, parent);

        let values = self.values.load(args.tables)?;

        let p = pywr_core::parameters::ConstantScenarioParameterBuilder::new(name, values, &self.scenario_group);

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<ConstantScenarioParameterV1> for ConstantScenarioParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: ConstantScenarioParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let values = try_convert_values(&meta.name, v1.values, v1.external, v1.table)?;

        let p = Self {
            meta,
            values,
            scenario_group: v1.scenario,
        };
        Ok(p)
    }
}

/// A parameter that takes the maximum of another Parameter and a constant value (threshold).
///
/// Each time-step it returns the current value of `parameter`, or `threshold` if that is larger.
/// The threshold defaults to 0, so by default the parameter stops a value going negative.
///
/// See also `MinParameter`.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct MaxParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value to compare with `threshold`.
    pub parameter: Metric,
    /// The lowest value the parameter returns. Leave it unset for 0.0.
    pub threshold: Option<f64>,
}

impl MaxParameter {
    pub const DEFAULT_THRESHOLD: f64 = 0.0;
}

#[cfg(feature = "core")]
impl MaxParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let idx = self.parameter.load(network, args, parent)?;
        let threshold = self.threshold.unwrap_or(Self::DEFAULT_THRESHOLD);
        let name = ParameterName::new(&self.meta.name, parent);

        let p = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::MaxParameterBuilder::before(name, idx, threshold),
            ParameterPhase::After => pywr_core::parameters::MaxParameterBuilder::after(name, idx, threshold),
            ParameterPhase::Both => pywr_core::parameters::MaxParameterBuilder::both(name, idx, threshold),
        };

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<MaxParameterV1> for MaxParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: MaxParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let parameter =
            try_convert_parameter_attr(&meta.name, "parameter", v1.parameter, parent_node, conversion_data)?;

        let p = Self {
            meta,
            parameter,
            threshold: v1.threshold,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// This parameter divides one Parameter by another.
///
/// # Examples
///
/// ```json
#[doc = include_str!("doc_examples/division.json")]
/// ```
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct DivisionParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value to divide, the numerator (or dividend).
    pub numerator: Metric,
    /// The value to divide by, the denominator (or divisor). It must not be zero.
    pub denominator: Metric,
}

impl DivisionParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        match self.denominator {
            Metric::Literal { value: 0.0 } => Err(vec![ParameterProblem::ZeroDenominator]),
            _ => Ok(()),
        }
    }
}

#[cfg(feature = "core")]
impl DivisionParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let n = self.numerator.load(network, args, parent)?;
        let d = self.denominator.load(network, args, parent)?;

        let name = ParameterName::new(&self.meta.name, parent);

        let builder = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::DivisionParameterBuilder::before(name, n, d),
            ParameterPhase::After => pywr_core::parameters::DivisionParameterBuilder::after(name, n, d),
            ParameterPhase::Both => pywr_core::parameters::DivisionParameterBuilder::both(name, n, d),
        };

        network.parameters().f64(Box::new(builder));
        Ok(())
    }
}

impl TryFromV1<DivisionParameterV1> for DivisionParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: DivisionParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let numerator =
            try_convert_parameter_attr(&meta.name, "numerator", v1.numerator, parent_node, conversion_data)?;
        let denominator =
            try_convert_parameter_attr(&meta.name, "denominator", v1.denominator, parent_node, conversion_data)?;

        let p = Self {
            meta,
            numerator,
            denominator,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// This parameter takes the minimum of another Parameter and a constant value (threshold).
///
/// # Examples
///
/// ```json
#[doc = include_str!("doc_examples/min.json")]
/// ```
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct MinParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value to compare with `threshold`.
    pub parameter: Metric,
    /// The highest value the parameter returns. Leave it unset for 0.0.
    pub threshold: Option<f64>,
}

impl MinParameter {
    pub const DEFAULT_THRESHOLD: f64 = 0.0;
}

#[cfg(feature = "core")]
impl MinParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.parameter.load(network, args, parent)?;
        let threshold = self.threshold.unwrap_or(Self::DEFAULT_THRESHOLD);
        let name = ParameterName::new(&self.meta.name, parent);

        let p = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::MinParameterBuilder::before(name, metric, threshold),
            ParameterPhase::After => pywr_core::parameters::MinParameterBuilder::after(name, metric, threshold),
            ParameterPhase::Both => pywr_core::parameters::MinParameterBuilder::both(name, metric, threshold),
        };

        network.parameters().f64(Box::new(p));
        Ok(())
    }
}

impl TryFromV1<MinParameterV1> for MinParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: MinParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let parameter =
            try_convert_parameter_attr(&meta.name, "parameter", v1.parameter, parent_node, conversion_data)?;

        let p = Self {
            meta,
            parameter,
            threshold: v1.threshold,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// A parameter that returns another value with its sign reversed.
///
/// Each time-step it returns the current value of `parameter` multiplied by -1.
///
/// See also `NegativeMaxParameter` and `NegativeMinParameter`, which also apply a threshold.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct NegativeParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value whose sign is reversed.
    pub parameter: Metric,
}

#[cfg(feature = "core")]
impl NegativeParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.parameter.load(network, args, parent)?;
        let name = ParameterName::new(&self.meta.name, parent);

        let p = match self.phase {
            ParameterPhase::Before => pywr_core::parameters::NegativeParameterBuilder::before(name, metric),
            ParameterPhase::After => pywr_core::parameters::NegativeParameterBuilder::after(name, metric),
            ParameterPhase::Both => pywr_core::parameters::NegativeParameterBuilder::both(name, metric),
        };

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<NegativeParameterV1> for NegativeParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: NegativeParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let parameter =
            try_convert_parameter_attr(&meta.name, "parameter", v1.parameter, parent_node, conversion_data)?;

        let p = Self {
            meta,
            parameter,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// This parameter takes the maximum of the negative of a metric and a constant value (threshold).
///
/// # Examples
///
/// ```json
#[doc = include_str!("doc_examples/negative_max.json")]
/// ```
/// In January this parameter returns 2, in February 4.
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct NegativeMaxParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value whose sign is reversed before it is compared with `threshold`.
    pub metric: Metric,
    /// The lowest value the parameter returns. Leave it unset for 0.0.
    pub threshold: Option<f64>,
}

impl NegativeMaxParameter {
    pub const DEFAULT_THRESHOLD: f64 = 0.0;
}

#[cfg(feature = "core")]
impl NegativeMaxParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.metric.load(network, args, parent)?;
        let threshold = self.threshold.unwrap_or(Self::DEFAULT_THRESHOLD);
        let name = ParameterName::new(&self.meta.name, parent);

        let p = match self.phase {
            ParameterPhase::Before => {
                pywr_core::parameters::NegativeMaxParameterBuilder::before(name, metric, threshold)
            }
            ParameterPhase::After => pywr_core::parameters::NegativeMaxParameterBuilder::after(name, metric, threshold),
            ParameterPhase::Both => pywr_core::parameters::NegativeMaxParameterBuilder::both(name, metric, threshold),
        };

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<NegativeMaxParameterV1> for NegativeMaxParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: NegativeMaxParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let parameter =
            try_convert_parameter_attr(&meta.name, "parameter", v1.parameter, parent_node, conversion_data)?;

        let p = Self {
            meta,
            metric: parameter,
            threshold: v1.threshold,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}

/// This parameter takes the minimum of the negative of a metric and a constant value (threshold).
///
/// # Examples
///
/// ```json
#[doc = include_str!("doc_examples/negative_min.json")]
/// ```
/// In January this parameter returns 1, in February 2.
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct NegativeMinParameter {
    pub meta: NamedMeta,
    /// When the value is calculated in each time-step: `"Before"` the flows are allocated, `"After"`
    /// they are allocated, or `"Both"`. Use `"After"` to read the flows of the time-step itself.
    pub phase: ParameterPhase,
    /// The value whose sign is reversed before it is compared with `threshold`.
    pub metric: Metric,
    /// The highest value the parameter returns. Leave it unset for 0.0.
    pub threshold: Option<f64>,
}

impl NegativeMinParameter {
    pub const DEFAULT_THRESHOLD: f64 = 0.0;
}

#[cfg(feature = "core")]
impl NegativeMinParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let metric = self.metric.load(network, args, parent)?;
        let threshold = self.threshold.unwrap_or(Self::DEFAULT_THRESHOLD);
        let name = ParameterName::new(&self.meta.name, parent);

        let p = match self.phase {
            ParameterPhase::Before => {
                pywr_core::parameters::NegativeMinParameterBuilder::before(name, metric, threshold)
            }
            ParameterPhase::After => pywr_core::parameters::NegativeMinParameterBuilder::after(name, metric, threshold),
            ParameterPhase::Both => pywr_core::parameters::NegativeMinParameterBuilder::both(name, metric, threshold),
        };

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<NegativeMinParameterV1> for NegativeMinParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: NegativeMinParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;
        let parameter =
            try_convert_parameter_attr(&meta.name, "parameter", v1.parameter, parent_node, conversion_data)?;

        let p = Self {
            meta,
            metric: parameter,
            threshold: v1.threshold,
            phase: ParameterPhase::Before,
        };
        Ok(p)
    }
}
