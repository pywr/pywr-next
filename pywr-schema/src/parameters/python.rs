#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::metric::{IndexMetric, Metric};
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::DynamicFloatValueType;
use crate::py_utils::PythonSource;
#[cfg(all(feature = "core", feature = "pyo3"))]
use crate::py_utils::{try_load_optional_py_args, try_load_optional_py_kwargs};
use crate::visit::{Reference, ReferenceMut, VisitMetrics, VisitPaths, VisitReferences};
#[cfg(all(feature = "core", feature = "pyo3"))]
use pyo3::{
    Bound, Python,
    prelude::{Py, PyAny, PyAnyMethods, PyModule},
};
#[cfg(all(feature = "core", feature = "pyo3"))]
use pywr_core::parameters::{ParameterName, PyClassParameterBuilder, PyFuncParameterBuilder};
use pywr_schema_macros::{PywrVisitAll, skip_serializing_none};
use schemars::JsonSchema;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

/// The type of Python object that is expected to be used in the parameter.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, Display, EnumDiscriminants, PywrVisitAll)]
#[serde(tag = "type", deny_unknown_fields)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(PythonObjectType))]
pub enum PythonObject {
    Class { class: String },
    Function { function: String },
}

#[cfg(all(feature = "core", feature = "pyo3"))]
impl PythonObject {
    fn load_object(&self, module: &Bound<PyModule>) -> Result<PyObj, SchemaError> {
        let obj = match &self {
            PythonObject::Class { class } => {
                let obj = module.getattr(class)?;
                PyObj::Class(obj.unbind())
            }
            PythonObject::Function { function } => {
                let func = module.getattr(function)?;
                PyObj::Function(func.unbind())
            }
        };

        Ok(obj)
    }
}

#[cfg(all(feature = "core", feature = "pyo3"))]
enum PyObj {
    Class(Py<PyAny>),
    Function(Py<PyAny>),
}

/// The expected return type of the Python parameter.
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, JsonSchema, Display, EnumIter)]
pub enum PythonReturnType {
    #[default]
    Float,
    Int,
    Dict,
}

/// A Parameter that uses a Python object for its calculations.
///
/// The user provides the name of an object in the module or file given by `source`. Typically,
/// this object will be a class or function the user has written. If a class is provided then it
/// is initialised with the positional and keyword arguments given in `args` and `kwargs`. If a
/// function is provided then it is called with the same arguments along with an `info` object.
/// The expected format and signature of the object are described in the custom parameters
/// chapter of the Pywr book.
///
/// In addition `metrics` and `indices` can be specified. These dependent values from the network
/// are provided to the calculation method of the Python object. This allows a custom Python
/// parameter to use information from the current network simulation (e.g. current storage volume,
/// other parameter value or index).
///
/// # Rust API
///
/// This parameter is loaded as a
/// [`PyClassParameter`](pywr_core::parameters::PyClassParameter) or a
/// [`PyFuncParameter`](pywr_core::parameters::PyFuncParameter); see the former for the
/// expected format and signature of the Python object.
///
/// Loading the parameter from its JSON definition:
///
/// ```
/// use pywr_schema::parameters::Parameter;
///
/// // Parameter JSON definition
/// // `my_parameter.py` should contain a Python class called `MyParameter`.
/// let data = r#"{
///     "type": "Python",
///     "meta": {
///         "name": "my-custom-calculation"
///     },
///     "source": {
///         "type": "Path",
///         "path": "my_parameter.py"
///     },
///     "object": {
///         "type": "Class",
///         "class": "MyParameter"
///     },
///     "args": [],
///     "kwargs": {},
///     "metrics": {
///         "a_keyword": {
///             "type": "Parameter",
///             "name": "another-parameter"
///         },
///         "volume": {
///             "type": "Node",
///             "name": "a-reservoir",
///             "attribute": "Volume"
///         }
///     }
/// }"#;
///
/// let parameter: Parameter = serde_json::from_str(data).unwrap();
/// ```
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PythonParameter {
    pub meta: NamedMeta,
    /// Where the Python code comes from: a `"Module"` to import by name, or a `"Path"` to a Python
    /// file.
    pub source: PythonSource,
    /// The type of Python object from the module to use. This is either a class or a function.
    pub object: PythonObject,
    /// The return type of the Python calculation. This is used to convert the Python return value
    /// to the appropriate type for the Parameter.
    #[serde(default)]
    pub return_type: PythonReturnType,
    /// Position arguments to pass to the object during setup.
    pub args: Option<Vec<Value>>,
    /// Keyword arguments to pass to the object during setup.
    pub kwargs: Option<HashMap<String, Value>>,
    /// Metric values to pass to the calculation method of the initialised object (i.e.
    /// values that the Python calculation is dependent on).
    pub metrics: Option<HashMap<String, Metric>>,
    /// Index values to pass to the calculation method of the initialised object (i.e.
    /// indices that the Python calculation is dependent on).
    pub indices: Option<HashMap<String, IndexMetric>>,
}

impl VisitMetrics for PythonParameter {
    fn visit_metrics<F: FnMut(&Metric)>(&self, visitor: &mut F) {
        if let Some(metrics) = &self.metrics {
            for metric in metrics.values() {
                visitor(metric);
            }
        }
    }

    fn visit_metrics_mut<F: FnMut(&mut Metric)>(&mut self, visitor: &mut F) {
        if let Some(metrics) = &mut self.metrics {
            for metric in metrics.values_mut() {
                visitor(metric);
            }
        }
    }
}

impl VisitReferences for PythonParameter {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        self.metrics.visit_references(visitor);
        self.indices.visit_references(visitor);
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        self.metrics.visit_references_mut(visitor);
        self.indices.visit_references_mut(visitor);
    }
}

impl VisitPaths for PythonParameter {
    fn visit_paths<F: FnMut(&Path)>(&self, visitor: &mut F) {
        match &self.source {
            PythonSource::Module { .. } => {}
            PythonSource::Path { path } => {
                visitor(path);
            }
        }

        self.visit_metrics(&mut |metric| {
            metric.visit_paths(visitor);
        });
    }

    fn visit_paths_mut<F: FnMut(&mut PathBuf)>(&mut self, visitor: &mut F) {
        match &mut self.source {
            PythonSource::Module { .. } => {}
            PythonSource::Path { path } => {
                visitor(path);
            }
        }
    }
}

impl PythonParameter {
    pub fn node_references(&self) -> HashMap<&str, &str> {
        HashMap::new()
    }
    pub fn parameters(&self) -> HashMap<&str, DynamicFloatValueType<'_>> {
        HashMap::new()
    }
}

#[cfg(all(feature = "core", not(feature = "pyo3")))]
impl PythonParameter {
    pub fn add_to_network(
        &self,
        _network: &mut pywr_core::network::NetworkBuilder,
        _args: &LoadArgs,
        _parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        Err(SchemaError::FeatureNotEnabled("pyo3".to_string()))
    }
}
#[cfg(all(feature = "core", feature = "pyo3"))]
impl PythonParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        Python::initialize();

        let object = Python::attach(|py| {
            let module = self.source.load_module(py, args.data_path)?;
            let obj = self.object.load_object(&module)?;

            Ok::<_, SchemaError>(obj)
        })?;

        let py_args = Python::attach(|py| try_load_optional_py_args(py, &self.args))?;
        let py_kwargs = Python::attach(|py| try_load_optional_py_kwargs(py, self.kwargs.as_ref()))?;

        let metrics = match &self.metrics {
            Some(metrics) => metrics
                .iter()
                .map(|(k, v)| Ok((k.to_string(), v.load(network, args, parent)?)))
                .collect::<Result<HashMap<_, _>, SchemaError>>()?,
            None => HashMap::new(),
        };

        let indices = match &self.indices {
            Some(indices) => indices
                .iter()
                .map(|(k, v)| Ok((k.to_string(), v.load(network, args, parent)?)))
                .collect::<Result<HashMap<_, _>, SchemaError>>()?,
            None => HashMap::new(),
        };

        match object {
            PyObj::Class(py_class) => {
                let mut builder = PyClassParameterBuilder::new(
                    ParameterName::new(&self.meta.name, parent),
                    py_class,
                    py_args,
                    py_kwargs,
                );

                for (k, m) in metrics.into_iter() {
                    builder.metric(&k, m);
                }

                for (k, v) in indices.into_iter() {
                    builder.index(&k, v);
                }

                match self.return_type {
                    PythonReturnType::Float => network.parameters().f64(Box::new(builder)),
                    PythonReturnType::Int => network.parameters().u64(Box::new(builder)),
                    PythonReturnType::Dict => network.parameters().multi(Box::new(builder)),
                };
            }
            PyObj::Function(py_function) => {
                let mut builder = PyFuncParameterBuilder::new(
                    ParameterName::new(&self.meta.name, parent),
                    py_function,
                    py_args,
                    py_kwargs,
                );

                for (k, m) in metrics.into_iter() {
                    builder.metric(&k, m);
                }

                for (k, v) in indices.into_iter() {
                    builder.index(&k, v);
                }

                match self.return_type {
                    PythonReturnType::Float => network.parameters().f64(Box::new(builder)),
                    PythonReturnType::Int => network.parameters().u64(Box::new(builder)),
                    PythonReturnType::Dict => network.parameters().multi(Box::new(builder)),
                };
            }
        };

        Ok(())
    }
}

#[cfg(test)]
#[cfg(all(feature = "core", feature = "pyo3"))]
mod tests {
    use crate::FileSystem;
    use crate::data_tables::LoadedTableCollection;
    use crate::network::{LoadArgs, NetworkSchema};
    use crate::parameters::python::PythonParameter;
    use crate::time_series::LoadedTimeSeriesCollection;
    use pyo3::Python;
    use pywr_core::models::ModelDomain;
    use pywr_core::network::NetworkBuilder;
    use pywr_core::test_utils::default_domain;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::PathBuf;

    #[test]
    fn test_python_float_parameter() {
        let mut py_fn = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        py_fn.push("tests/test_parameters.py");

        let data = json!(
            {
                "meta": {
                    "name": "my-float-parameter"
                },
                "source": {
                    "type": "Path",
                    "path": py_fn
                },
                "object": {
                    "type": "Class",
                    "class": "FloatParameter"
                },
                "args": [0, ],
                "kwargs": {},
            }
        )
        .to_string();

        // Init Python
        Python::initialize();
        // Load the schema ...
        let param: PythonParameter = serde_json::from_str(data.as_str()).unwrap();
        // ... add it to an empty network
        // this should trigger loading the module and extracting the class
        let domain: ModelDomain = default_domain();
        let schema = NetworkSchema::default();
        let mut network = NetworkBuilder::default();
        let tables = LoadedTableCollection::from_schema(None, &FileSystem, None).unwrap();
        let ts = LoadedTimeSeriesCollection::default();

        let args = LoadArgs {
            schema: &schema,
            data_path: None,
            tables: &tables,
            time_series: &ts,
            domain: &domain,
            inter_network_transfers: &[],
        };

        param.add_to_network(&mut network, &args, None).unwrap();

        let (network, _) = network.build(&domain, &HashMap::new()).unwrap();

        assert!(network.get_parameter_by_name(&"my-float-parameter".into()).is_some());
    }

    #[test]
    fn test_python_int_parameter() {
        let mut py_fn = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        py_fn.push("tests/test_parameters.py");

        let data = json!(
            {
                "meta": {
                    "name": "my-int-parameter"
                },
                "source": {
                    "type": "Path",
                    "path": py_fn
                },
                "return_type": "Int",
                "object": {
                    "type": "Class",
                    "class": "FloatParameter"
                },
                "args": [0, ],
                "kwargs": {},
            }
        )
        .to_string();

        // Init Python
        Python::initialize();
        // Load the schema ...
        let param: PythonParameter = serde_json::from_str(data.as_str()).unwrap();
        // ... add it to an empty network
        // this should trigger loading the module and extracting the class
        let domain: ModelDomain = default_domain();
        let schema = NetworkSchema::default();
        let mut network = NetworkBuilder::default();
        let tables = LoadedTableCollection::from_schema(None, &FileSystem, None).unwrap();
        let ts = LoadedTimeSeriesCollection::default();

        let args = LoadArgs {
            schema: &schema,
            data_path: None,
            tables: &tables,
            time_series: &ts,
            domain: &domain,
            inter_network_transfers: &[],
        };

        param.add_to_network(&mut network, &args, None).unwrap();

        let (network, _) = network.build(&domain, &HashMap::new()).unwrap();

        assert!(
            network
                .get_index_parameter_by_name(&"my-int-parameter".into())
                .is_some()
        );
    }
}
