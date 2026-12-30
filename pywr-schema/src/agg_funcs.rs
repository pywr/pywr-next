#[cfg(feature = "core")]
use crate::SchemaError;
use crate::py_utils::PythonSource;
#[cfg(all(feature = "core", feature = "pyo3"))]
use crate::py_utils::{try_load_optional_py_args, try_load_optional_py_kwargs};
use crate::validation::ParameterProblem;
#[cfg(all(feature = "core", feature = "pyo3"))]
use pyo3::{Python, types::PyAnyMethods};
use pywr_schema_macros::PywrVisitAll;
use pywr_v1_schema::parameters::{AggFunc as AggFuncV1, IndexAggFunc as IndexAggFuncV1};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[cfg(feature = "core")]
use std::path::Path;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

/// An aggregation function implemented in Python.
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct PythonAggFunc {
    pub source: PythonSource,
    /// The name of the Python object from the module to use. This should be a callable object.
    pub object: String,
    /// Position arguments to pass to the object during setup.
    pub args: Option<Vec<serde_json::Value>>,
    /// Keyword arguments to pass to the object during setup.
    pub kwargs: Option<HashMap<String, serde_json::Value>>,
}

#[cfg(all(feature = "core", feature = "pyo3"))]
impl PythonAggFunc {
    /// Load the Python aggregation function.
    fn load(&self, data_path: Option<&Path>) -> Result<pywr_core::agg_funcs::PyAggFunc, SchemaError> {
        Python::initialize();

        let function = Python::attach(|py| {
            let module = self.source.load_module(py, data_path)?;
            let obj = module.getattr(&self.object)?;

            Ok::<_, SchemaError>(obj.unbind())
        })?;

        let args = Python::attach(|py| try_load_optional_py_args(py, &self.args))?;
        let kwargs = Python::attach(|py| try_load_optional_py_kwargs(py, self.kwargs.as_ref()))?;

        Ok(pywr_core::agg_funcs::PyAggFunc::new(function, args, kwargs))
    }
}

/// Settings for the [`AggFunc::AnyNonZero`] aggregation function.
#[derive(Deserialize, Serialize, Debug, Default, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct AnyNonZero {
    /// Values with an absolute value at or below this are counted as zero. Defaults to
    /// [`AnyNonZero::DEFAULT_TOLERANCE`].
    pub tolerance: Option<f64>,
}

impl AnyNonZero {
    pub const DEFAULT_TOLERANCE: f64 = 1e-6;
}

#[cfg(feature = "core")]
impl AnyNonZero {
    fn load(&self) -> Result<pywr_core::agg_funcs::AggFuncF64, SchemaError> {
        let tolerance = self.tolerance.unwrap_or(Self::DEFAULT_TOLERANCE);

        Ok(pywr_core::agg_funcs::AggFuncF64::AnyNonZero { tolerance })
    }
}

/// Settings for the [`AggFunc::Percentile`] aggregation function.
///
/// The percentile is interpolated linearly between the two closest ranks, as numpy's `percentile`
/// does by default, and each value counts once whatever the length of its time-step. Values that
/// include a NaN give NaN.
///
/// For a flow duration curve, the flow exceeded `p`% of the time is the `100 - p` percentile: Q95,
/// a low flow, is `q` of 5.
#[derive(Deserialize, Serialize, Debug, Clone, JsonSchema, PywrVisitAll)]
#[serde(deny_unknown_fields)]
pub struct Percentile {
    /// The percentile to calculate, from 0 (the minimum) to 100 (the maximum).
    pub q: f64,
}

/// Aggregation functions for float values.
///
/// This enum defines the possible aggregation functions that can be applied to float metrics.
/// They are mapped to the corresponding functions in the `pywr_core::agg_funcs::AggFuncF64` enum
/// when used in the core library.
#[derive(Deserialize, Serialize, Debug, Clone, Default, JsonSchema, PywrVisitAll, Display, EnumDiscriminants)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(AggFuncType))]
pub enum AggFunc {
    /// Sum of all values.
    #[default]
    Sum,
    /// Maximum value among all values.
    Max,
    /// Minimum value among all values.
    Min,
    /// Product of all values.
    Product,
    /// Mean of all values. Over time, each value is weighted by the length of its time-step.
    Mean,
    /// The number of values that are not exactly zero.
    CountNonZero,
    /// Returns 1 if any value is non-zero, within a tolerance, otherwise 0.
    AnyNonZero(AnyNonZero),
    /// The `q`-th percentile of the values, interpolated linearly between ranks.
    Percentile(Percentile),
    /// A function implemented in Python, called with the list of values.
    Python(PythonAggFunc),
}

impl AggFunc {
    /// Check that an `AnyNonZero` tolerance is not negative, which would count every value as non-zero.
    pub fn validate(&self) -> Result<(), Vec<ParameterProblem>> {
        match self {
            Self::AnyNonZero(AnyNonZero {
                tolerance: Some(tolerance),
            }) if *tolerance < 0.0 => Err(vec![ParameterProblem::NegativeTolerance]),
            Self::Percentile(Percentile { q }) if !(0.0..=100.0).contains(q) => {
                Err(vec![ParameterProblem::PercentileOutOfRange])
            }
            _ => Ok(()),
        }
    }
}

#[cfg(feature = "core")]
impl AggFunc {
    #[cfg_attr(not(feature = "pyo3"), allow(unused_variables))]
    pub fn load(&self, data_path: Option<&Path>) -> Result<pywr_core::agg_funcs::AggFuncF64, SchemaError> {
        match self {
            Self::Sum => Ok(pywr_core::agg_funcs::AggFuncF64::Sum),
            Self::Max => Ok(pywr_core::agg_funcs::AggFuncF64::Max),
            Self::Min => Ok(pywr_core::agg_funcs::AggFuncF64::Min),
            Self::Product => Ok(pywr_core::agg_funcs::AggFuncF64::Product),
            Self::Mean => Ok(pywr_core::agg_funcs::AggFuncF64::Mean),
            Self::CountNonZero => Ok(pywr_core::agg_funcs::AggFuncF64::CountNonZero),
            Self::AnyNonZero(agg_func) => Ok(agg_func.load()?),
            Self::Percentile(Percentile { q }) => Ok(pywr_core::agg_funcs::AggFuncF64::Percentile { q: *q }),
            #[cfg(feature = "pyo3")]
            Self::Python(py_func) => Ok(pywr_core::agg_funcs::AggFuncF64::Python(py_func.load(data_path)?)),
            #[cfg(not(feature = "pyo3"))]
            Self::Python(_) => Err(SchemaError::FeatureNotEnabled("pyo3".to_string())),
        }
    }
}
impl From<AggFuncV1> for AggFunc {
    fn from(v1: AggFuncV1) -> Self {
        match v1 {
            AggFuncV1::Sum => Self::Sum,
            AggFuncV1::Product => Self::Product,
            AggFuncV1::Max => Self::Max,
            AggFuncV1::Min => Self::Min,
        }
    }
}

/// Aggregation functions for index (integer) values.
///
/// This enum defines the possible aggregation functions that can be applied to index metrics.
/// They are mapped to the corresponding functions in the `pywr_core::agg_funcs::AggFuncU64` enum
/// when used in the core library.
#[derive(Deserialize, Serialize, Debug, Clone, Default, JsonSchema, PywrVisitAll, Display, EnumDiscriminants)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(IndexAggFuncType))]
pub enum IndexAggFunc {
    /// Sum of all values.
    #[default]
    Sum,
    /// Product of all values.
    Product,
    /// Minimum value among all values.
    Min,
    /// Maximum value among all values.
    Max,
    /// Returns 1 if any value is non-zero, otherwise 0.
    Any,
    /// Returns 1 if all values are non-zero, otherwise 0.
    All,
    /// A function implemented in Python, called with the list of values.
    Python(PythonAggFunc),
}

#[cfg(feature = "core")]
impl IndexAggFunc {
    #[cfg_attr(not(feature = "pyo3"), allow(unused_variables))]
    pub fn load(&self, data_path: Option<&Path>) -> Result<pywr_core::agg_funcs::AggFuncU64, SchemaError> {
        match self {
            Self::Sum => Ok(pywr_core::agg_funcs::AggFuncU64::Sum),
            Self::Product => Ok(pywr_core::agg_funcs::AggFuncU64::Product),
            Self::Max => Ok(pywr_core::agg_funcs::AggFuncU64::Max),
            Self::Min => Ok(pywr_core::agg_funcs::AggFuncU64::Min),
            Self::Any => Ok(pywr_core::agg_funcs::AggFuncU64::Any),
            Self::All => Ok(pywr_core::agg_funcs::AggFuncU64::All),
            #[cfg(feature = "pyo3")]
            Self::Python(py_func) => Ok(pywr_core::agg_funcs::AggFuncU64::Python(py_func.load(data_path)?)),
            #[cfg(not(feature = "pyo3"))]
            Self::Python(_) => Err(SchemaError::FeatureNotEnabled("pyo3".to_string())),
        }
    }
}

impl From<IndexAggFuncV1> for IndexAggFunc {
    fn from(v1: IndexAggFuncV1) -> Self {
        match v1 {
            IndexAggFuncV1::Sum => Self::Sum,
            IndexAggFuncV1::Product => Self::Product,
            IndexAggFuncV1::Max => Self::Max,
            IndexAggFuncV1::Min => Self::Min,
            IndexAggFuncV1::Any => Self::Any,
            IndexAggFuncV1::All => Self::All,
        }
    }
}
