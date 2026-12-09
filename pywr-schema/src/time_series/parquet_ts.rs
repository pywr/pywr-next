use crate::meta::NamedMeta;
use crate::{Checksum, VisitPaths};
use pywr_schema_macros::skip_serializing_none;
use schemars::JsonSchema;
use std::path::{Path, PathBuf};

/// A dataset that can be loaded using Apache Parquet.
///
/// This dataset is loaded using Apache Parquet. This is done using the Rust Parquet library to load
/// the dataset.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ParquetTimeSeries {
    pub meta: NamedMeta,
    /// The name of the column that holds the dates and times. Leave it unset to use the first
    /// column, if it holds dates.
    pub time_col: Option<String>,
    /// Path to the dataset. If this is a relative path, it will be resolved relative to the provided data path.
    pub path: PathBuf,
    /// Optional checksum to verify the dataset.
    pub checksum: Option<Checksum>,
}

impl VisitPaths for ParquetTimeSeries {
    fn visit_paths<F: FnMut(&Path)>(&self, visitor: &mut F) {
        visitor(&self.path);
    }

    fn visit_paths_mut<F: FnMut(&mut PathBuf)>(&mut self, visitor: &mut F) {
        visitor(&mut self.path);
    }
}

#[cfg(feature = "core")]
mod core {
    use super::ParquetTimeSeries;
    use crate::time_series::{LoadedTimeSeries, TimeSeriesError};
    use crate::{FileProvider, InputFile};
    use arrow::compute::concat_batches;
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use std::path::Path;

    impl ParquetTimeSeries {
        pub fn load(
            &self,
            files: &dyn FileProvider,
            data_path: Option<&Path>,
        ) -> Result<LoadedTimeSeries, TimeSeriesError> {
            let fp = if self.path.is_absolute() {
                self.path.clone()
            } else if let Some(data_path) = data_path {
                data_path.join(self.path.as_path())
            } else {
                self.path.clone()
            };

            // Validate the checksum if provided
            if let Some(checksum) = &self.checksum {
                checksum.check(files, &fp)?;
            }

            let file = files.open(&fp).map_err(|source| TimeSeriesError::IOError {
                source,
                path: fp.to_path_buf(),
            })?;

            let reader = match file {
                InputFile::Disk(file) => ParquetRecordBatchReaderBuilder::try_new(file).and_then(|b| b.build()),
                InputFile::Memory(cursor) => {
                    ParquetRecordBatchReaderBuilder::try_new(cursor.into_inner()).and_then(|b| b.build())
                }
            }
            .map_err(|e| TimeSeriesError::ParquetError {
                path: fp.to_path_buf(),
                source: e,
            })?;

            let record_batches: Vec<_> =
                reader
                    .collect::<Result<_, _>>()
                    .map_err(|source| TimeSeriesError::ArrowError {
                        path: fp.to_path_buf(),
                        source,
                    })?;

            let schema = record_batches
                .first()
                .ok_or_else(|| TimeSeriesError::ArrowError {
                    path: fp.to_path_buf(),
                    source: arrow::error::ArrowError::SchemaError("No record batches found".to_string()),
                })?
                .schema();

            let record_batch =
                concat_batches(&schema, record_batches.iter()).map_err(|source| TimeSeriesError::ArrowError {
                    path: fp.to_path_buf(),
                    source,
                })?;

            Ok(LoadedTimeSeries::new(record_batch, self.time_col.clone()))
        }
    }
}
