#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::error::{ComponentConversionError, ConversionError};
use crate::meta::NamedMeta;
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::{ConstantFloatVec, ConstantValue, ConversionData};
use crate::v1::{TryFromV1, TryIntoV2, try_convert_values};
use crate::validation::ParameterProblem;
use jiff::civil::Date;
#[cfg(feature = "core")]
use pywr_core::parameters::{ParameterName, WeeklyProfileError, WeeklyProfileValues};
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use pywr_v1_schema::parameters::{
    DailyProfileParameter as DailyProfileParameterV1, MonthInterpDay as MonthInterpDayV1,
    MonthlyProfileParameter as MonthlyProfileParameterV1, RbfProfileParameter as RbfProfileParameterV1,
    UniformDrawdownProfileParameter as UniformDrawdownProfileParameterV1,
    WeeklyProfileParameter as WeeklyProfileParameterV1,
};
use schemars::JsonSchema;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

/// Check that a profile's literal `values` number one of `allowed`. Values in a table are not
/// checked.
fn check_profile_length(values: &ConstantFloatVec, allowed: &'static [usize]) -> Result<(), Vec<ParameterProblem>> {
    match values {
        ConstantFloatVec::Literal { values } if !allowed.contains(&values.len()) => {
            Err(vec![ParameterProblem::ProfileValues {
                allowed,
                found: values.len(),
            }])
        }
        _ => Ok(()),
    }
}

/// A parameter that defines a daily profile over a year.
///
/// The values array should contain 366 values, one for each day of the year. If the array contains
/// 365 values, then a value for the 29th February (day 59, zero-based) is inserted as a copy of the
/// 28th February (day 58, zero-based). Any other length will result in an error.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct DailyProfileParameter {
    pub meta: NamedMeta,
    /// One value for each day of the year, 366 in all, from the 1st of January. With 365 values,
    /// the 29th of February takes the value of the 28th.
    pub values: ConstantFloatVec,
}

impl DailyProfileParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_profile_length(&self.values, &[365, 366])
    }
}

#[cfg(feature = "core")]
impl DailyProfileParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let mut values = self.values.load(args.tables)?;

        match values.len() {
            366 => {} // already correct
            365 => {
                // Insert value for 29th Feb as copy of 28th Feb (day 59, zero-based)
                let feb_28 = values[58];
                values.insert(59, feb_28);
            }
            _ => {
                return Err(SchemaError::DataLengthMismatch {
                    expected: 366,
                    found: values.len(),
                });
            }
        }

        let p = pywr_core::parameters::DailyProfileParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            values.try_into().expect("Failed to convert values to [f64; 366]"),
        );

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<DailyProfileParameterV1> for DailyProfileParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: DailyProfileParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let values = try_convert_values(&meta.name, v1.values, v1.external, v1.table_ref)?;

        let p = Self { meta, values };
        Ok(p)
    }
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Copy, Clone, Display, JsonSchema, PywrVisitAll, EnumIter)]
pub enum MonthlyInterpDay {
    First,
    Last,
}

#[cfg(feature = "core")]
impl From<MonthlyInterpDay> for pywr_core::parameters::MonthlyInterpDay {
    fn from(value: MonthlyInterpDay) -> Self {
        match value {
            MonthlyInterpDay::First => Self::First,
            MonthlyInterpDay::Last => Self::Last,
        }
    }
}

/// A parameter that repeats a profile of twelve values every year, one for each month.
///
/// The first value applies in January and the last in December. By default, the value is constant
/// through each month. Set `interp_day` to interpolate linearly between months instead: with
/// `"First"` each month's value applies on its first day, and with `"Last"` on its last day.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct MonthlyProfileParameter {
    pub meta: NamedMeta,
    /// Twelve values, one for each month from January to December.
    pub values: ConstantFloatVec,
    /// Whether to interpolate linearly between months: `"First"` if each value applies on the first
    /// day of its month, or `"Last"` if on the last day. Leave it unset for a value that is
    /// constant through each month.
    pub interp_day: Option<MonthlyInterpDay>,
}

impl MonthlyProfileParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_profile_length(&self.values, &[12])
    }
}

#[cfg(feature = "core")]
impl MonthlyProfileParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let values = self.values.load(args.tables)?;

        let values: [f64; 12] = values.try_into().map_err(|v: Vec<_>| SchemaError::DataLengthMismatch {
            expected: 12,
            found: v.len(),
        })?;

        let mut builder = pywr_core::parameters::MonthlyProfileParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            values,
        );

        if let Some(interp_day) = self.interp_day {
            builder.interp_day(interp_day.into());
        }

        network.parameters().f64(Box::new(builder));

        Ok(())
    }
}

impl From<MonthInterpDayV1> for MonthlyInterpDay {
    fn from(value: MonthInterpDayV1) -> Self {
        match value {
            MonthInterpDayV1::First => Self::First,
            MonthInterpDayV1::Last => Self::Last,
        }
    }
}

impl TryFromV1<MonthlyProfileParameterV1> for MonthlyProfileParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: MonthlyProfileParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;
        let interp_day = v1.interp_day.map(|id| id.into());

        let values = try_convert_values(&meta.name, v1.values.map(|v| v.to_vec()), v1.external, v1.table_ref)?;

        let p = Self {
            meta,
            values,
            interp_day,
        };
        Ok(p)
    }
}

/// A parameter that falls at a constant rate through the year, from 1 on a reset date, for use as a control curve.
///
/// On the reset date, set by `reset_day` and `reset_month` (1st of January by default),
/// the value is 1. It then falls by the same amount each day until the next reset date, when it
/// returns to 1. With `residual_days` unset the value has fallen to 0 by the end of the year.
/// Setting it to a number of days leaves that many days' share of the year in place, so the value
/// ends the year at `residual_days` divided by the days in the year. A licence that should be
/// used evenly through the year is a typical use.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct UniformDrawdownProfileParameter {
    pub meta: NamedMeta,
    /// The day of the month on which the value returns to 1. Leave it unset for the 1st.
    pub reset_day: Option<ConstantValue<u64>>,
    /// The month, from 1 for January to 12 for December, in which the value returns to 1. Leave it
    /// unset for January.
    pub reset_month: Option<ConstantValue<u64>>,
    /// The number of days' share of the year left at the end of the year, so the value ends the
    /// year at `residual_days` divided by the days in the year. Leave it unset for 0, so the value
    /// falls to 0.
    pub residual_days: Option<ConstantValue<u64>>,
}

impl UniformDrawdownProfileParameter {
    pub const DEFAULT_RESET_DAY: u64 = 1;
    pub const DEFAULT_RESET_MONTH: u64 = 1;
    pub const DEFAULT_RESIDUAL_DAYS: u64 = 0;

    /// Check that `reset_day` and `reset_month`, or their defaults, make a date, and that
    /// `residual_days` fits the `u8` core takes. A value in a table is not checked.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        let literal_or_default = |value: &Option<ConstantValue<u64>>, default| match value {
            None => Some(default),
            Some(ConstantValue::Literal { value }) => Some(*value),
            Some(ConstantValue::Table(_)) => None,
        };

        let mut problems = Vec::new();

        if let (Some(day), Some(month)) = (
            literal_or_default(&self.reset_day, Self::DEFAULT_RESET_DAY),
            literal_or_default(&self.reset_month, Self::DEFAULT_RESET_MONTH),
        ) {
            // Core finds the day in 2016, a leap year, so 29 February is a date.
            let is_date = match (i8::try_from(day), i8::try_from(month)) {
                (Ok(day), Ok(month)) => Date::new(2016, month, day).is_ok(),
                _ => false,
            };

            if !is_date {
                problems.push(ParameterProblem::NotADate { day, month });
            }
        }

        if let Some(ConstantValue::Literal { value }) = self.residual_days
            && u8::try_from(value).is_err()
        {
            problems.push(ParameterProblem::ResidualDaysTooLarge(value));
        }

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl UniformDrawdownProfileParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let reset_day = match &self.reset_day {
            Some(v) => v.load(args.tables)? as i8,
            None => Self::DEFAULT_RESET_DAY as i8,
        };
        let reset_month = match &self.reset_month {
            Some(v) => v.load(args.tables)? as i8,
            None => Self::DEFAULT_RESET_MONTH as i8,
        };
        let residual_days = match &self.residual_days {
            Some(v) => v.load(args.tables)? as u8,
            None => Self::DEFAULT_RESIDUAL_DAYS as u8,
        };

        let p = pywr_core::parameters::UniformDrawdownProfileParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            reset_day,
            reset_month,
            residual_days,
        );

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<UniformDrawdownProfileParameterV1> for UniformDrawdownProfileParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: UniformDrawdownProfileParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        Ok(Self {
            meta,
            reset_day: v1.reset_day.map(|v| v.into()),
            reset_month: v1.reset_month.map(|v| v.into()),
            residual_days: v1.residual_days.map(|v| v.into()),
        })
    }
}

/// Distance functions for radial basis function interpolation.
#[derive(
    serde::Deserialize, serde::Serialize, Debug, Copy, Clone, JsonSchema, PywrVisitAll, Display, EnumDiscriminants,
)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(RadialBasisFunctionType))]
pub enum RadialBasisFunction {
    Linear,
    Cubic,
    Quintic,
    ThinPlateSpline,
    Gaussian { epsilon: Option<f64> },
    MultiQuadric { epsilon: Option<f64> },
    InverseMultiQuadric { epsilon: Option<f64> },
}

#[cfg(feature = "core")]
impl RadialBasisFunction {
    /// Convert the schema representation of the RBF into `pywr_core` type.
    ///
    /// If required this will estimate values of from the provided points.
    fn into_core_rbf(self, points: &[(u32, f64)]) -> Result<pywr_core::parameters::RadialBasisFunction, SchemaError> {
        let rbf = match self {
            Self::Linear => pywr_core::parameters::RadialBasisFunction::Linear,
            Self::Cubic => pywr_core::parameters::RadialBasisFunction::Cubic,
            Self::Quintic => pywr_core::parameters::RadialBasisFunction::Quintic,
            Self::ThinPlateSpline => pywr_core::parameters::RadialBasisFunction::ThinPlateSpline,
            Self::Gaussian { epsilon } => {
                let epsilon = match epsilon {
                    Some(e) => e,
                    None => estimate_epsilon(points).ok_or(SchemaError::RbfEpsilonEstimation)?,
                };

                pywr_core::parameters::RadialBasisFunction::Gaussian { epsilon }
            }
            Self::MultiQuadric { epsilon } => {
                let epsilon = match epsilon {
                    Some(e) => e,
                    None => estimate_epsilon(points).ok_or(SchemaError::RbfEpsilonEstimation)?,
                };

                pywr_core::parameters::RadialBasisFunction::MultiQuadric { epsilon }
            }
            Self::InverseMultiQuadric { epsilon } => {
                let epsilon = match epsilon {
                    Some(e) => e,
                    None => estimate_epsilon(points).ok_or(SchemaError::RbfEpsilonEstimation)?,
                };

                pywr_core::parameters::RadialBasisFunction::InverseMultiQuadric { epsilon }
            }
        };

        Ok(rbf)
    }
}

/// Compute an estimate for epsilon.
///
/// If there `points` is empty then `None` is returned.
#[cfg(feature = "core")]
fn estimate_epsilon(points: &[(u32, f64)]) -> Option<f64> {
    if points.is_empty() {
        return None;
    }

    // SAFETY: Above check that points is non-empty should make these unwraps safe.
    let x_min = points.iter().map(|(x, _)| *x).min().unwrap();
    let x_max = points.iter().map(|(x, _)| *x).max().unwrap();
    let y_min = points.iter().map(|(_, y)| *y).reduce(f64::min).unwrap();
    let y_max = points.iter().map(|(_, y)| *y).reduce(f64::max).unwrap();

    let mut x_range = x_max - x_min;
    if x_range == 0 {
        x_range = 1;
    }
    let mut y_range = y_max - y_min;
    if y_range == 0.0 {
        y_range = 1.0;
    }

    Some((x_range as f64 * y_range).powf(1.0 / points.len() as f64))
}

/// Settings for a variable RBF profile.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Copy, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct RbfProfileVariableSettings {
    /// Is this parameter an active variable?
    pub is_active: bool,
    /// Optional maximum number of days that the interpolation points can be moved from their
    ///  original position. If this is `None` then the points can not be moved from their
    ///  original day of the year.
    pub days_of_year_range: Option<u32>,
    /// Optional upper bound for the value of each interpolation point. If this is `None` then
    ///  there is no upper bound.
    pub value_upper_bounds: Option<f64>,
    /// Optional lower bound for the value of each interpolation point. If this is `None` then
    ///  the lower bound is zero.
    pub value_lower_bounds: Option<f64>,
}

impl RbfProfileVariableSettings {
    pub const DEFAULT_VALUE_LOWER_BOUNDS: f64 = 0.0;
}

#[cfg(feature = "core")]
impl From<RbfProfileVariableSettings> for pywr_core::parameters::RbfProfileVariableConfig {
    fn from(settings: RbfProfileVariableSettings) -> Self {
        Self::new(
            settings.days_of_year_range,
            settings.value_upper_bounds.unwrap_or(f64::INFINITY),
            settings
                .value_lower_bounds
                .unwrap_or(RbfProfileVariableSettings::DEFAULT_VALUE_LOWER_BOUNDS),
        )
    }
}

/// A parameter that interpolates between a set of points using a radial basis function to
/// create a daily profile.
///
/// # JSON Examples
///
/// The example below shows the definition of a [`RbfProfileParameter`] in JSON.
///
/// ```json
#[doc = include_str!("doc_examples/rbf_1.json")]
/// ```
///
///  The example below shows the definition of a [`RbfProfileParameter`] in JSON with variable
///  settings defined. This settings determine how the interpolation points be modified by
///  external algorithms. See [`RbfProfileVariableSettings`] for more information.
///
/// ```json
#[doc = include_str!("doc_examples/rbf_2.json")]
/// ```
///
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct RbfProfileParameter {
    pub meta: NamedMeta,
    /// The points are the profile positions defined by an ordinal day of the year and a value.
    /// Radial basis function interpolation is used to create a daily profile from these points.
    pub points: Vec<(u32, f64)>,
    /// The distance function used for interpolation.
    pub function: RadialBasisFunction,
    /// Optional settings for configuring how the value of this parameter can be varied. This
    /// is used by, for example, external algorithms to optimise the value of the parameter.
    pub variable: Option<RbfProfileVariableSettings>,
}

impl RbfProfileParameter {
    /// Check that core can fit the profile: an `epsilon` it can use or estimate, and points that
    /// don't coincide.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        let mut problems = Vec::new();

        match self.function {
            RadialBasisFunction::Gaussian { epsilon }
            | RadialBasisFunction::MultiQuadric { epsilon }
            | RadialBasisFunction::InverseMultiQuadric { epsilon } => match epsilon {
                None if self.points.is_empty() => problems.push(ParameterProblem::NoPointsForEpsilon),
                // Every entry of the matrix would be 1, so it cannot be solved.
                Some(0.0) => problems.push(ParameterProblem::ZeroEpsilon),
                _ => {}
            },
            RadialBasisFunction::Linear
            | RadialBasisFunction::Cubic
            | RadialBasisFunction::Quintic
            | RadialBasisFunction::ThinPlateSpline => {}
        }

        // Points 0, 365 or 730 days apart give the matrix equal rows, so it cannot be solved.
        for (first, (day, _)) in self.points.iter().enumerate() {
            for (second, (other, _)) in self.points.iter().enumerate().skip(first + 1) {
                if matches!(day.abs_diff(*other), 0 | 365 | 730) {
                    problems.push(ParameterProblem::PointsCoincide { first, second });
                }
            }
        }

        if problems.is_empty() { Ok(()) } else { Err(problems) }
    }
}

#[cfg(feature = "core")]
impl RbfProfileParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let function = self.function.into_core_rbf(&self.points)?;

        let p = pywr_core::parameters::RbfProfileParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            self.points.clone(),
            function,
        );

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

impl TryFromV1<RbfProfileParameterV1> for RbfProfileParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: RbfProfileParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let points = v1.days_of_year.into_iter().zip(v1.values).collect();

        if v1.rbf_kwargs.contains_key("smooth") {
            return Err(Box::new(ComponentConversionError::Parameter {
                name: meta.name,
                attr: "smooth".to_string(),
                error: ConversionError::UnsupportedFeature {
                    feature: "The RBF `smooth` keyword argument is not supported.".to_string(),
                },
            }));
        }

        if v1.rbf_kwargs.contains_key("norm") {
            return Err(Box::new(ComponentConversionError::Parameter {
                name: meta.name,
                attr: "norm".to_string(),
                error: ConversionError::UnsupportedFeature {
                    feature: "The RBF `norm` keyword argument is not supported.".to_string(),
                },
            }));
        }

        // Parse any epsilon value; we expect a float here.
        let epsilon = if let Some(epsilon_value) = v1.rbf_kwargs.get("epsilon") {
            if let Some(epsilon_f64) = epsilon_value.as_f64() {
                Some(epsilon_f64)
            } else {
                return Err(Box::new(ComponentConversionError::Parameter {
                    name: meta.name,
                    attr: "epsilon".to_string(),
                    error: ConversionError::UnexpectedType {
                        expected: "float".to_string(),
                        actual: format!("{epsilon_value}"),
                    },
                }));
            }
        } else {
            None
        };

        let function = if let Some(function_value) = v1.rbf_kwargs.get("function") {
            if let Some(function_str) = function_value.as_str() {
                // Function kwarg is a string!
                match function_str {
                    "multiquadric" => RadialBasisFunction::MultiQuadric { epsilon },
                    "inverse" => RadialBasisFunction::InverseMultiQuadric { epsilon },
                    "gaussian" => RadialBasisFunction::Gaussian { epsilon },
                    "linear" => RadialBasisFunction::Linear,
                    "cubic" => RadialBasisFunction::Cubic,
                    "thin_plate" => RadialBasisFunction::ThinPlateSpline,
                    _ => {
                        return Err(Box::new(ComponentConversionError::Parameter {
                            name: meta.name,
                            attr: "rbf_kwargs".to_string(),
                            error: ConversionError::UnsupportedFeature {
                                feature: format!("Radial basis function `{function_str}` not supported."),
                            },
                        }));
                    }
                }
            } else {
                return Err(Box::new(ComponentConversionError::Parameter {
                    name: meta.name,
                    attr: "rbf_kwargs".to_string(),
                    error: ConversionError::UnexpectedType {
                        expected: "string".to_string(),
                        actual: format!("{function_value}"),
                    },
                }));
            }
        } else {
            // Default to multi-quadratic
            RadialBasisFunction::MultiQuadric { epsilon }
        };

        let p = Self {
            meta,
            points,
            function,
            variable: None, // v1 variable settings are not converted; see the migration guide.
        };

        Ok(p)
    }
}

#[derive(serde::Deserialize, serde::Serialize, Debug, Copy, Clone, JsonSchema, PywrVisitAll, Display, EnumIter)]
pub enum WeeklyInterpDay {
    First,
    Last,
}

#[cfg(feature = "core")]
impl From<WeeklyInterpDay> for pywr_core::parameters::WeeklyInterpDay {
    fn from(value: WeeklyInterpDay) -> Self {
        match value {
            WeeklyInterpDay::First => Self::First,
            WeeklyInterpDay::Last => Self::Last,
        }
    }
}

/// A parameter to handle a weekly profile of 52 or 53 weeks.
///
/// ## Interpolation notes
/// When the profile is interpolated, the following assumptions are made for a 52-week profile due to the missing
/// values on the 53<sup>rd</sup> week:
///  - when `interp_day` is First, the upper boundary in the 52<sup>nd</sup> and 53<sup>rd</sup> week is the
///    same (i.e. the value on 1<sup>st</sup> January)
///  - when `interp_day` is Last the 1<sup>st</sup> and last week will share the same lower bound (i.e. the
///    value on the last week).
///
/// This does apply to a 53-week profile.
///
/// # Examples
/// ## Without interpolation
/// This defines a piece-wise weekly profile. Each day of the same week has the same value:
/// ```json
/// {
///     "type": "WeeklyProfile",
///     "values": [0.4, 4, ... , 12]
/// }
/// ```
/// In the example above, the parameter returns `0.4` from 1<sup>st</sup> to 6<sup>th</sup> January
/// for week 1, `4` for the week 2 (7<sup>st</sup> to 13<sup>th</sup>) and so on.
///
/// ## Interpolation
/// ### interp_day = "First"
/// ```json
/// {
///     "type": "WeeklyProfile",
///     "values": [0.4, 4, 9, ... , 10, 12],
///     "interp_day": "First"
/// }
/// ```
/// This defines an interpolated profile where the values in the 1<sup>st</sup> week are derived by
/// linearly interpolating between `0.4` and `4`, in the 2<sup>nd</sup> week between `4` and `9`.
/// The values in the last week are interpolated between `12` and `0.4` (i.e the value on 1<sup>st</sup>
/// January).
///
/// ### interp_day = "Last"
/// ```json
/// {
///     "type": "WeeklyProfile",
///     "values": [0.4, 4, 9, ... , 10, 12],
///     "interp_day": "Last"
/// }
/// ```
/// This defines an interpolated profile where the values in the 1<sup>st</sup> week are derived by
/// linearly interpolating between `12` and `0.4`, in the 2<sup>nd</sup> week between `0.4` and `4`.
/// The values in the last week are interpolated between `10` and `12` (i.e the value on 31<sup>st</sup>
/// December).
///
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct WeeklyProfileParameter {
    pub meta: NamedMeta,
    /// The weekly values, 52 or 53 of them. With 52, the 53<sup>rd</sup> week (from day 364, the
    /// 29<sup>th</sup> of December, or the 30<sup>th</sup> in a leap year) takes the value of the
    /// 52<sup>nd</sup>.
    pub values: ConstantFloatVec,
    /// Whether to interpolate linearly within each week: `"First"` if each value applies on the
    /// first day of its week, or `"Last"` if on the last day. Leave it unset for a value that is
    /// constant through each week.
    pub interp_day: Option<WeeklyInterpDay>,
}

impl WeeklyProfileParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_profile_length(&self.values, &[52, 53])
    }
}

#[cfg(feature = "core")]
impl WeeklyProfileParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let mut builder = pywr_core::parameters::WeeklyProfileParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            WeeklyProfileValues::try_from(self.values.load(args.tables)?.as_slice()).map_err(
                |err: WeeklyProfileError| SchemaError::LoadParameter {
                    name: self.meta.name.to_string(),
                    error: err.to_string(),
                },
            )?,
        );

        if let Some(interp_day) = self.interp_day {
            builder.interp_day(interp_day.into());
        }

        network.parameters().f64(Box::new(builder));

        Ok(())
    }
}

impl TryFromV1<WeeklyProfileParameterV1> for WeeklyProfileParameter {
    type Error = Box<ComponentConversionError>;

    fn try_from_v1(
        v1: WeeklyProfileParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let values = try_convert_values(&meta.name, v1.values, v1.external, v1.table_ref)?;

        // pywr 1 does not support interpolation
        let p = Self {
            meta,
            values,
            interp_day: None,
        };
        Ok(p)
    }
}

/// A parameter that defines a profile over a 24-hour period.
///
/// The values array should contain 24 values, one for each hour of the day.
///
/// # JSON Example
///
/// ```json
#[doc = include_str!("doc_examples/dirunal_1.json")]
/// ```

#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct DirunalProfileParameter {
    pub meta: NamedMeta,
    /// Twenty-four values, one for each hour of the day from midnight.
    pub values: ConstantFloatVec,
}

impl DirunalProfileParameter {
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        check_profile_length(&self.values, &[24])
    }
}

#[cfg(feature = "core")]
impl DirunalProfileParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        let values = self.values.load(args.tables)?;

        let values: [f64; 24] = values.try_into().map_err(|v: Vec<_>| SchemaError::DataLengthMismatch {
            expected: 24,
            found: v.len(),
        })?;

        let p = pywr_core::parameters::DiurnalProfileParameterBuilder::new(
            ParameterName::new(&self.meta.name, parent),
            values,
        );

        network.parameters().f64(Box::new(p));

        Ok(())
    }
}

#[cfg(all(test, feature = "core"))]
mod tests {
    use super::*;
    use crate::FileSystem;
    use crate::network::NetworkSchema;
    use crate::parameters::{ConstantFloatVec, Parameter};
    use pywr_core::models::ModelDomain;
    use pywr_core::network::NetworkBuilder;
    use pywr_core::test_utils::default_domain;

    #[test]
    fn add_to_model_with_366_values() {
        let meta = NamedMeta {
            name: "test".to_string(),
            comment: None,
            tags: Default::default(),
            provenance: None,
        };
        let values = ConstantFloatVec::Literal { values: vec![1.0; 366] };
        let param = DailyProfileParameter { meta, values };
        let domain: ModelDomain = default_domain();
        let network = NetworkSchema {
            parameters: Some(vec![Parameter::DailyProfile(param)]),
            ..Default::default()
        };

        let mut builder = NetworkBuilder::default();
        let result = network.add_to_network(&mut builder, &domain, &FileSystem, None, None, &[]);

        assert!(result.is_ok());
    }

    #[test]
    fn add_to_model_with_365_values_inserts_feb_29() {
        let meta = NamedMeta {
            name: "test".to_string(),
            comment: None,
            tags: Default::default(),
            provenance: None,
        };

        let values = vec![1.0; 365];
        let values = ConstantFloatVec::Literal { values };
        let param = DailyProfileParameter { meta, values };
        let domain: ModelDomain = default_domain();
        let network = NetworkSchema {
            parameters: Some(vec![Parameter::DailyProfile(param)]),
            ..Default::default()
        };

        let mut builder = NetworkBuilder::default();
        let result = network.add_to_network(&mut builder, &domain, &FileSystem, None, None, &[]);

        assert!(result.is_ok());
    }

    #[test]
    fn add_to_model_with_invalid_length_returns_error() {
        let meta = NamedMeta {
            name: "test".to_string(),
            comment: None,
            tags: Default::default(),
            provenance: None,
        };
        let values = ConstantFloatVec::Literal { values: vec![1.0; 364] };
        let param = DailyProfileParameter { meta, values };
        let domain: ModelDomain = default_domain();
        let network = NetworkSchema {
            parameters: Some(vec![Parameter::DailyProfile(param)]),
            ..Default::default()
        };

        let mut builder = NetworkBuilder::default();
        let result = network.add_to_network(&mut builder, &domain, &FileSystem, None, None, &[]);

        assert!(result.is_err());
    }
}
