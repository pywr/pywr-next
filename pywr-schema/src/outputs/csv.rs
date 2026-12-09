#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::visit::{Reference, ReferenceMut, VisitReferences};
#[cfg(feature = "core")]
use pywr_core::recorders::{CsvLongFmtOutputBuilder, CsvWideFmtOutputBuilder, RecorderBuilder};
use pywr_schema_macros::{PywrVisitPaths, PywrVisitReferences, skip_serializing_none};
use schemars::JsonSchema;
#[cfg(feature = "core")]
use std::num::NonZeroU32;
#[cfg(feature = "core")]
use std::path::Path;
use std::path::PathBuf;
use strum_macros::{Display, EnumDiscriminants, EnumIter, EnumString, IntoStaticStr};

#[derive(
    serde::Deserialize,
    serde::Serialize,
    Debug,
    Clone,
    Default,
    JsonSchema,
    PywrVisitPaths,
    PywrVisitReferences,
    Display,
    EnumIter,
)]
pub enum CsvFormat {
    Wide,
    #[default]
    Long,
}

#[derive(
    serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitPaths, Display, EnumDiscriminants,
)]
#[serde(untagged)]
#[strum_discriminants(derive(Display, IntoStaticStr, EnumString, EnumIter))]
#[strum_discriminants(name(CsvMetricSetType))]
pub enum CsvMetricSet {
    Single(String),
    Multiple(Vec<String>),
}

/// Written out rather than derived: a derive would walk the names as plain `String`s.
impl VisitReferences for CsvMetricSet {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        match self {
            Self::Single(metric_set) => visitor(Reference::MetricSet(metric_set)),
            Self::Multiple(metric_sets) => {
                for metric_set in metric_sets {
                    visitor(Reference::MetricSet(metric_set));
                }
            }
        }
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        match self {
            Self::Single(metric_set) => visitor(ReferenceMut::MetricSet(metric_set)),
            Self::Multiple(metric_sets) => {
                for metric_set in metric_sets {
                    visitor(ReferenceMut::MetricSet(metric_set));
                }
            }
        }
    }
}

/// Output data to a CSV file.
///
/// This output will write the output data to a CSV file. The output data is written in either
/// wide or long format. The wide format will write each metric to a separate column, while the
/// long format will write each metric to a separate row. The wide format is useful for small
/// numbers of metrics or scenarios, while the long format is useful for large numbers of metrics
/// or scenarios.
///
/// The long format supports either a single metric set or a list of metric sets. However,
/// the wide format only supports a single metric set.
///
/// # Rust API
///
/// For more details of the two formats see the
/// [`CsvLongFmtOutput`](pywr_core::recorders::CsvLongFmtOutput) and
/// [`CsvWideFmtOutput`](pywr_core::recorders::CsvWideFmtOutput) types.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitPaths, PywrVisitReferences)]
#[serde(deny_unknown_fields)]
pub struct CsvOutput {
    pub meta: NamedMeta,
    /// The file to write. A relative path is found in the output directory the model is run with.
    pub filename: PathBuf,
    /// The layout of the file: `"Long"`, with a row for each value, or `"Wide"`, with a column
    /// for each metric.
    pub format: CsvFormat,
    /// The metric set to write, or for the `"Long"` format a list of metric sets.
    pub metric_set: CsvMetricSet,
    /// The number of decimal places values are written with, in the `"Long"` format. Leave it
    /// unset to write values in full.
    pub decimal_places: Option<u32>,
}

#[cfg(feature = "core")]
impl CsvOutput {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        output_path: Option<&Path>,
    ) -> Result<(), SchemaError> {
        let filename = match (output_path, self.filename.is_relative()) {
            (Some(odir), true) => odir.join(&self.filename),
            _ => self.filename.to_path_buf(),
        };

        let recorder: Box<dyn RecorderBuilder> = match self.format {
            CsvFormat::Wide => match &self.metric_set {
                CsvMetricSet::Single(metric_set) => {
                    Box::new(CsvWideFmtOutputBuilder::new(&self.meta.name, filename, metric_set))
                }
                CsvMetricSet::Multiple(_) => {
                    return Err(SchemaError::MultipleMetricSetsNotSupported(
                        "Wide format CSV output requires a single `metric_set`".to_string(),
                    ));
                }
            },
            CsvFormat::Long => {
                let mut builder = CsvLongFmtOutputBuilder::new(
                    &self.meta.name,
                    filename,
                    self.decimal_places.and_then(NonZeroU32::new),
                );

                match &self.metric_set {
                    CsvMetricSet::Single(metric_set) => {
                        builder.metric_set(metric_set);
                    }
                    CsvMetricSet::Multiple(metric_sets) => {
                        for metric_set in metric_sets {
                            builder.metric_set(metric_set);
                        }
                    }
                }

                Box::new(builder)
            }
        };

        network.recorder(recorder);

        Ok(())
    }
}
