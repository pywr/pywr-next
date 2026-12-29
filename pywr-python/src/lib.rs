mod exceptions;
mod solver_settings;

use crate::exceptions::{
    PyModelBuilderError, PyModelProblemBuildError, PyModelProblemEvaluateError, PyModelRunError,
    PyModelSchemaBuildError, PyModelSchemaReadError, PyMultiNetworkModelBuilderError,
    PyMultiNetworkModelProblemEvaluateError, PyMultiNetworkModelRunError, PyMultiNetworkModelSchemaBuildError,
    PyRecorderAggregationError,
};
use anyhow::anyhow;
use arrow::array::{Float64Builder, RecordBatch, StringBuilder, TimestampMillisecondBuilder, UInt64Builder};
use arrow::pyarrow::PyArrowType;
use jiff::civil::DateTime;
use log::info;
use pyo3::IntoPyObjectExt;
use pyo3::exceptions::{PyKeyError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PySlice, PyTuple, PyType};
use pywr_core::models::{
    Model, ModelResult, ModelTimings, MultiNetworkModel, MultiNetworkModelResult, MultiNetworkModelTimings,
};
use pywr_core::network::NetworkResult;
use pywr_core::network_variable_config::{NetworkVariableConfigError, VariableInfo};
use pywr_core::parameters::VariableParameterValues;
use pywr_core::parameters::{ParameterInfo, PyScenarioIndex, PyTimestep};
use pywr_core::problem::{Constraint, Evaluation, ModelProblem, MultiNetworkModelProblem, ObjectiveSense};
use pywr_core::recorders::{GroupedValues, LongFmtArrowRecord};
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
use pywr_core::solvers::MultiStateSolverConfig;
use pywr_core::solvers::SolverConfig;
#[cfg(feature = "ipm-ocl")]
use pywr_core::solvers::{ClIpmF32Settings, ClIpmF64Settings};
use pywr_runner_service::{install_interrupt_handler, install_log_router_with};
use pywr_schema::metric::Metric;
use pywr_schema::{
    ComponentConversionError, ConversionData, ConversionError, FileSystem, ModelSchema, MultiNetworkModelSchema,
    ProblemConfig, TryIntoV2,
};
use rayon::prelude::*;
use schemars::schema_for;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

/// Convert a Pywr v1.x JSON string to a Pywr v2.x schema.
#[pyfunction]
fn convert_model_from_v1_json_string(py: Python, data: &str) -> PyResult<Py<PyTuple>> {
    // Try to convert
    let (inner, errors) = ModelSchema::from_v1_str(data).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
    let schema = PyModelSchema { inner };

    let py_errors = errors
        .into_iter()
        .map(|e| e.into_pyobject(py))
        .collect::<Result<Vec<_>, _>>()?;

    Ok(PyTuple::new(py, &[schema.into_bound_py_any(py)?, py_errors.into_bound_py_any(py)?])?.unbind())
}

/// Convert a Pywr v1.x JSON string to a Pywr v2.x metric.
#[pyfunction]
fn convert_metric_from_v1_json_string(_py: Python, data: &str) -> PyResult<Metric> {
    let v1: pywr_v1_schema::parameters::ParameterValue =
        serde_json::from_str(data).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;

    let metric = v1
        .try_into_v2(None, &mut ConversionData::default())
        .map_err(|e: ConversionError| PyRuntimeError::new_err(e.to_string()))?;

    Ok(metric)
}

/// Export the Pywr schema to a JSON file at the given path.
#[pyfunction]
fn export_schema(_py: Python, out_path: PathBuf) -> PyResult<()> {
    let schema = schema_for!(ModelSchema);

    let contents = serde_json::to_string_pretty(&schema)
        .map_err(|e| PyRuntimeError::new_err(format!("Failed serialise Pywr schema: {}", e)))?;

    std::fs::write(out_path, contents)
        .map_err(|e| PyRuntimeError::new_err(format!("Failed to write schema file: {}", e)))?;

    Ok(())
}

/// The aggregated values of an output, one for each combination of the scenario groups that
/// its aggregation leaves unaggregated.
#[pyclass(name = "GroupedValues", frozen)]
struct PyGroupedValues {
    inner: GroupedValues,
}

#[pymethods]
impl PyGroupedValues {
    /// The names of the scenario groups that are not aggregated, in the order of the model's
    /// scenario domain. Empty when every group is aggregated.
    #[getter]
    fn groups(&self) -> Vec<String> {
        self.inner.groups().to_vec()
    }

    /// The scenario labels of each value, one for each of the unaggregated groups.
    #[getter]
    fn labels<'py>(&self, py: Python<'py>) -> PyResult<Vec<Bound<'py, PyTuple>>> {
        self.inner
            .values()
            .iter()
            .map(|value| PyTuple::new(py, value.labels()))
            .collect()
    }

    /// The scenario indices of each value, one for each of the unaggregated groups. These are
    /// the indices in the full group, even when only a subset of the group is simulated.
    #[getter]
    fn indices<'py>(&self, py: Python<'py>) -> PyResult<Vec<Bound<'py, PyTuple>>> {
        self.inner
            .values()
            .iter()
            .map(|value| PyTuple::new(py, value.indices()))
            .collect()
    }

    /// The values, in the order their first scenario was simulated.
    #[getter]
    fn values(&self) -> Vec<f64> {
        self.inner.values().iter().map(|value| value.value()).collect()
    }

    /// The values in a dictionary, keyed by the tuple of their scenario labels.
    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let dict = PyDict::new(py);
        for value in self.inner.values() {
            dict.set_item(PyTuple::new(py, value.labels())?, value.value())?;
        }
        Ok(dict)
    }

    fn __len__(&self) -> usize {
        self.inner.values().len()
    }

    fn __repr__(&self) -> String {
        format!(
            "<GroupedValues groups={:?} with {} values>",
            self.inner.groups(),
            self.inner.values().len()
        )
    }
}

#[pyclass(name = "NetworkResult", frozen)]
struct PyNetworkResult {
    inner: Arc<NetworkResult>,
}

#[pymethods]
impl PyNetworkResult {
    /// Get the aggregated value of a recorder by name, if it exists and can be aggregated.
    ///
    /// An output whose aggregation leaves any scenario group unaggregated has no single value;
    /// use `aggregated_values` for it.
    pub fn aggregated_value(&self, name: &str) -> PyResult<f64> {
        self.inner
            .results
            .get(name)
            .ok_or_else(|| PyKeyError::new_err(format!("Output `{}` not found in results", name)))
            .and_then(|r| Ok(r.aggregated_value().map_err(PyRecorderAggregationError::from)?))
    }

    /// Get the aggregated values of a recorder by name, if it exists and can be aggregated.
    ///
    /// There is one value for each combination of the scenario groups that the output's
    /// aggregation leaves unaggregated, or a single value when every group is aggregated.
    pub fn aggregated_values(&self, name: &str) -> PyResult<PyGroupedValues> {
        let result = self
            .inner
            .results
            .get(name)
            .ok_or_else(|| PyKeyError::new_err(format!("Output `{}` not found in results", name)))?;

        let inner = result.aggregated_values().map_err(PyRecorderAggregationError::from)?;

        Ok(PyGroupedValues { inner })
    }

    /// An iterator over the names of all available outputs.
    pub fn output_names(&self) -> Vec<String> {
        self.inner.results.keys().map(|k| k.to_string()).collect()
    }

    /// Return an output as an Arrow record batch.
    pub fn to_record_batch(&self, name: &str) -> PyResult<PyArrowType<RecordBatch>> {
        self.inner
            .results
            .get(name)
            .ok_or_else(|| PyKeyError::new_err(format!("Output `{}` not found in results", name)))
            .and_then(|r| {
                let schema = Arc::new(LongFmtArrowRecord::schema());

                let mut time_start = TimestampMillisecondBuilder::new();
                let mut time_end = TimestampMillisecondBuilder::new();
                let mut simulation_id = UInt64Builder::new();
                let mut label = StringBuilder::new();
                let mut metric_set = StringBuilder::new();
                let mut name = StringBuilder::new();
                let mut attribute = StringBuilder::new();
                let mut value = Float64Builder::new();

                for record in r.iter_long_fmt_records() {
                    let a_record: LongFmtArrowRecord = record
                        .try_into()
                        .map_err(|e| PyRuntimeError::new_err(format!("Failed to serialise record: {}", e)))?;
                    time_start.append_value(a_record.time_start);
                    time_end.append_value(a_record.time_end);
                    simulation_id.append_value(a_record.simulation_id);
                    label.append_value(a_record.label);
                    metric_set.append_value(a_record.metric_set);
                    name.append_value(a_record.name);
                    attribute.append_value(a_record.attribute);
                    value.append_value(a_record.value);
                }
                let record_batch = RecordBatch::try_new(
                    schema,
                    vec![
                        Arc::new(time_start.finish()),
                        Arc::new(time_end.finish()),
                        Arc::new(simulation_id.finish()),
                        Arc::new(label.finish()),
                        Arc::new(metric_set.finish()),
                        Arc::new(name.finish()),
                        Arc::new(attribute.finish()),
                        Arc::new(value.finish()),
                    ],
                )
                .map_err(|e| PyRuntimeError::new_err(format!("Failed to create record batch: {}", e)))?;

                Ok(PyArrowType(record_batch))
            })
    }
}

#[pyclass(name = "ModelTimings", frozen)]
pub struct PyModelTimings {
    inner: ModelTimings,
}

#[pymethods]
impl PyModelTimings {
    /// Total duration of the model run in seconds.
    #[getter]
    pub fn total_duration(&self) -> f64 {
        self.inner.total_duration()
    }

    #[getter]
    pub fn speed(&self) -> f64 {
        self.inner.speed()
    }

    fn __repr__(&self) -> String {
        format!(
            "<ModelTimings completed in {:.2} seconds with speed {:.2} time-steps/second>",
            self.total_duration(),
            self.speed()
        )
    }
}

#[pyclass(name = "ModelResult", frozen)]
struct PyModelResult {
    inner: ModelResult,
}

#[pymethods]
impl PyModelResult {
    #[getter]
    fn timings(&self) -> PyModelTimings {
        PyModelTimings {
            inner: self.inner.timings.clone(),
        }
    }
    #[getter]
    fn network_result(&self) -> PyNetworkResult {
        PyNetworkResult {
            inner: self.inner.network_result.clone(),
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "<ModelResult with {} recorder results; {} scenarios completed in {:.2} seconds with speed {:.2} time-steps/second>",
            self.inner.network_result.len(),
            self.inner.domain.scenarios().len(),
            self.inner.timings.total_duration(),
            self.inner.timings.speed()
        )
    }
}

#[pyclass(name = "MultiNetworkModelTimings", frozen)]
struct PyMultiNetworkModelTimings {
    inner: MultiNetworkModelTimings,
}

#[pymethods]
impl PyMultiNetworkModelTimings {
    /// Total duration of the model run in seconds.
    #[getter]
    fn total_duration(&self) -> f64 {
        self.inner.total_duration()
    }

    #[getter]
    fn speed(&self) -> f64 {
        self.inner.speed()
    }

    fn __repr__(&self) -> String {
        format!(
            "<MultiNetworkModelTimings completed in {:.2} seconds with speed {:.2} time-steps/second>",
            self.total_duration(),
            self.speed()
        )
    }
}

#[pyclass(name = "MultiNetworkModelResult", frozen)]
struct PyMultiNetworkModelResult {
    inner: MultiNetworkModelResult,
}

#[pymethods]
impl PyMultiNetworkModelResult {
    #[getter]
    fn timings(&self) -> PyMultiNetworkModelTimings {
        PyMultiNetworkModelTimings {
            inner: self.inner.timings.clone(),
        }
    }
    /// Get a reference to the results map.
    pub fn network_results(&self, name: &str) -> PyResult<PyNetworkResult> {
        self.inner
            .network_results
            .get(name)
            .ok_or_else(|| PyKeyError::new_err(format!("Network result `{}` not found", name)))
            .map(|r| PyNetworkResult { inner: r.clone() })
    }

    fn __repr__(&self) -> String {
        format!(
            "<MultiNetworkModelResult with {} network results; completed in {:.2} seconds with speed {:.2} time-steps/second>",
            self.inner.network_results.len(),
            self.inner.timings.total_duration(),
            self.inner.timings.speed()
        )
    }
}

#[pyclass(name = "Model", frozen)]
struct PyModel {
    inner: Model,
}

impl PyModel {
    /// The timings to collect, including the time spent in each component if `component_timings` is true.
    #[cfg_attr(
        not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
        allow(dead_code)
    )]
    fn timings(&self, component_timings: bool) -> ModelTimings {
        if component_timings {
            ModelTimings::new_with_component_timings(&self.inner)
        } else {
            ModelTimings::new_without_component_timings()
        }
    }

    /// Run a model using the specified solver unlocking the GIL
    #[cfg(any(feature = "clp", feature = "highs"))]
    fn run_allowing_threads_py<C>(
        &self,
        py: Python<'_>,
        solver_config: &C,
        component_timings: bool,
    ) -> PyResult<PyModelResult>
    where
        C: SolverConfig + Sync,
    {
        let timings = self.timings(component_timings);
        let inner = py
            .detach(|| self.inner.run_with_timings(solver_config, timings))
            .map_err(PyModelRunError::from)?;
        Ok(PyModelResult { inner })
    }

    /// Run a model using the specified multi solver unlocking the GIL
    #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
    fn run_multi_allowing_threads_py<C>(
        &self,
        py: Python<'_>,
        solver_config: &C,
        component_timings: bool,
    ) -> PyResult<PyModelResult>
    where
        C: MultiStateSolverConfig + Sync,
    {
        let timings = self.timings(component_timings);
        let inner = py
            .detach(|| self.inner.run_multi_scenario_with_timings(solver_config, timings))
            .map_err(PyModelRunError::from)?;
        Ok(PyModelResult { inner })
    }
}

#[pymethods]
impl PyModel {
    /// Run a model using the specified multi solver unlocking the GIL
    ///
    /// Set `component_timings` to collect and report the time spent in each component. This
    /// slows the run down.
    #[pyo3(signature = (solver_name, solver_kwargs=None, *, component_timings=false))]
    fn run(
        &self,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        py: Python<'_>,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        solver_name: &str,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        solver_kwargs: Option<&Bound<'_, PyDict>>,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        component_timings: bool,
    ) -> PyResult<PyModelResult> {
        match solver_name {
            #[cfg(feature = "clp")]
            "clp" => {
                let solver_config = solver_settings::build_clp_settings_py(solver_kwargs)?;
                self.run_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "cbc")]
            "cbc" => {
                let solver_config = solver_settings::build_cbc_settings_py(solver_kwargs)?;
                self.run_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "highs")]
            "highs" => {
                let solver_config = solver_settings::build_highs_settings_py(solver_kwargs)?;
                self.run_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "ipm-simd")]
            "ipm-simd" => {
                let solver_config = solver_settings::build_ipm_simd_settings_py(solver_kwargs)?;
                self.run_multi_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "ipm-ocl")]
            "clipm-f32" => self.run_multi_allowing_threads_py(py, &ClIpmF32Settings::default(), component_timings),

            #[cfg(feature = "ipm-ocl")]
            "clipm-f64" => self.run_multi_allowing_threads_py(py, &ClIpmF64Settings::default(), component_timings),
            _ => Err(PyRuntimeError::new_err(format!("Unknown solver: {solver_name}",))),
        }
    }
}

#[pyclass(name = "MultiNetworkModel", frozen)]
struct PyMultiNetworkModel {
    inner: MultiNetworkModel,
}

impl PyMultiNetworkModel {
    /// The timings to collect, including the time spent in each component if `component_timings` is true.
    #[cfg_attr(
        not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
        allow(dead_code)
    )]
    fn timings(&self, component_timings: bool) -> MultiNetworkModelTimings {
        if component_timings {
            MultiNetworkModelTimings::new_with_component_timings(&self.inner)
        } else {
            MultiNetworkModelTimings::new_without_component_timings(&self.inner)
        }
    }

    /// Run a model using the specified solver unlocking the GIL
    #[cfg(any(feature = "clp", feature = "highs"))]
    fn run_allowing_threads_py<C>(
        &self,
        py: Python<'_>,
        solver_config: &C,
        component_timings: bool,
    ) -> PyResult<PyMultiNetworkModelResult>
    where
        C: SolverConfig + Sync,
    {
        let timings = self.timings(component_timings);
        let inner = py
            .detach(|| self.inner.run_with_timings(solver_config, timings))
            .map_err(PyMultiNetworkModelRunError::from)?;
        Ok(PyMultiNetworkModelResult { inner })
    }

    /// Run a model using the specified multi solver unlocking the GIL
    #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
    fn run_multi_allowing_threads_py<C>(
        &self,
        py: Python<'_>,
        solver_config: &C,
        component_timings: bool,
    ) -> PyResult<PyMultiNetworkModelResult>
    where
        C: MultiStateSolverConfig + Sync,
    {
        let timings = self.timings(component_timings);
        let inner = py
            .detach(|| self.inner.run_multi_scenario_with_timings(solver_config, timings))
            .map_err(PyMultiNetworkModelRunError::from)?;
        Ok(PyMultiNetworkModelResult { inner })
    }
}

#[pymethods]
impl PyMultiNetworkModel {
    /// Run a model using the specified multi solver unlocking the GIL
    ///
    /// Set `component_timings` to collect and report the time spent in each component. This
    /// slows the run down.
    #[pyo3(signature = (solver_name, solver_kwargs=None, *, component_timings=false))]
    fn run(
        &self,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        py: Python<'_>,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        solver_name: &str,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        solver_kwargs: Option<&Bound<'_, PyDict>>,
        #[cfg_attr(
            not(any(feature = "clp", feature = "highs", feature = "ipm-simd", feature = "ipm-ocl")),
            allow(unused_variables)
        )]
        component_timings: bool,
    ) -> PyResult<PyMultiNetworkModelResult> {
        match solver_name {
            #[cfg(feature = "clp")]
            "clp" => {
                let solver_config = solver_settings::build_clp_settings_py(solver_kwargs)?;
                self.run_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "cbc")]
            "cbc" => {
                let solver_config = solver_settings::build_cbc_settings_py(solver_kwargs)?;
                self.run_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "highs")]
            "highs" => {
                let solver_config = solver_settings::build_highs_settings_py(solver_kwargs)?;
                self.run_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "ipm-simd")]
            "ipm-simd" => {
                let solver_config = solver_settings::build_ipm_simd_settings_py(solver_kwargs)?;
                self.run_multi_allowing_threads_py(py, &solver_config, component_timings)
            }
            #[cfg(feature = "ipm-ocl")]
            "clipm-f32" => self.run_multi_allowing_threads_py(py, &ClIpmF32Settings::default(), component_timings),

            #[cfg(feature = "ipm-ocl")]
            "clipm-f64" => self.run_multi_allowing_threads_py(py, &ClIpmF64Settings::default(), component_timings),
            _ => Err(PyRuntimeError::new_err(format!("Unknown solver: {solver_name}",))),
        }
    }
}

/// The result of evaluating a [`PyModelProblem`].
#[pyclass(name = "Evaluation", frozen)]
struct PyEvaluation {
    objectives: Vec<f64>,
    constraints: Vec<f64>,
    constraint_violations: Vec<f64>,
}

#[pymethods]
impl PyEvaluation {
    /// The objective values, in the order of the problem's objectives.
    #[getter]
    fn objectives(&self) -> Vec<f64> {
        self.objectives.clone()
    }

    /// The constraint values, in the order of the problem's constraints.
    #[getter]
    fn constraints(&self) -> Vec<f64> {
        self.constraints.clone()
    }

    /// The amount by which each constraint value is outside its bounds (zero if satisfied).
    #[getter]
    fn constraint_violations(&self) -> Vec<f64> {
        self.constraint_violations.clone()
    }

    /// Whether all the constraints are satisfied.
    #[getter]
    fn is_feasible(&self) -> bool {
        self.constraint_violations.iter().all(|v| *v <= 0.0)
    }

    fn __repr__(&self) -> String {
        format!(
            "<Evaluation objectives={:?} constraints={:?}>",
            self.objectives, self.constraints
        )
    }
}

/// An optimisation problem for a model.
#[pyclass(name = "ModelProblem", frozen)]
struct PyModelProblem {
    inner: ModelProblem,
}

/// A problem that can be evaluated by the Python bindings.
///
/// This is implemented by [`ModelProblem`] and [`MultiNetworkModelProblem`] so that their Python
/// classes can share the evaluation code.
trait EvaluateProblem: Sync {
    /// Evaluate the problem, converting any error to a Python exception.
    fn evaluate_py<C: SolverConfig>(
        &self,
        solver_config: &C,
        values_f64: &[f64],
        values_u64: &[u64],
    ) -> Result<Evaluation, PyErr>;

    /// The constraints of the problem, in order.
    fn constraints_py(&self) -> Vec<&Constraint>;
}

impl EvaluateProblem for ModelProblem {
    fn evaluate_py<C: SolverConfig>(
        &self,
        solver_config: &C,
        values_f64: &[f64],
        values_u64: &[u64],
    ) -> Result<Evaluation, PyErr> {
        Ok(self
            .evaluate(solver_config, values_f64, values_u64)
            .map_err(PyModelProblemEvaluateError::from)?)
    }

    fn constraints_py(&self) -> Vec<&Constraint> {
        self.constraints().iter().collect()
    }
}

impl EvaluateProblem for MultiNetworkModelProblem {
    fn evaluate_py<C: SolverConfig>(
        &self,
        solver_config: &C,
        values_f64: &[f64],
        values_u64: &[u64],
    ) -> Result<Evaluation, PyErr> {
        Ok(self
            .evaluate(solver_config, values_f64, values_u64)
            .map_err(PyMultiNetworkModelProblemEvaluateError::from)?)
    }

    fn constraints_py(&self) -> Vec<&Constraint> {
        self.constraints().iter().map(|c| c.constraint()).collect()
    }
}

fn to_py_evaluation(constraints: &[&Constraint], evaluation: Evaluation) -> PyEvaluation {
    let constraint_violations = constraints
        .iter()
        .zip(&evaluation.constraints)
        .map(|(constraint, value)| constraint.violation(*value))
        .collect();

    PyEvaluation {
        objectives: evaluation.objectives,
        constraints: evaluation.constraints,
        constraint_violations,
    }
}

/// Evaluate each set of variable values in parallel with the given solver, unlocking the GIL.
#[cfg(any(feature = "clp", feature = "cbc", feature = "highs"))]
fn evaluate_batch_with<P, C>(
    problem: &P,
    py: Python<'_>,
    solver_config: &C,
    values: &[(Vec<f64>, Vec<u64>)],
) -> PyResult<Vec<PyEvaluation>>
where
    P: EvaluateProblem,
    C: SolverConfig + Sync,
{
    let evaluations = py.detach(|| {
        values
            .par_iter()
            .map(|(values_f64, values_u64)| problem.evaluate_py(solver_config, values_f64, values_u64))
            .collect::<Result<Vec<_>, _>>()
    })?;

    let constraints = problem.constraints_py();
    Ok(evaluations
        .into_iter()
        .map(|e| to_py_evaluation(&constraints, e))
        .collect())
}

/// Evaluate each set of variable values in parallel with the named solver.
#[cfg_attr(
    not(any(feature = "clp", feature = "cbc", feature = "highs")),
    allow(unused_variables)
)]
fn evaluate_batch_py<P: EvaluateProblem>(
    problem: &P,
    py: Python<'_>,
    solver_name: &str,
    solver_kwargs: Option<&Bound<'_, PyDict>>,
    values: &[(Vec<f64>, Vec<u64>)],
) -> PyResult<Vec<PyEvaluation>> {
    match solver_name {
        #[cfg(feature = "clp")]
        "clp" => {
            let solver_config = solver_settings::build_clp_settings_py(solver_kwargs)?;
            evaluate_batch_with(problem, py, &solver_config, values)
        }
        #[cfg(feature = "cbc")]
        "cbc" => {
            let solver_config = solver_settings::build_cbc_settings_py(solver_kwargs)?;
            evaluate_batch_with(problem, py, &solver_config, values)
        }
        #[cfg(feature = "highs")]
        "highs" => {
            let solver_config = solver_settings::build_highs_settings_py(solver_kwargs)?;
            evaluate_batch_with(problem, py, &solver_config, values)
        }
        _ => Err(PyRuntimeError::new_err(format!(
            "Unknown or unsupported solver for problems: {solver_name}",
        ))),
    }
}

/// Evaluate a single set of variable values with the named solver.
fn evaluate_one_py<P: EvaluateProblem>(
    problem: &P,
    py: Python<'_>,
    values_f64: Vec<f64>,
    values_u64: Option<Vec<u64>>,
    solver_name: &str,
    solver_kwargs: Option<&Bound<'_, PyDict>>,
) -> PyResult<PyEvaluation> {
    let values = [(values_f64, values_u64.unwrap_or_default())];
    let mut evaluations = evaluate_batch_py(problem, py, solver_name, solver_kwargs, &values)?;
    evaluations
        .pop()
        .ok_or_else(|| PyRuntimeError::new_err("No evaluation was returned."))
}

/// Pair each set of f64 values with its set of u64 values, which default to empty.
fn pair_batch_values(
    values_f64: Vec<Vec<f64>>,
    values_u64: Option<Vec<Vec<u64>>>,
) -> PyResult<Vec<(Vec<f64>, Vec<u64>)>> {
    let values_u64 = match values_u64 {
        Some(values_u64) if values_u64.len() != values_f64.len() => {
            return Err(PyValueError::new_err(format!(
                "Expected {} sets of u64 values to match the f64 values, but received {}.",
                values_f64.len(),
                values_u64.len()
            )));
        }
        Some(values_u64) => values_u64,
        None => vec![Vec::new(); values_f64.len()],
    };

    Ok(values_f64.into_iter().zip(values_u64).collect())
}

fn bounds_py(bounds: Result<VariableParameterValues, NetworkVariableConfigError>) -> PyResult<(Vec<f64>, Vec<u64>)> {
    let bounds = bounds.map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))?;
    Ok((bounds.f64, bounds.u64))
}

/// Values of a variable that describe one thing, such as an RBF profile point.
#[pyclass(name = "ValueLink", frozen)]
struct PyValueLink {
    name: String,
    f64: Vec<usize>,
    u64: Vec<usize>,
}

#[pymethods]
impl PyValueLink {
    /// The name of the thing the values describe, such as `"point[0]"`.
    #[getter]
    fn name(&self) -> &str {
        &self.name
    }

    /// The positions of the linked values in the problem's f64 values.
    #[getter]
    fn f64(&self) -> Vec<usize> {
        self.f64.clone()
    }

    /// The positions of the linked values in the problem's u64 values.
    #[getter]
    fn u64(&self) -> Vec<usize> {
        self.u64.clone()
    }

    fn __repr__(&self) -> String {
        format!("<ValueLink {} f64={:?} u64={:?}>", self.name, self.f64, self.u64)
    }
}

/// A variable of an optimisation problem, and the position of its values.
#[pyclass(name = "ProblemVariable", frozen)]
struct PyProblemVariable {
    info: VariableInfo,
}

#[pymethods]
impl PyProblemVariable {
    /// The name of the variable parameter.
    #[getter]
    fn name(&self) -> &str {
        &self.info.parameter
    }

    /// The name of the network the parameter belongs to, or `None` for a single-network model.
    #[getter]
    fn network(&self) -> Option<&str> {
        self.info.network.as_deref()
    }

    /// The type of the variable config, such as `"MonthlyProfile"`.
    #[getter]
    fn config_type(&self) -> &str {
        self.info.config_type
    }

    /// The names of the groups of related variables this variable belongs to.
    #[getter]
    fn groups(&self) -> Vec<String> {
        self.info.metadata.groups.clone()
    }

    /// A description of what the variable controls, if one was given.
    #[getter]
    fn description(&self) -> Option<&str> {
        self.info.metadata.description.as_deref()
    }

    /// The positions of the variable's values in the problem's f64 values.
    #[getter]
    fn f64<'py>(&self, py: Python<'py>) -> Bound<'py, PySlice> {
        PySlice::new(py, self.info.f64.start as isize, self.info.f64.end as isize, 1)
    }

    /// The positions of the variable's values in the problem's u64 values.
    #[getter]
    fn u64<'py>(&self, py: Python<'py>) -> Bound<'py, PySlice> {
        PySlice::new(py, self.info.u64.start as isize, self.info.u64.end as isize, 1)
    }

    /// A label for each of the variable's f64 values, such as `"Jan"` or `"point[0].value"`.
    #[getter]
    fn f64_labels(&self) -> Vec<String> {
        self.info.values.f64_labels.clone()
    }

    /// A label for each of the variable's u64 values, such as `"point[0].day"`.
    #[getter]
    fn u64_labels(&self) -> Vec<String> {
        self.info.values.u64_labels.clone()
    }

    /// The links between the variable's values that describe one thing.
    #[getter]
    fn links(&self) -> Vec<PyValueLink> {
        self.info
            .values
            .links
            .iter()
            .map(|link| PyValueLink {
                name: link.name.clone(),
                f64: link.f64.clone(),
                u64: link.u64.clone(),
            })
            .collect()
    }

    fn __repr__(&self) -> String {
        match &self.info.network {
            Some(network) => format!(
                "<ProblemVariable {}/{} ({})>",
                network, self.info.parameter, self.info.config_type
            ),
            None => format!("<ProblemVariable {} ({})>", self.info.parameter, self.info.config_type),
        }
    }
}

fn describe_py(infos: Result<Vec<VariableInfo>, NetworkVariableConfigError>) -> PyResult<Vec<VariableInfo>> {
    infos.map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))
}

fn problem_variables_py(
    infos: Result<Vec<VariableInfo>, NetworkVariableConfigError>,
) -> PyResult<Vec<PyProblemVariable>> {
    Ok(describe_py(infos)?
        .into_iter()
        .map(|info| PyProblemVariable { info })
        .collect())
}

fn labels_f64_py(infos: Result<Vec<VariableInfo>, NetworkVariableConfigError>) -> PyResult<Vec<String>> {
    Ok(describe_py(infos)?
        .iter()
        .flat_map(|info| info.flat_f64_labels())
        .collect())
}

fn labels_u64_py(infos: Result<Vec<VariableInfo>, NetworkVariableConfigError>) -> PyResult<Vec<String>> {
    Ok(describe_py(infos)?
        .iter()
        .flat_map(|info| info.flat_u64_labels())
        .collect())
}

/// A dictionary from each group name to the variables in it, in the order the groups first appear.
fn variable_groups_py<'py>(
    py: Python<'py>,
    infos: Result<Vec<VariableInfo>, NetworkVariableConfigError>,
) -> PyResult<Bound<'py, PyDict>> {
    let mut groups: Vec<(String, Vec<PyProblemVariable>)> = Vec::new();

    for info in describe_py(infos)? {
        for group in &info.metadata.groups {
            let variable = PyProblemVariable { info: info.clone() };
            match groups.iter_mut().find(|(name, _)| name == group) {
                Some((_, variables)) => variables.push(variable),
                None => groups.push((group.clone(), vec![variable])),
            }
        }
    }

    let dict = PyDict::new(py);
    for (name, variables) in groups {
        dict.set_item(name, variables)?;
    }
    Ok(dict)
}

fn describe_json_py(infos: Result<Vec<VariableInfo>, NetworkVariableConfigError>) -> PyResult<String> {
    serde_json::to_string_pretty(&describe_py(infos)?).map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))
}

fn sense_py(sense: ObjectiveSense) -> &'static str {
    match sense {
        ObjectiveSense::Minimise => "Minimise",
        ObjectiveSense::Maximise => "Maximise",
    }
}

#[pymethods]
impl PyModelProblem {
    /// The number of f64 and u64 variable values required to evaluate the problem.
    #[getter]
    fn size(&self) -> PyResult<(usize, usize)> {
        self.inner
            .size()
            .map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))
    }

    /// The lower bounds of the f64 and u64 variable values.
    fn lower_bounds(&self) -> PyResult<(Vec<f64>, Vec<u64>)> {
        bounds_py(self.inner.lower_bounds())
    }

    /// The upper bounds of the f64 and u64 variable values.
    fn upper_bounds(&self) -> PyResult<(Vec<f64>, Vec<u64>)> {
        bounds_py(self.inner.upper_bounds())
    }

    /// The problem's variables, in the order of their values.
    #[getter]
    fn variables(&self) -> PyResult<Vec<PyProblemVariable>> {
        problem_variables_py(self.inner.describe_variables())
    }

    /// A label for each f64 value, of the form `name[label]`.
    #[getter]
    fn labels_f64(&self) -> PyResult<Vec<String>> {
        labels_f64_py(self.inner.describe_variables())
    }

    /// A label for each u64 value, of the form `name[label]`.
    #[getter]
    fn labels_u64(&self) -> PyResult<Vec<String>> {
        labels_u64_py(self.inner.describe_variables())
    }

    /// A dictionary from each group name to the variables in that group.
    fn variable_groups<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        variable_groups_py(py, self.inner.describe_variables())
    }

    /// The description of the problem's variables as a JSON string.
    ///
    /// The JSON mirrors the variable descriptions and its format is not yet stable.
    fn describe_json(&self) -> PyResult<String> {
        describe_json_py(self.inner.describe_variables())
    }

    /// The names of the outputs used as objectives.
    #[getter]
    fn objective_names(&self) -> Vec<String> {
        self.inner
            .objectives()
            .iter()
            .map(|o| o.recorder().to_string())
            .collect()
    }

    /// Whether each objective should be minimised (`"Minimise"`) or maximised (`"Maximise"`).
    #[getter]
    fn objective_senses(&self) -> Vec<&'static str> {
        self.inner.objectives().iter().map(|o| sense_py(o.sense())).collect()
    }

    /// The names of the outputs used as constraints.
    #[getter]
    fn constraint_names(&self) -> Vec<String> {
        self.inner
            .constraints()
            .iter()
            .map(|c| c.recorder().to_string())
            .collect()
    }

    /// The lower and upper bound of each constraint. A bound is `None` if it is not defined.
    #[getter]
    fn constraint_bounds(&self) -> Vec<(Option<f64>, Option<f64>)> {
        self.inner
            .constraints()
            .iter()
            .map(|c| (c.lower_bound(), c.upper_bound()))
            .collect()
    }

    /// Evaluate the problem with the given variable values.
    #[pyo3(signature = (values_f64, values_u64=None, solver_name="clp", solver_kwargs=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        values_f64: Vec<f64>,
        values_u64: Option<Vec<u64>>,
        solver_name: &str,
        solver_kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyEvaluation> {
        evaluate_one_py(&self.inner, py, values_f64, values_u64, solver_name, solver_kwargs)
    }

    /// Evaluate the problem with each set of variable values in parallel.
    ///
    /// The number of threads used can be controlled with the `RAYON_NUM_THREADS` environment variable.
    #[pyo3(signature = (values_f64, values_u64=None, solver_name="clp", solver_kwargs=None))]
    fn evaluate_batch(
        &self,
        py: Python<'_>,
        values_f64: Vec<Vec<f64>>,
        values_u64: Option<Vec<Vec<u64>>>,
        solver_name: &str,
        solver_kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Vec<PyEvaluation>> {
        let values = pair_batch_values(values_f64, values_u64)?;
        evaluate_batch_py(&self.inner, py, solver_name, solver_kwargs, &values)
    }

    fn __repr__(&self) -> String {
        format!(
            "<ModelProblem with {} objectives and {} constraints>",
            self.inner.objectives().len(),
            self.inner.constraints().len()
        )
    }
}

/// An optimisation problem for a multi-network model.
#[pyclass(name = "MultiNetworkModelProblem", frozen)]
struct PyMultiNetworkModelProblem {
    inner: MultiNetworkModelProblem,
}

#[pymethods]
impl PyMultiNetworkModelProblem {
    /// The number of f64 and u64 variable values required to evaluate the problem.
    #[getter]
    fn size(&self) -> PyResult<(usize, usize)> {
        self.inner
            .size()
            .map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))
    }

    /// The lower bounds of the f64 and u64 variable values.
    fn lower_bounds(&self) -> PyResult<(Vec<f64>, Vec<u64>)> {
        bounds_py(self.inner.lower_bounds())
    }

    /// The upper bounds of the f64 and u64 variable values.
    fn upper_bounds(&self) -> PyResult<(Vec<f64>, Vec<u64>)> {
        bounds_py(self.inner.upper_bounds())
    }

    /// The problem's variables, in the order of their values.
    #[getter]
    fn variables(&self) -> PyResult<Vec<PyProblemVariable>> {
        problem_variables_py(self.inner.describe_variables())
    }

    /// A label for each f64 value, of the form `name[label]`.
    #[getter]
    fn labels_f64(&self) -> PyResult<Vec<String>> {
        labels_f64_py(self.inner.describe_variables())
    }

    /// A label for each u64 value, of the form `name[label]`.
    #[getter]
    fn labels_u64(&self) -> PyResult<Vec<String>> {
        labels_u64_py(self.inner.describe_variables())
    }

    /// A dictionary from each group name to the variables in that group.
    fn variable_groups<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        variable_groups_py(py, self.inner.describe_variables())
    }

    /// The description of the problem's variables as a JSON string.
    ///
    /// The JSON mirrors the variable descriptions and its format is not yet stable.
    fn describe_json(&self) -> PyResult<String> {
        describe_json_py(self.inner.describe_variables())
    }

    /// The names of the outputs used as objectives.
    #[getter]
    fn objective_names(&self) -> Vec<String> {
        self.inner
            .objectives()
            .iter()
            .map(|o| o.objective().recorder().to_string())
            .collect()
    }

    /// The names of the networks of the outputs used as objectives.
    #[getter]
    fn objective_networks(&self) -> Vec<String> {
        self.inner
            .objectives()
            .iter()
            .map(|o| o.network().to_string())
            .collect()
    }

    /// Whether each objective should be minimised (`"Minimise"`) or maximised (`"Maximise"`).
    #[getter]
    fn objective_senses(&self) -> Vec<&'static str> {
        self.inner
            .objectives()
            .iter()
            .map(|o| sense_py(o.objective().sense()))
            .collect()
    }

    /// The names of the outputs used as constraints.
    #[getter]
    fn constraint_names(&self) -> Vec<String> {
        self.inner
            .constraints()
            .iter()
            .map(|c| c.constraint().recorder().to_string())
            .collect()
    }

    /// The names of the networks of the outputs used as constraints.
    #[getter]
    fn constraint_networks(&self) -> Vec<String> {
        self.inner
            .constraints()
            .iter()
            .map(|c| c.network().to_string())
            .collect()
    }

    /// The lower and upper bound of each constraint. A bound is `None` if it is not defined.
    #[getter]
    fn constraint_bounds(&self) -> Vec<(Option<f64>, Option<f64>)> {
        self.inner
            .constraints()
            .iter()
            .map(|c| (c.constraint().lower_bound(), c.constraint().upper_bound()))
            .collect()
    }

    /// Evaluate the problem with the given variable values.
    #[pyo3(signature = (values_f64, values_u64=None, solver_name="clp", solver_kwargs=None))]
    fn evaluate(
        &self,
        py: Python<'_>,
        values_f64: Vec<f64>,
        values_u64: Option<Vec<u64>>,
        solver_name: &str,
        solver_kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<PyEvaluation> {
        evaluate_one_py(&self.inner, py, values_f64, values_u64, solver_name, solver_kwargs)
    }

    /// Evaluate the problem with each set of variable values in parallel.
    ///
    /// The number of threads used can be controlled with the `RAYON_NUM_THREADS` environment variable.
    #[pyo3(signature = (values_f64, values_u64=None, solver_name="clp", solver_kwargs=None))]
    fn evaluate_batch(
        &self,
        py: Python<'_>,
        values_f64: Vec<Vec<f64>>,
        values_u64: Option<Vec<Vec<u64>>>,
        solver_name: &str,
        solver_kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<Vec<PyEvaluation>> {
        let values = pair_batch_values(values_f64, values_u64)?;
        evaluate_batch_py(&self.inner, py, solver_name, solver_kwargs, &values)
    }

    fn __repr__(&self) -> String {
        format!(
            "<MultiNetworkModelProblem with {} objectives and {} constraints>",
            self.inner.objectives().len(),
            self.inner.constraints().len()
        )
    }
}

/// The definition of an optimisation problem for a model.
#[pyclass(name = "ProblemConfig", frozen)]
struct PyProblemConfig {
    inner: ProblemConfig,
}

#[pymethods]
impl PyProblemConfig {
    /// Create a new problem config from a file path.
    #[classmethod]
    fn from_path(_cls: &Bound<'_, PyType>, path: PathBuf) -> PyResult<Self> {
        let inner = ProblemConfig::from_path(path)
            .map_err(|e| PyErr::new::<exceptions::SchemaReadError, _>(format!("{:?}", anyhow!(e))))?;
        Ok(Self { inner })
    }

    /// Create a new problem config from a JSON string.
    #[classmethod]
    fn from_json_string(_cls: &Bound<'_, PyType>, data: &str) -> PyResult<Self> {
        let inner = serde_json::from_str(data)
            .map_err(|e| PyErr::new::<exceptions::SchemaReadError, _>(format!("{:?}", anyhow!(e))))?;
        Ok(Self { inner })
    }

    /// Serialize the problem config to a JSON string.
    fn to_json_string(&self) -> PyResult<String> {
        let data = serde_json::to_string_pretty(&self.inner)
            .map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))?;
        Ok(data)
    }
}

#[pyclass(name = "ModelSchema")]
struct PyModelSchema {
    inner: ModelSchema,
}

#[pymethods]
impl PyModelSchema {
    #[new]
    fn new(title: &str, start: DateTime, end: DateTime) -> Self {
        let inner = ModelSchema::new(title, &start, &end);
        Self { inner }
    }

    /// Create a new schema object from a file path.
    #[classmethod]
    fn from_path(_cls: &Bound<'_, PyType>, path: PathBuf) -> PyResult<Self> {
        let inner = ModelSchema::from_path(path).map_err(PyModelSchemaReadError::from)?;
        Ok(Self { inner })
    }

    ///  Create a new schema object from a JSON string.
    #[classmethod]
    fn from_json_string(_cls: &Bound<'_, PyType>, data: &str) -> PyResult<Self> {
        let inner = ModelSchema::from_str(data).map_err(PyModelSchemaReadError::from)?;
        Ok(Self { inner })
    }

    /// Serialize the schema to a JSON string.
    fn to_json_string(&self) -> PyResult<String> {
        let data = serde_json::to_string_pretty(&self.inner)
            .map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))?;
        Ok(data)
    }

    /// Build the schema in to a Pywr model.
    #[pyo3(signature = (data_path=None, output_path=None))]
    fn build(&mut self, data_path: Option<PathBuf>, output_path: Option<PathBuf>) -> PyResult<PyModel> {
        let builder = self
            .inner
            .create_model_builder(&FileSystem, data_path.as_deref(), output_path.as_deref())
            .map_err(PyModelSchemaBuildError::from)?;
        let inner = builder.build().map_err(PyModelBuilderError::from)?;
        Ok(PyModel { inner })
    }

    /// Build the schema in to a Pywr model, and create an optimisation problem for it from the
    /// given problem config.
    #[pyo3(signature = (problem_config, data_path=None, output_path=None))]
    fn build_problem(
        &self,
        problem_config: PyRef<'_, PyProblemConfig>,
        data_path: Option<PathBuf>,
        output_path: Option<PathBuf>,
    ) -> PyResult<PyModelProblem> {
        let builder = self
            .inner
            .create_model_builder(&FileSystem, data_path.as_deref(), output_path.as_deref())
            .map_err(PyModelSchemaBuildError::from)?;
        let model = builder.build().map_err(PyModelBuilderError::from)?;
        let inner = problem_config
            .inner
            .build_model_problem(model)
            .map_err(PyModelProblemBuildError::from)?;
        Ok(PyModelProblem { inner })
    }
}

#[pyclass(name = "MultiNetworkModelSchema")]
struct PyMultiNetworkModelSchema {
    inner: MultiNetworkModelSchema,
}

#[pymethods]
impl PyMultiNetworkModelSchema {
    #[new]
    fn new(title: &str, start: DateTime, end: DateTime) -> Self {
        let inner = MultiNetworkModelSchema::new(title, &start, &end);
        Self { inner }
    }

    /// Create a new schema object from a file path.
    #[classmethod]
    fn from_path(_cls: &Bound<'_, PyType>, path: PathBuf) -> PyResult<Self> {
        let inner = MultiNetworkModelSchema::from_path(path).map_err(PyModelSchemaReadError::from)?;
        Ok(Self { inner })
    }

    ///  Create a new schema object from a JSON string.
    #[classmethod]
    fn from_json_string(_cls: &Bound<'_, PyType>, data: &str) -> PyResult<Self> {
        let inner = MultiNetworkModelSchema::from_str(data).map_err(PyModelSchemaReadError::from)?;
        Ok(Self { inner })
    }

    /// Serialize the schema to a JSON string.
    fn to_json_string(&self) -> PyResult<String> {
        let data = serde_json::to_string_pretty(&self.inner)
            .map_err(|e| PyRuntimeError::new_err(format!("{:?}", anyhow!(e))))?;
        Ok(data)
    }

    /// Build the schema in to a Pywr model.
    #[pyo3(signature = (data_path=None, output_path=None))]
    fn build(&mut self, data_path: Option<PathBuf>, output_path: Option<PathBuf>) -> PyResult<PyMultiNetworkModel> {
        let builder = self
            .inner
            .create_model_builder(&FileSystem, data_path.as_deref(), output_path.as_deref())
            .map_err(PyMultiNetworkModelSchemaBuildError::from)?;
        let inner = builder.build().map_err(PyMultiNetworkModelBuilderError::from)?;
        Ok(PyMultiNetworkModel { inner })
    }

    /// Build the schema in to a Pywr multi-network model, and create an optimisation problem for
    /// it from the given problem config.
    #[pyo3(signature = (problem_config, data_path=None, output_path=None))]
    fn build_problem(
        &self,
        problem_config: PyRef<'_, PyProblemConfig>,
        data_path: Option<PathBuf>,
        output_path: Option<PathBuf>,
    ) -> PyResult<PyMultiNetworkModelProblem> {
        let builder = self
            .inner
            .create_model_builder(&FileSystem, data_path.as_deref(), output_path.as_deref())
            .map_err(PyMultiNetworkModelSchemaBuildError::from)?;
        let model = builder.build().map_err(PyMultiNetworkModelBuilderError::from)?;
        let inner = problem_config
            .inner
            .build_multi_network_model_problem(model)
            .map_err(PyModelProblemBuildError::from)?;
        Ok(PyMultiNetworkModelProblem { inner })
    }
}

#[pyfunction]
fn run_server(py: Python<'_>, socket_name: &str) -> PyResult<()> {
    use pywr_runner_service::{RunnerServiceConfigBuilder, run_local_socket_server};

    fn py_check_signals() -> bool {
        Python::attach(|py| {
            // Check for Python signals (like KeyboardInterrupt)
            if let Err(error) = py.check_signals() {
                info!("Received signal, shutting down server: {}", error);
                true
            } else {
                false
            }
        })
    }

    install_interrupt_handler(py_check_signals);

    let config_builder = RunnerServiceConfigBuilder::new();

    let socket_name = socket_name.to_string();
    let config = config_builder.build();

    py.detach(|| run_local_socket_server(&socket_name, config).map_err(|e| PyRuntimeError::new_err(e.to_string())))
}

/// A Python module implemented in Rust.
#[pymodule]
#[pyo3(name = "_pywr")]
fn pywr(py: Python, m: &Bound<'_, PyModule>) -> PyResult<()> {
    let python_logger = pyo3_log::Logger::new(py, pyo3_log::Caching::LoggersAndLevels)?;
    install_log_router_with(Box::new(python_logger))
        .map_err(|_| PyRuntimeError::new_err("a global logger has already been installed"))?;

    m.add_function(wrap_pyfunction!(convert_model_from_v1_json_string, m)?)?;
    m.add_function(wrap_pyfunction!(convert_metric_from_v1_json_string, m)?)?;
    m.add_function(wrap_pyfunction!(export_schema, m)?)?;
    // m.add_function(wrap_pyfunction!(build_model_from_project_json, m)?)?;
    m.add_class::<PyModelSchema>()?;
    m.add_class::<PyMultiNetworkModelSchema>()?;
    m.add_class::<PyModel>()?;
    m.add_class::<PyModelResult>()?;
    m.add_class::<PyMultiNetworkModel>()?;
    m.add_class::<PyMultiNetworkModelResult>()?;
    m.add_class::<PyModelTimings>()?;
    m.add_class::<PyMultiNetworkModelTimings>()?;
    m.add_class::<PyNetworkResult>()?;
    m.add_class::<PyGroupedValues>()?;
    m.add_class::<PyProblemConfig>()?;
    m.add_class::<PyModelProblem>()?;
    m.add_class::<PyMultiNetworkModelProblem>()?;
    m.add_class::<PyEvaluation>()?;
    m.add_class::<PyProblemVariable>()?;
    m.add_class::<PyValueLink>()?;
    m.add_class::<Metric>()?;
    m.add_class::<PyTimestep>()?;
    m.add_class::<PyScenarioIndex>()?;
    m.add_class::<ParameterInfo>()?;

    // Runner service
    m.add_function(wrap_pyfunction!(run_server, m)?)?;

    // Error classes
    m.add_class::<ComponentConversionError>()?;
    m.add_class::<ConversionError>()?;

    // Exceptions
    m.add("PywrError", py.get_type::<exceptions::PywrError>())?;

    m.add("SchemaReadError", py.get_type::<exceptions::SchemaReadError>())?;
    m.add("SchemaBuildError", py.get_type::<exceptions::SchemaBuildError>())?;
    m.add(
        "MultiNetworkSchemaBuildError",
        py.get_type::<exceptions::MultiNetworkSchemaBuildError>(),
    )?;
    m.add("NetworkBuildError", py.get_type::<exceptions::NetworkBuildError>())?;
    m.add(
        "NetworkTransferError",
        py.get_type::<exceptions::NetworkTransferError>(),
    )?;

    m.add("SetupError", py.get_type::<exceptions::SetupError>())?;
    m.add("StepError", py.get_type::<exceptions::StepError>())?;
    m.add("FinaliseError", py.get_type::<exceptions::FinaliseError>())?;

    m.add("AggregationError", py.get_type::<exceptions::AggregationError>())?;
    m.add(
        "RecorderDoesNotSupportAggregation",
        py.get_type::<exceptions::RecorderDoesNotSupportAggregation>(),
    )?;

    m.add("ProblemBuildError", py.get_type::<exceptions::ProblemBuildError>())?;
    m.add(
        "ProblemEvaluateError",
        py.get_type::<exceptions::ProblemEvaluateError>(),
    )?;

    Ok(())
}
