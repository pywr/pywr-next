use super::{
    MetricSetState, Recorder, RecorderBuilder, RecorderBuilderError, RecorderFinalResult, RecorderFinaliseError,
    RecorderInternalState, RecorderMeta, RecorderSaveError, RecorderSetupError, Timestep, downcast_internal_state,
    downcast_internal_state_mut,
};
use crate::network::{MetricSetIndex, Network, ResolutionMaps};
use crate::recorders::RecorderSetupContext;
use crate::scenario::ScenarioIndex;
use crate::state::State;
use jiff::civil::DateTime;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::num::NonZeroU32;
use std::ops::Deref;
use std::path::PathBuf;
use thiserror::Error;

/// Errors returned by recorder saving.
#[derive(Error, Debug)]
pub enum CsvError {
    #[error("Metric set index `{index}` not found")]
    MetricSetIndexNotFound { index: MetricSetIndex },
    #[error("CSV error with file at `{path}`.")]
    CSVError {
        path: PathBuf,
        #[source]
        source: ::csv::Error,
    },
}

/// Output the values from a [`crate::recorders::MetricSet`] to a CSV file.
#[derive(Clone, Debug)]
pub struct CsvWideFmtOutput {
    meta: RecorderMeta,
    filename: PathBuf,
    metric_set_idx: MetricSetIndex,
}

struct Internal {
    writer: csv::Writer<File>,
}

impl CsvWideFmtOutput {
    fn write_values(&self, metric_set_states: &[Vec<MetricSetState>], internal: &mut Internal) -> Result<(), CsvError> {
        // The rows of each scenario's state.
        let scenario_rows = metric_set_states
            .iter()
            .map(|ms_scenario_states| {
                ms_scenario_states
                    .get(*self.metric_set_idx.deref())
                    .map(MetricSetState::current_rows)
                    .ok_or(CsvError::MetricSetIndexNotFound {
                        index: self.metric_set_idx,
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let row_count = scenario_rows.iter().map(|rows| rows.len()).max().unwrap_or(0);

        for row_index in 0..row_count {
            let mut row = Vec::new();

            for current_values in scenario_rows.iter().filter_map(|rows| rows.get(row_index)) {
                let values = current_values
                    .iter()
                    .map(|v| format!("{:.2}", v.value))
                    .collect::<Vec<_>>();

                // If the row is empty, add the start time
                if row.is_empty()
                    && let Some(first) = current_values.first()
                {
                    row.push(first.start.to_string())
                }

                row.extend(values);
            }

            // Only write
            if row.len() > 1 {
                internal.writer.write_record(row).map_err(|source| CsvError::CSVError {
                    path: self.filename.clone(),
                    source,
                })?;
            }
        }

        Ok(())
    }
}

impl Recorder for CsvWideFmtOutput {
    fn meta(&self) -> &RecorderMeta {
        &self.meta
    }
    fn setup(
        &self,
        context: RecorderSetupContext<'_>,
    ) -> Result<Option<Box<dyn RecorderInternalState>>, RecorderSetupError> {
        let domain = context.domain;
        let network = context.network;
        let mut writer = csv::Writer::from_path(&self.filename).map_err(|source| CsvError::CSVError {
            path: self.filename.clone(),
            source,
        })?;

        let mut names = vec![];
        let mut attributes = vec![];

        let metric_set =
            network
                .get_metric_set(self.metric_set_idx)
                .ok_or_else(|| RecorderSetupError::MetricSetIndexNotFound {
                    index: self.metric_set_idx,
                })?;

        for metric in metric_set.metrics() {
            let name = metric.name().to_string();
            let attribute = metric.attribute().to_string();

            // Add entries for each scenario
            names.push(name);
            attributes.push(attribute);
        }

        // These are the header rows in the CSV file; we start each
        let mut header_name = vec!["node".to_string()];
        let mut header_attribute = vec!["attribute".to_string()];
        let mut header_scenario = vec!["simulation_id".to_string()];
        let mut header_label = vec!["label".to_string()];

        // Only the scenarios the metric set saves have values.
        for scenario_index in metric_set.saved(domain.scenarios().indices()) {
            // Repeat the names, sub-names and attributes for every scenario
            header_name.extend(names.clone());
            header_attribute.extend(attributes.clone());
            header_scenario.extend(vec![scenario_index.simulation_id().to_string(); names.len()]);
            header_label.extend(vec![scenario_index.label(); names.len()]);
        }

        writer.write_record(header_name).map_err(|source| CsvError::CSVError {
            path: self.filename.clone(),
            source,
        })?;

        writer
            .write_record(header_attribute)
            .map_err(|source| CsvError::CSVError {
                path: self.filename.clone(),
                source,
            })?;
        writer
            .write_record(header_scenario)
            .map_err(|source| CsvError::CSVError {
                path: self.filename.clone(),
                source,
            })?;
        writer.write_record(header_label).map_err(|source| CsvError::CSVError {
            path: self.filename.clone(),
            source,
        })?;

        let internal = Internal { writer };

        Ok(Some(Box::new(internal)))
    }

    fn save(
        &self,
        _timestep: &Timestep,
        _scenario_indices: &[ScenarioIndex],
        _network: &Network,
        _state: &[State],
        metric_set_states: &[Vec<MetricSetState>],
        internal_state: &mut Option<Box<dyn RecorderInternalState>>,
    ) -> Result<(), RecorderSaveError> {
        let internal = downcast_internal_state_mut::<Internal>(internal_state);

        self.write_values(metric_set_states, internal)?;

        Ok(())
    }

    fn finalise(
        &self,
        _network: &Network,
        _scenario_indices: &[ScenarioIndex],
        metric_set_states: &[Vec<MetricSetState>],
        internal_state: Option<Box<dyn RecorderInternalState>>,
    ) -> Result<Option<Box<dyn RecorderFinalResult>>, RecorderFinaliseError> {
        let mut internal = downcast_internal_state::<Internal>(internal_state);
        self.write_values(metric_set_states, &mut internal)?;
        Ok(None)
    }
}

/// Output the values from a [`crate::recorders::MetricSet`] to a CSV file.
#[derive(Clone, Debug)]
pub struct CsvWideFmtOutputBuilder {
    meta: RecorderMeta,
    filename: PathBuf,
    metric_set: String,
}

impl CsvWideFmtOutputBuilder {
    pub fn new<P: Into<PathBuf>>(name: &str, filename: P, metric_set: &str) -> Self {
        Self {
            meta: RecorderMeta::new(name),
            filename: filename.into(),
            metric_set: metric_set.to_string(),
        }
    }
}

impl RecorderBuilder for CsvWideFmtOutputBuilder {
    fn name(&self) -> &str {
        &self.meta.name
    }

    fn build(self: Box<Self>, resolution_maps: &ResolutionMaps) -> Result<Box<dyn Recorder>, RecorderBuilderError> {
        let metric_set_idx = resolution_maps.metric_sets.get(&self.metric_set).ok_or_else(|| {
            RecorderBuilderError::MetricSetNotFound {
                name: self.metric_set.clone(),
            }
        })?;

        let r = CsvWideFmtOutput {
            meta: self.meta,
            filename: self.filename,
            metric_set_idx: *metric_set_idx,
        };

        Ok(Box::new(r))
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CsvLongFmtRecord {
    time_start: DateTime,
    time_end: DateTime,
    simulation_id: usize,
    label: String,
    metric_set: String,
    name: String,
    attribute: String,
    value: f64,
}

/// Output the values from a several [`crate::recorders::MetricSet`]s to a CSV file in long format.
///
/// The long format contains a row for each value produced by the metric set. This is useful
/// for analysis in tools like R or Python which can easily read long format data.
///
#[derive(Clone, Debug)]
pub struct CsvLongFmtOutput {
    meta: RecorderMeta,
    filename: PathBuf,
    metric_set_indices: Vec<MetricSetIndex>,
    decimal_places: Option<NonZeroU32>,
}

impl CsvLongFmtOutput {
    fn write_values(
        &self,
        network: &Network,
        scenario_indices: &[ScenarioIndex],
        metric_set_states: &[Vec<MetricSetState>],
        internal: &mut Internal,
    ) -> Result<(), CsvError> {
        // Iterate through all the scenario's state
        for (scenario_index, ms_scenario_states) in scenario_indices.iter().zip(metric_set_states.iter()) {
            for metric_set_idx in self.metric_set_indices.iter() {
                let metric_set_state = ms_scenario_states
                    .get(*metric_set_idx.deref())
                    .ok_or(CsvError::MetricSetIndexNotFound { index: *metric_set_idx })?;

                for current_values in metric_set_state.current_rows() {
                    let metric_set = network
                        .get_metric_set(*metric_set_idx)
                        .ok_or(CsvError::MetricSetIndexNotFound { index: *metric_set_idx })?;

                    for (metric, value) in metric_set.metrics().iter().zip(current_values.iter()) {
                        let name = metric.name().to_string();
                        let attribute = metric.attribute().to_string();

                        let value_scaled = if let Some(decimal_places) = self.decimal_places {
                            let scale = 10.0_f64.powi(decimal_places.get() as i32);
                            (value.value * scale).round() / scale
                        } else {
                            value.value
                        };

                        let record = CsvLongFmtRecord {
                            time_start: value.start,
                            time_end: value.end(),
                            simulation_id: scenario_index.simulation_id(),
                            label: scenario_index.label(),
                            metric_set: metric_set.name().to_string(),
                            name,
                            attribute,
                            value: value_scaled,
                        };

                        internal.writer.serialize(record).map_err(|source| CsvError::CSVError {
                            path: self.filename.clone(),
                            source,
                        })?;
                    }
                }
            }
        }

        Ok(())
    }
}

impl Recorder for CsvLongFmtOutput {
    fn meta(&self) -> &RecorderMeta {
        &self.meta
    }
    fn setup(
        &self,
        _context: RecorderSetupContext<'_>,
    ) -> Result<Option<Box<dyn RecorderInternalState>>, RecorderSetupError> {
        let writer = csv::Writer::from_path(&self.filename).map_err(|source| CsvError::CSVError {
            path: self.filename.clone(),
            source,
        })?;

        let internal = Internal { writer };

        Ok(Some(Box::new(internal)))
    }

    fn save(
        &self,
        _timestep: &Timestep,
        scenario_indices: &[ScenarioIndex],
        network: &Network,
        _state: &[State],
        metric_set_states: &[Vec<MetricSetState>],
        internal_state: &mut Option<Box<dyn RecorderInternalState>>,
    ) -> Result<(), RecorderSaveError> {
        let internal = downcast_internal_state_mut::<Internal>(internal_state);

        self.write_values(network, scenario_indices, metric_set_states, internal)?;

        Ok(())
    }

    fn finalise(
        &self,
        network: &Network,
        scenario_indices: &[ScenarioIndex],
        metric_set_states: &[Vec<MetricSetState>],
        internal_state: Option<Box<dyn RecorderInternalState>>,
    ) -> Result<Option<Box<dyn RecorderFinalResult>>, RecorderFinaliseError> {
        let mut internal = downcast_internal_state::<Internal>(internal_state);
        self.write_values(network, scenario_indices, metric_set_states, &mut internal)?;
        Ok(None)
    }
}

#[derive(Clone, Debug)]
pub struct CsvLongFmtOutputBuilder {
    meta: RecorderMeta,
    filename: PathBuf,
    metric_sets: Vec<String>,
    decimal_places: Option<NonZeroU32>,
}

impl CsvLongFmtOutputBuilder {
    pub fn new<P: Into<PathBuf>>(name: &str, filename: P, decimal_places: Option<NonZeroU32>) -> Self {
        Self {
            meta: RecorderMeta::new(name),
            filename: filename.into(),
            metric_sets: vec![],
            decimal_places,
        }
    }

    pub fn metric_set(&mut self, metric_set: &str) -> &mut Self {
        self.metric_sets.push(metric_set.to_string());
        self
    }
}

impl RecorderBuilder for CsvLongFmtOutputBuilder {
    fn name(&self) -> &str {
        &self.meta.name
    }

    fn build(self: Box<Self>, resolution_maps: &ResolutionMaps) -> Result<Box<dyn Recorder>, RecorderBuilderError> {
        let metric_set_indices = self
            .metric_sets
            .iter()
            .map(|ms| {
                resolution_maps
                    .metric_sets
                    .get(ms)
                    .copied()
                    .ok_or_else(|| RecorderBuilderError::MetricSetNotFound { name: ms.clone() })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let r = CsvLongFmtOutput {
            meta: self.meta,
            filename: self.filename,
            metric_set_indices,
            decimal_places: self.decimal_places,
        };

        Ok(Box::new(r))
    }
}
