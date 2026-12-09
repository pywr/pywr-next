use crate::digest::Checksum;
use crate::meta::NamedMeta;
use crate::visit::VisitPaths;
use pywr_schema_macros::skip_serializing_none;
use schemars::JsonSchema;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A dataset that is loaded using a user-defined Python function.
///
/// The Python function should take a single argument, which is the path to the dataset, and return
/// a PyArrow RecordBatch. The function can also take additional keyword arguments specified in the
/// `kwargs` field. The function should be defined in a Python module specified by the `module` field.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PythonTimeSeries {
    pub meta: NamedMeta,
    /// The Python module where the function is defined.
    pub module: String,
    /// The name of the function to call within the Python module.
    pub function: String,
    /// The name of the column that holds the dates and times. Leave it unset to use the first
    /// column, if it holds dates.
    pub time_col: Option<String>,
    /// Path to the dataset. If this is a relative path, it will be resolved relative to the provided data path.
    pub path: PathBuf,
    /// Keyword arguments to pass to the given load function.
    pub kwargs: Option<HashMap<String, serde_json::Value>>,
    /// Optional checksum to verify the dataset.
    pub checksum: Option<Checksum>,
}

impl VisitPaths for PythonTimeSeries {
    fn visit_paths<F: FnMut(&Path)>(&self, visitor: &mut F) {
        visitor(&self.path);
    }

    fn visit_paths_mut<F: FnMut(&mut PathBuf)>(&mut self, visitor: &mut F) {
        visitor(&mut self.path);
    }
}

#[cfg(all(feature = "core", not(feature = "pyo3")))]
mod core {
    use super::PythonTimeSeries;
    use crate::time_series::{LoadedTimeSeries, TimeSeriesError};
    use std::path::Path;

    impl PythonTimeSeries {
        pub fn load(&self, _data_path: Option<&Path>) -> Result<LoadedTimeSeries, TimeSeriesError> {
            Err(TimeSeriesError::PythonNotEnabled)
        }
    }
}

#[cfg(all(feature = "core", feature = "pyo3"))]
mod core {
    use super::PythonTimeSeries;
    use crate::FileSystem;
    use crate::time_series::load_py::{LoadModule, load_record_batch_from_py_callback};
    use crate::time_series::{LoadedTimeSeries, TimeSeriesError};
    use std::path::Path;

    impl PythonTimeSeries {
        pub fn load(&self, data_path: Option<&Path>) -> Result<LoadedTimeSeries, TimeSeriesError> {
            let fp = if self.path.is_absolute() {
                self.path.clone()
            } else if let Some(data_path) = data_path {
                data_path.join(self.path.as_path())
            } else {
                self.path.clone()
            };

            // Validate the checksum if provided
            if let Some(checksum) = &self.checksum {
                checksum.check(&FileSystem, &fp)?;
            }

            let kwargs = self.kwargs.clone().unwrap_or_default();

            let lt = load_record_batch_from_py_callback(
                LoadModule::Custom(self.module.clone()),
                &self.function,
                &fp,
                self.time_col.as_deref(),
                &None,
                &kwargs,
            )?;

            Ok(lt)
        }
    }
}
