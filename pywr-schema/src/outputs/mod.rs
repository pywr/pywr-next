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
pub use arrow_stream::ArrowStreamOutput;
pub use hdf::Hdf5Output;
pub use memory::{MemoryAggregation, MemoryAggregationOrder, MemoryOutput};
pub use parquet::{ParquetCompression, ParquetOutput};
pub use placeholder::PlaceholderOutput;
#[cfg(feature = "core")]
pub use pywr_output_metadata::MetricColumnExtension;
pub use pywr_output_metadata::{
    METRIC_EXTENSION_NAME, MetricColumnMetadata, SCENARIO_GROUPS_KEY, SCENARIOS_KEY, ScenarioGroupMetadata,
    ScenarioMetadata, VERSION_KEY,
};
use pywr_schema_macros::{PywrVisitPaths, PywrVisitReferences};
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
)]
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

    /// The file the output writes, relative to the output directory unless absolute; `None` for
    /// an output that writes no file. See [`normalise_filename`] to compare two outputs' files.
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

/// A file an output of a model writes, as the schema gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputFile {
    /// The network the output belongs to, in a multi-network model.
    pub network: Option<String>,
    /// The output's name.
    pub output: String,
    /// The file, relative to the output directory (a network's own, in a multi-network
    /// model) unless absolute.
    pub filename: std::path::PathBuf,
}

impl OutputFile {
    /// Whether the file would be written outside the output directory it is relative to; see
    /// [`escapes_output_directory`].
    pub fn escapes_output_directory(&self) -> bool {
        escapes_output_directory(&self.filename)
    }
}

impl std::fmt::Display for OutputFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the output `{}`", self.output)?;
        if let Some(network) = &self.network {
            write!(f, " of network `{network}`")?;
        }
        write!(f, " writes `{}`", self.filename.display())
    }
}

/// The files the outputs of `network` write, in the order they are listed.
pub(crate) fn output_files(network: &crate::NetworkSchema, network_name: Option<&str>) -> Vec<OutputFile> {
    network
        .outputs
        .iter()
        .flatten()
        .filter_map(|output| {
            Some(OutputFile {
                network: network_name.map(str::to_string),
                output: output.name().to_string(),
                filename: output.filename()?.to_path_buf(),
            })
        })
        .collect()
}

/// `filename` with its `.` components removed, so that `./flows.csv` and `flows.csv` compare
/// equal. `..` components are kept, as removing one is only correct if the directory before
/// it is not a link.
pub fn normalise_filename(filename: &std::path::Path) -> std::path::PathBuf {
    filename
        .components()
        .filter(|component| !matches!(component, std::path::Component::CurDir))
        .collect()
}

/// Whether `filename`, as an output's file, may be written outside the directory it is
/// relative to: it is absolute, starts at a root or drive, or has a `..` component. Any `..`
/// counts, since through a link even `results/../flows.csv` may lead elsewhere.
pub fn escapes_output_directory(filename: &std::path::Path) -> bool {
    filename.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)
        )
    })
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

#[cfg(test)]
mod tests {
    use super::{escapes_output_directory, normalise_filename};
    use crate::{ModelSchema, MultiNetworkModelSchema};
    use std::path::Path;

    #[test]
    fn finds_files_outside_the_output_directory() {
        for inside in ["flows.csv", "./flows.csv", "results/flows.csv"] {
            assert!(!escapes_output_directory(Path::new(inside)), "{inside}");
        }
        // Any `..` counts, even one that would come back in, since through a link it may not.
        for outside in ["../flows.csv", "results/../flows.csv", "/tmp/flows.csv"] {
            assert!(escapes_output_directory(Path::new(outside)), "{outside}");
        }
        assert!(escapes_output_directory(&std::env::temp_dir().join("flows.csv")));
        assert_eq!(normalise_filename(Path::new("./a/./b.csv")), Path::new("a/b.csv"));
        assert_eq!(normalise_filename(Path::new("a/../b.csv")), Path::new("a/../b.csv"));
    }

    fn network(filename: &str) -> serde_json::Value {
        serde_json::json!({
            "nodes": [],
            "edges": [],
            "metric_sets": [{"meta": {"name": "nodes"}}],
            "outputs": [
                {"meta": {"name": "flows"}, "type": "CSV", "format": "Long", "filename": filename, "metric_set": "nodes"},
                {"meta": {"name": "memory"}, "type": "Memory", "metric_set": "nodes"}
            ]
        })
    }

    #[test]
    fn lists_the_files_a_model_writes() {
        let time = serde_json::json!({ "start": "2021-01-01", "end": "2021-01-02", "timestep": { "type": "Days", "days": 1 } });
        let model: ModelSchema = serde_json::from_value(serde_json::json!({
            "metadata": { "title": "Outputs" },
            "time": time,
            "network": network("flows.csv"),
        }))
        .unwrap();
        let files = model.output_files();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].to_string(), "the output `flows` writes `flows.csv`");

        let multi: MultiNetworkModelSchema = serde_json::from_value(serde_json::json!({
            "metadata": { "title": "Outputs" },
            "time": time,
            "networks": [
                { "name": "upstream", "network": network("../flows.csv"), "transfers": [] },
                { "name": "on-disk", "network": "network.json", "transfers": [] }
            ],
        }))
        .unwrap();
        let files = multi.output_files();
        assert_eq!(files.len(), 1, "a network given by path is not read");
        assert_eq!(files[0].network.as_deref(), Some("upstream"));
        assert!(files[0].escapes_output_directory());
        assert_eq!(
            files[0].to_string(),
            "the output `flows` of network `upstream` writes `../flows.csv`"
        );
    }
}
