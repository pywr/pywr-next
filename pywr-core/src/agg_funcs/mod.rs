#[cfg(feature = "pyo3")]
mod py;

#[cfg(feature = "pyo3")]
pub use py::PyAggFunc;

use crate::recorders::PeriodValue;
use thiserror::Error;

/// Values collected for aggregation; stored inline (no heap allocation) for small numbers of values.
pub(crate) type AggValues<T> = smallvec::SmallVec<[T; 8]>;

#[derive(Error, Debug)]
pub enum AggFuncError {
    /// Error occurred in a Python aggregation function.
    #[cfg(feature = "pyo3")]
    #[error("Error in Python aggregation function '{object}'.")]
    PythonError {
        object: String,
        #[source]
        py_error: Box<pyo3::PyErr>,
    },
}

/// Aggregation functions that can be applied to a set of f64 values.
#[derive(Clone, Debug)]
pub enum AggFuncF64 {
    Sum,
    Mean,
    Product,
    Min,
    Max,
    CountNonZero,
    CountFunc {
        func: fn(f64) -> bool,
    },
    AnyNonZero {
        tolerance: f64,
    },
    /// The `q`-th percentile of the values, with `q` from 0 to 100.
    ///
    /// Between two values the percentile is interpolated linearly, as numpy's `percentile` does
    /// by default. Each value counts once, whatever the length of its time-step. The percentile
    /// of values that include a NaN, or of no values, is NaN.
    Percentile {
        q: f64,
    },
    #[cfg(feature = "pyo3")]
    Python(PyAggFunc),
}

/// The `q`-th percentile (0 to 100) of `values`, interpolated linearly between the two closest
/// ranks. `values` is reordered. The result is NaN if `values` is empty or holds a NaN.
fn percentile(values: &mut [f64], q: f64) -> f64 {
    if values.is_empty() || values.iter().any(|v| v.is_nan()) {
        return f64::NAN;
    }

    let rank = (values.len() - 1) as f64 * (q / 100.0).clamp(0.0, 1.0);
    let lower = rank.floor() as usize;
    let fraction = rank - lower as f64;

    let (_, &mut lower_value, above) = values.select_nth_unstable_by(lower, f64::total_cmp);

    if fraction == 0.0 {
        return lower_value;
    }

    // The next value by rank is the smallest of those above the lower one.
    let upper_value = above.iter().copied().min_by(f64::total_cmp).unwrap_or(lower_value);

    lower_value + fraction * (upper_value - lower_value)
}

impl AggFuncF64 {
    /// Calculate the aggregation of the given values.
    pub fn calc_period_values(&self, values: &[PeriodValue<f64>]) -> Option<f64> {
        match self {
            Self::Sum => Some(values.iter().map(|v| v.value).sum()),
            Self::Mean => {
                let ndays: f64 = values.iter().map(|v| v.duration.fractional_days()).sum();
                if ndays == 0.0 {
                    None
                } else {
                    let sum: f64 = values.iter().map(|v| v.value * v.duration.fractional_days()).sum();

                    Some(sum / ndays)
                }
            }
            Self::Product => Some(values.iter().map(|v| v.value).product()),
            Self::Min => values.iter().map(|v| v.value).min_by(|a, b| {
                a.partial_cmp(b)
                    .expect("Failed to calculate minimum of values containing a NaN.")
            }),
            Self::Max => values.iter().map(|v| v.value).max_by(|a, b| {
                a.partial_cmp(b)
                    .expect("Failed to calculate maximum of values containing a NaN.")
            }),
            Self::CountNonZero => {
                let count = values.iter().filter(|v| v.value != 0.0).count();
                Some(count as f64)
            }
            Self::CountFunc { func } => {
                let count = values.iter().filter(|v| func(v.value)).count();
                Some(count as f64)
            }
            Self::AnyNonZero { tolerance } => {
                let any = values.iter().any(|v| v.value.abs() > *tolerance);
                Some(any as u8 as f64)
            }
            Self::Percentile { q } => {
                if values.is_empty() {
                    None
                } else {
                    let mut vals: AggValues<f64> = values.iter().map(|v| v.value).collect();
                    Some(percentile(&mut vals, *q))
                }
            }
            #[cfg(feature = "pyo3")]
            Self::Python(py_func) => {
                let vals: Vec<f64> = values.iter().map(|v| v.value).collect();
                match py_func.call_f64(vals) {
                    Ok(result) => Some(result),
                    Err(e) => panic!("Error in Python aggregation function: {}", e),
                }
            }
        }
    }

    /// Calculate the aggregation of the given iterator of values.
    pub fn calc_iter_f64<'a, V>(&self, values: V) -> Result<f64, AggFuncError>
    where
        V: IntoIterator<Item = &'a f64>,
    {
        let agg_value = match self {
            Self::Sum => values.into_iter().sum(),
            Self::Mean => {
                // Count while summing so the result is correct for any iterator, not only
                // those that report an exact `size_hint`.
                let (total, count) = values
                    .into_iter()
                    .fold((0.0, 0usize), |(total, count), v| (total + *v, count + 1));
                if count == 0 { 0.0 } else { total / count as f64 }
            }
            Self::Max => {
                let mut total = f64::MIN;
                for v in values {
                    total = total.max(*v);
                }
                total
            }
            Self::Min => {
                let mut total = f64::MAX;
                for v in values {
                    total = total.min(*v);
                }
                total
            }
            Self::Product => values.into_iter().product(),
            Self::CountNonZero => {
                let count = values.into_iter().filter(|&v| *v != 0.0).count();
                count as f64
            }
            Self::CountFunc { func } => {
                let count = values.into_iter().filter(|&v| func(*v)).count();
                count as f64
            }
            Self::AnyNonZero { tolerance } => {
                let any = values.into_iter().any(|&v| v.abs() > *tolerance);
                any as u8 as f64
            }
            Self::Percentile { q } => {
                let mut vals: AggValues<f64> = values.into_iter().copied().collect();
                percentile(&mut vals, *q)
            }
            #[cfg(feature = "pyo3")]
            Self::Python(py_func) => {
                let vals: Vec<f64> = values.into_iter().cloned().collect();
                py_func.call_f64(vals)?
            }
        };

        Ok(agg_value)
    }
}

/// Aggregation functions for aggregated index parameters.
#[derive(Clone, Debug)]
pub enum AggFuncU64 {
    /// Sum of all values.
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
    #[cfg(feature = "pyo3")]
    Python(py::PyAggFunc),
}

impl AggFuncU64 {
    /// Calculate the aggregation of the given slice of values.
    pub fn calc_iter_u64<'a, V>(&self, values: V) -> Result<u64, AggFuncError>
    where
        V: IntoIterator<Item = &'a u64>,
    {
        let value = match self {
            AggFuncU64::Sum => values.into_iter().sum(),
            AggFuncU64::Product => values.into_iter().product(),
            AggFuncU64::Max => *values.into_iter().max().unwrap_or(&u64::MIN),
            AggFuncU64::Min => *values.into_iter().min().unwrap_or(&u64::MAX),
            AggFuncU64::Any => values.into_iter().any(|&b| b != 0) as u64,
            AggFuncU64::All => values.into_iter().all(|&b| b != 0) as u64,
            #[cfg(feature = "pyo3")]
            Self::Python(py_func) => {
                let vals: Vec<u64> = values.into_iter().cloned().collect();
                py_func.call_u64(vals)?
            }
        };

        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "pyo3")]
    use crate::agg_funcs::py;
    use crate::agg_funcs::{AggFuncF64, AggFuncU64};
    use float_cmp::assert_approx_eq;
    #[cfg(feature = "pyo3")]
    use pyo3::{
        Py, PyAny, Python,
        ffi::c_str,
        prelude::{PyAnyMethods, PyModule},
        types::{PyDict, PyTuple},
    };

    #[test]
    fn test_f64_sum() {
        let result = AggFuncF64::Sum.calc_iter_f64(&[1.0, 2.0, 3.0]).unwrap();
        assert_approx_eq!(f64, result, 6.0);
    }

    #[test]
    fn test_f64_product() {
        let result = AggFuncF64::Product.calc_iter_f64(&[2.0, 3.0, 4.0]).unwrap();
        assert_approx_eq!(f64, result, 24.0);
    }

    #[test]
    fn test_f64_mean() {
        let result = AggFuncF64::Mean.calc_iter_f64(&[2.0, 4.0, 6.0]).unwrap();
        assert_approx_eq!(f64, result, 4.0);
    }

    #[test]
    fn test_f64_min() {
        let result = AggFuncF64::Min.calc_iter_f64(&[5.0, 2.0, 8.0]).unwrap();
        assert_approx_eq!(f64, result, 2.0);
    }

    #[test]
    fn test_f64_max() {
        let result = AggFuncF64::Max.calc_iter_f64(&[5.0, 2.0, 8.0]).unwrap();
        assert_approx_eq!(f64, result, 8.0);
    }

    #[test]
    fn test_f64_empty_mean() {
        let result = AggFuncF64::Mean.calc_iter_f64(&[]).unwrap();
        assert_approx_eq!(f64, result, 0.0);
    }

    #[test]
    fn test_f64_any_nonzero_true() {
        let result = AggFuncF64::AnyNonZero { tolerance: 1e-6 }
            .calc_iter_f64(&[1e-5, 0.0, 0.0])
            .unwrap();
        assert_approx_eq!(f64, result, 1.0);
    }

    #[test]
    fn test_f64_any_nonzero_false() {
        let result = AggFuncF64::AnyNonZero { tolerance: 1e-6 }
            .calc_iter_f64(&[1e-7, 0.0, 0.0])
            .unwrap();
        assert_approx_eq!(f64, result, 0.0);
    }

    #[test]
    fn test_f64_percentile() {
        // Expected values from numpy.percentile (linear interpolation).
        let values = [7.0, 1.0, 3.0, 9.0, 5.0, 2.0];
        let cases = [
            (0.0, 1.0),
            (5.0, 1.25),
            (25.0, 2.25),
            (50.0, 4.0),
            (95.0, 8.5),
            (100.0, 9.0),
        ];
        for (q, expected) in cases {
            let result = AggFuncF64::Percentile { q }.calc_iter_f64(&values).unwrap();
            assert_approx_eq!(f64, result, expected);
        }
    }

    #[test]
    fn test_f64_percentile_single_and_repeated() {
        let result = AggFuncF64::Percentile { q: 30.0 }.calc_iter_f64(&[4.0]).unwrap();
        assert_approx_eq!(f64, result, 4.0);

        let result = AggFuncF64::Percentile { q: 50.0 }
            .calc_iter_f64(&[2.0, 2.0, 2.0, 1.0])
            .unwrap();
        assert_approx_eq!(f64, result, 2.0);
    }

    #[test]
    fn test_f64_percentile_nan_and_empty() {
        let result = AggFuncF64::Percentile { q: 50.0 }
            .calc_iter_f64(&[1.0, f64::NAN, 3.0])
            .unwrap();
        assert!(result.is_nan());

        let result = AggFuncF64::Percentile { q: 50.0 }.calc_iter_f64(&[]).unwrap();
        assert!(result.is_nan());
    }

    #[test]
    fn test_f64_percentile_period_values() {
        use crate::recorders::PeriodValue;
        use crate::timestep::PywrDuration;
        use jiff::civil::date;

        let start = date(2023, 1, 1).at(0, 0, 0, 0);
        let values: Vec<_> = [10.0, 40.0, 20.0, 30.0]
            .into_iter()
            .map(|v| PeriodValue::new(start, PywrDuration::from_days(1), v))
            .collect();

        let result = AggFuncF64::Percentile { q: 50.0 }.calc_period_values(&values).unwrap();
        assert_approx_eq!(f64, result, 25.0);

        assert!(AggFuncF64::Percentile { q: 50.0 }.calc_period_values(&[]).is_none());
    }

    #[test]
    fn test_u64_sum() {
        let result = AggFuncU64::Sum.calc_iter_u64(&[1u64, 2u64, 3u64]).unwrap();
        assert_eq!(result, 6u64);
    }

    #[test]
    fn test_u64_product() {
        let result = AggFuncU64::Product.calc_iter_u64(&[2u64, 3u64, 4u64]).unwrap();
        assert_eq!(result, 24u64);
    }

    #[test]
    fn test_u64_min() {
        let result = AggFuncU64::Min.calc_iter_u64(&[5u64, 2u64, 8u64]).unwrap();
        assert_eq!(result, 2u64);
    }

    #[test]
    fn test_u64_max() {
        let result = AggFuncU64::Max.calc_iter_u64(&[5u64, 2u64, 8u64]).unwrap();
        assert_eq!(result, 8u64);
    }

    #[test]
    fn test_u64_any_true() {
        let result = AggFuncU64::Any.calc_iter_u64(&[0u64, 0u64, 5u64]).unwrap();
        assert_eq!(result, 1u64);
    }

    #[test]
    fn test_u64_any_false() {
        let result = AggFuncU64::Any.calc_iter_u64(&[0u64, 0u64, 0u64]).unwrap();
        assert_eq!(result, 0u64);
    }

    #[test]
    fn test_u64_all_true() {
        let result = AggFuncU64::All.calc_iter_u64(&[1u64, 2u64, 3u64]).unwrap();
        assert_eq!(result, 1u64);
    }

    #[test]
    fn test_u64_all_false() {
        let result = AggFuncU64::All.calc_iter_u64(&[1u64, 0u64, 3u64]).unwrap();
        assert_eq!(result, 0u64);
    }

    /// Create a simple Python function that sums a list of values and adds an offset.
    #[cfg(feature = "pyo3")]
    fn make_py_sum_function() -> Py<PyAny> {
        Python::attach(|py| {
            let test_module = PyModule::from_code(
                py,
                c_str!(
                    r#"
def my_sum(values, offset):
    return sum(values) + offset
"#
                ),
                c_str!(""),
                c_str!(""),
            )
            .unwrap();

            test_module.getattr("my_sum").unwrap().into()
        })
    }

    #[test]
    #[cfg(feature = "pyo3")]
    fn test_f64_py() {
        Python::initialize();

        let py_func = make_py_sum_function();

        let args = Python::attach(|py| PyTuple::new(py, [5]).unwrap().unbind());
        let kwargs = Python::attach(|py| PyDict::new(py).unbind());

        let agg_func = AggFuncF64::Python(py::PyAggFunc::new(py_func, args, kwargs));

        let result = agg_func.calc_iter_f64(&[1.0, 2.0, 3.0]).unwrap();
        assert_approx_eq!(f64, result, 6.0 + 5.0);
    }

    #[test]
    #[cfg(feature = "pyo3")]
    fn test_u64_py() {
        Python::initialize();

        let py_func = make_py_sum_function();

        let args = Python::attach(|py| PyTuple::new(py, [5]).unwrap().unbind());
        let kwargs = Python::attach(|py| PyDict::new(py).unbind());

        let agg_func = AggFuncU64::Python(py::PyAggFunc::new(py_func, args, kwargs));

        let result = agg_func.calc_iter_u64(&[1u64, 2u64, 3u64]).unwrap();
        assert_eq!(result, 6u64 + 5u64);
    }
}
