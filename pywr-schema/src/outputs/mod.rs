mod arrow_stream;
mod csv;
mod hdf;
mod memory;
mod parquet;
mod placeholder;

pub use self::csv::{CsvFormat, CsvMetricSet, CsvMetricSetType, CsvOutput};
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::validation::OutputProblem;
pub use arrow_stream::ArrowStreamOutput;
pub use hdf::Hdf5Output;
pub use memory::{
    MemoryAggregation, MemoryAggregationOrder, MemoryOutput, MemoryScenarioAggregation, ScenarioGroupAggregation,
};
pub use parquet::{ParquetCompression, ParquetOutput};
pub use placeholder::PlaceholderOutput;
#[cfg(feature = "core")]
pub use pywr_output_metadata::MetricColumnExtension;
pub use pywr_output_metadata::{
    METRIC_EXTENSION_NAME, MetricColumnMetadata, SCENARIO_GROUPS_KEY, SCENARIOS_KEY, ScenarioGroupMetadata,
    ScenarioMetadata, VERSION_KEY,
};
use pywr_schema_macros::{PywrFromAllOtherVariants, PywrIntoType, PywrVisitPaths, PywrVisitReferences};
use schemars::JsonSchema;
#[cfg(feature = "core")]
use std::path::Path;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

#[derive(
    serde::Deserialize,
    serde::Serialize,
    Debug,
    Clone,
    JsonSchema,
    PywrVisitPaths,
    PywrVisitReferences,
    Display,
    EnumDiscriminants,
    PywrFromAllOtherVariants,
    PywrIntoType,
)]
#[pywr_from_all_other_variants(files(
    "src/outputs/arrow_stream.rs",
    "src/outputs/csv.rs",
    "src/outputs/hdf.rs",
    "src/outputs/memory.rs",
    "src/outputs/parquet.rs",
    "src/outputs/placeholder.rs",
))]
#[serde(tag = "type")]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(OutputType))]
pub enum Output {
    ArrowStream(ArrowStreamOutput),
    CSV(CsvOutput),
    HDF5(Hdf5Output),
    Memory(Box<MemoryOutput>),
    Parquet(ParquetOutput),
    Placeholder(PlaceholderOutput),
}

impl Output {
    pub fn name(&self) -> &str {
        &self.meta().name
    }

    pub fn meta(&self) -> &NamedMeta {
        match self {
            Self::ArrowStream(o) => &o.meta,
            Self::CSV(o) => &o.meta,
            Self::HDF5(o) => &o.meta,
            Self::Memory(o) => &o.meta,
            Self::Parquet(o) => &o.meta,
            Self::Placeholder(o) => &o.meta,
        }
    }

    pub fn meta_mut(&mut self) -> &mut NamedMeta {
        match self {
            Self::ArrowStream(o) => &mut o.meta,
            Self::CSV(o) => &mut o.meta,
            Self::HDF5(o) => &mut o.meta,
            Self::Memory(o) => &mut o.meta,
            Self::Parquet(o) => &mut o.meta,
            Self::Placeholder(o) => &mut o.meta,
        }
    }
    pub fn is_placeholder(&self) -> bool {
        matches!(self, Self::Placeholder(_))
    }

    /// Validate the output's own fields, returning every problem found. See [`OutputProblem`].
    ///
    /// Only a memory output's aggregation is checked; see [`MemoryOutput::validate`].
    pub fn validate(&self) -> Result<(), Vec<OutputProblem>> {
        match self {
            Self::Memory(o) => o.validate(),
            Self::ArrowStream(_) | Self::CSV(_) | Self::HDF5(_) | Self::Parquet(_) | Self::Placeholder(_) => Ok(()),
        }
    }

    /// The file the output writes, relative to the output directory unless absolute; `None` for
    /// an output that writes no file.
    pub fn filename(&self) -> Option<&std::path::Path> {
        match self {
            Self::ArrowStream(o) => Some(&o.filename),
            Self::CSV(o) => Some(&o.filename),
            Self::HDF5(o) => Some(&o.filename),
            Self::Parquet(o) => Some(&o.filename),
            Self::Memory(_) | Self::Placeholder(_) => None,
        }
    }
}

#[cfg(feature = "core")]
impl Output {
    pub fn add_to_model(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        data_path: Option<&Path>,
        output_path: Option<&Path>,
    ) -> Result<(), SchemaError> {
        match self {
            Self::ArrowStream(o) => o.add_to_network(network, output_path),
            Self::CSV(o) => o.add_to_network(network, output_path),
            Self::HDF5(o) => o.add_to_network(network, output_path),
            Self::Memory(o) => o.add_to_network(network, data_path),
            Self::Parquet(o) => o.add_to_network(network, output_path),
            Self::Placeholder(o) => o.add_to_network(),
        }
    }
}
