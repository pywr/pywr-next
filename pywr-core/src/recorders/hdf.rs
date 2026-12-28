use super::{
    MetricSetState, OutputMetric, Recorder, RecorderBuilder, RecorderBuilderError, RecorderFinalResult,
    RecorderFinaliseError, RecorderInternalState, RecorderMeta, RecorderSaveError, RecorderSetupError, Timestep,
    downcast_internal_state, downcast_internal_state_mut,
};
use crate::network::{MetricSetIndex, Network, ResolutionMaps};
use crate::recorders::RecorderSetupContext;
use crate::recorders::metric_set::select_scenarios;
use crate::scenario::{ScenarioDomain, ScenarioIndex};
use crate::state::State;
use hdf5_metno::types::StringError;
use hdf5_metno::{Extents, Group};
use ndarray::{Array1, s};
use std::ops::Deref;
use std::path::PathBuf;
use std::str::FromStr;
use thiserror::Error;

/// Errors returned by recorder saving.
#[derive(Error, Debug)]
pub enum Hdf5Error {
    #[error("Metric set index `{index}` not found")]
    MetricSetIndexNotFound { index: MetricSetIndex },
    #[error("HDF5 error with file at `{path}`.")]
    HDF5Error {
        path: PathBuf,
        #[source]
        source: hdf5_metno::Error,
    },
    #[error("HDF5 writing data for metric `{metric}` error in file at `{path}`.")]
    HDF5MetricError {
        path: PathBuf,
        metric: String,
        #[source]
        source: hdf5_metno::Error,
    },
    #[error("Could not create unicode variable name at `{path}`.")]
    HDF5VarLenUnicode {
        path: PathBuf,
        #[source]
        source: StringError,
    },
}

/// A recorder that saves model outputs to an HDF5 file.
///
/// This recorder saves the model outputs to an HDF5 file. The file will contain a number of groups
/// and datasets that correspond to the metrics in the metric set. Additionally, the file will
/// contain metadata about the time steps and scenarios that were used in the model simulation.
///
#[derive(Clone, Debug)]
pub struct HDF5Recorder {
    meta: RecorderMeta,
    filename: PathBuf,
    metric_set_idx: MetricSetIndex,
}

struct Internal {
    file: hdf5_metno::File,
    datasets: Vec<hdf5_metno::Dataset>,
}

#[derive(hdf5_metno::H5Type, Copy, Clone, Debug)]
#[repr(C)]
pub struct DateTime {
    index: usize,
    year: i16,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

impl DateTime {
    fn from_timestamp(ts: &Timestep) -> Self {
        Self {
            index: ts.index,
            year: ts.date.year(),
            month: ts.date.month() as u8,
            day: ts.date.day() as u8,
            hour: ts.date.time().hour() as u8,
            minute: ts.date.time().minute() as u8,
            second: ts.date.time().second() as u8,
        }
    }
}

impl Recorder for HDF5Recorder {
    fn meta(&self) -> &RecorderMeta {
        &self.meta
    }
    fn setup(
        &self,
        context: RecorderSetupContext<'_>,
    ) -> Result<Option<Box<dyn RecorderInternalState>>, RecorderSetupError> {
        let domain = context.domain;
        let network = context.network;
        let file = hdf5_metno::File::create(&self.filename).map_err(|source| Hdf5Error::HDF5Error {
            path: self.filename.clone(),
            source,
        })?;

        write_pywr_metadata(&file)?;
        let metric_set = network
            .get_metric_set(self.metric_set_idx)
            .ok_or(Hdf5Error::MetricSetIndexNotFound {
                index: self.metric_set_idx,
            })?;

        write_scenarios_metadata(&file, domain.scenarios(), metric_set.scenario_positions())?;

        // Create the time table
        let dates: Array1<_> = domain.time().timesteps().iter().map(DateTime::from_timestamp).collect();
        file.deref()
            .new_dataset_builder()
            .with_data(&dates)
            .create("time")
            .map_err(|source| Hdf5Error::HDF5Error {
                path: file.filename().into(),
                source,
            })?;

        // Only the scenarios the metric set saves are written.
        let shape = (
            domain.time().len(),
            metric_set.saved_scenario_count(domain.scenarios().len()),
        );

        let root_grp = file.deref();

        let mut datasets = Vec::new();

        for metric in metric_set.metrics() {
            let ds = require_metric_dataset(root_grp, shape, metric)?;
            datasets.push(ds);
        }

        let internal = Internal { datasets, file };

        Ok(Some(Box::new(internal)))
    }
    fn save(
        &self,
        timestep: &Timestep,
        _scenario_indices: &[ScenarioIndex],
        network: &Network,
        state: &[State],
        _metric_set_states: &[Vec<MetricSetState>],
        internal_state: &mut Option<Box<dyn RecorderInternalState>>,
    ) -> Result<(), RecorderSaveError> {
        let internal = downcast_internal_state_mut::<Internal>(internal_state);

        let metric_set = network
            .get_metric_set(self.metric_set_idx)
            .ok_or(Hdf5Error::MetricSetIndexNotFound {
                index: self.metric_set_idx,
            })?;

        for (dataset, metric) in internal.datasets.iter_mut().zip(metric_set.metrics()) {
            // Combine the values for metric across the scenarios the metric set saves
            let values = metric_set
                .saved(state)
                .map(|s| metric.get_value(network, s))
                .collect::<Result<Vec<_>, _>>()?;

            dataset
                .write_slice(&values, s![timestep.index, ..])
                .map_err(|source| Hdf5Error::HDF5MetricError {
                    path: dataset.filename().into(),
                    metric: metric.name().to_string(),
                    source,
                })?;
        }

        Ok(())
    }

    fn finalise(
        &self,
        _network: &Network,
        _scenario_indices: &[ScenarioIndex],
        _metric_set_states: &[Vec<MetricSetState>],
        internal_state: Option<Box<dyn RecorderInternalState>>,
    ) -> Result<Option<Box<dyn RecorderFinalResult>>, RecorderFinaliseError> {
        let internal = downcast_internal_state::<Internal>(internal_state);
        internal.file.close().map_err(|source| Hdf5Error::HDF5Error {
            path: self.filename.clone(),
            source,
        })?;

        Ok(None)
    }
}

fn require_dataset<S: Into<Extents>>(parent: &Group, shape: S, name: &str) -> Result<hdf5_metno::Dataset, Hdf5Error> {
    parent
        .new_dataset::<f64>()
        .shape(shape)
        .create(name)
        .map_err(|source| Hdf5Error::HDF5Error {
            path: parent.filename().into(),
            source,
        })
}

/// Create a node dataset in /parent/name/sub_name/attribute
fn require_metric_dataset<S: Into<Extents>>(
    parent: &Group,
    shape: S,
    metric: &OutputMetric,
) -> Result<hdf5_metno::Dataset, Hdf5Error> {
    let grp = require_group(parent, metric.name())?;
    let ds = require_dataset(&grp, shape, metric.attribute())?;

    // Write the type and subtype as attributes
    let ty = hdf5_metno::types::VarLenUnicode::from_str(metric.source().kind()).map_err(|source| {
        Hdf5Error::HDF5VarLenUnicode {
            path: ds.filename().into(),
            source,
        }
    })?;

    let attr = ds
        .new_attr::<hdf5_metno::types::VarLenUnicode>()
        .shape(())
        .create("pywr-type")
        .map_err(|source| Hdf5Error::HDF5Error {
            path: ds.filename().into(),

            source,
        })?;
    attr.as_writer()
        .write_scalar(&ty)
        .map_err(|source| Hdf5Error::HDF5Error {
            path: ds.filename().into(),
            source,
        })?;

    if let Some(sub_type) = metric.source().sub_kind() {
        let sub_type =
            hdf5_metno::types::VarLenUnicode::from_str(sub_type).map_err(|source| Hdf5Error::HDF5VarLenUnicode {
                path: ds.filename().into(),
                source,
            })?;

        let attr = ds
            .new_attr::<hdf5_metno::types::VarLenUnicode>()
            .shape(())
            .create("pywr-subtype")
            .map_err(|source| Hdf5Error::HDF5Error {
                path: ds.filename().into(),
                source,
            })?;
        attr.as_writer()
            .write_scalar(&sub_type)
            .map_err(|source| Hdf5Error::HDF5Error {
                path: ds.filename().into(),
                source,
            })?;
    }
    Ok(ds)
}

fn require_group(parent: &Group, name: &str) -> Result<Group, Hdf5Error> {
    match parent.group(name) {
        Ok(g) => Ok(g),
        Err(_) => {
            // Group could not be retrieved already, try to create it instead
            Ok(parent.create_group(name).map_err(|source| Hdf5Error::HDF5Error {
                path: parent.filename().into(),
                source,
            })?)
        }
    }
}

fn write_pywr_metadata(file: &hdf5_metno::File) -> Result<(), Hdf5Error> {
    let root = file.deref();

    const VERSION: &str = env!("CARGO_PKG_VERSION");
    let version =
        hdf5_metno::types::VarLenUnicode::from_str(VERSION).map_err(|source| Hdf5Error::HDF5VarLenUnicode {
            path: file.filename().into(),
            source,
        })?;

    let attr = root
        .new_attr::<hdf5_metno::types::VarLenUnicode>()
        .shape(())
        .create("PYWR_VERSION_STR")
        .map_err(|source| Hdf5Error::HDF5Error {
            path: file.filename().into(),
            source,
        })?;

    attr.as_writer()
        .write_scalar(&version)
        .map_err(|source| Hdf5Error::HDF5Error {
            path: file.filename().into(),
            source,
        })?;

    const VERSION_MAJOR: i64 = match i64::from_str_radix(env!("CARGO_PKG_VERSION_MAJOR"), 10) {
        Ok(v) => v,
        Err(_) => panic!("CARGO_PKG_VERSION_MAJOR cannot be parsed as an integer"),
    };

    let attr = root
        .new_attr::<i64>()
        .shape(())
        .create("PYWR_VERSION")
        .map_err(|source| Hdf5Error::HDF5Error {
            path: file.filename().into(),
            source,
        })?;

    attr.as_writer()
        .write_scalar(&VERSION_MAJOR)
        .map_err(|source| Hdf5Error::HDF5Error {
            path: file.filename().into(),
            source,
        })?;

    Ok(())
}

#[derive(hdf5_metno::H5Type, Clone, PartialEq, Debug)]
#[repr(C)]
pub struct ScenarioGroupEntry {
    pub name: hdf5_metno::types::VarLenUnicode,
    pub size: usize,
}

#[derive(hdf5_metno::H5Type, Clone, PartialEq, Debug)]
#[repr(C)]
pub struct H5ScenarioIndex {
    pub index: usize,
    pub indices: hdf5_metno::types::VarLenArray<usize>,
    /// The index in each group as defined in the schema; differs from `indices` when a subset
    /// of a group is simulated.
    pub schema_indices: hdf5_metno::types::VarLenArray<usize>,
    pub label: hdf5_metno::types::VarLenUnicode,
}

/// Write scenario metadata to the HDF5 file.
///
/// This function will create the `/scenarios` group in the HDF5 file and write the scenario
/// groups and indices into `/scenarios/groups` and `/scenarios/indices` respectively. Only the
/// scenarios at `positions` in the domain are written, or all of them if it is `None`.
fn write_scenarios_metadata(
    file: &hdf5_metno::File,
    domain: &ScenarioDomain,
    positions: Option<&[usize]>,
) -> Result<(), Hdf5Error> {
    // Create the scenario group and associated datasets
    let grp = require_group(file.deref(), "scenarios")?;

    let scenario_groups: Array1<ScenarioGroupEntry> = domain
        .groups()
        .iter()
        .map(|s| {
            let name = hdf5_metno::types::VarLenUnicode::from_str(s.name()).map_err(|source| {
                Hdf5Error::HDF5VarLenUnicode {
                    path: file.filename().into(),
                    source,
                }
            })?;

            Ok(ScenarioGroupEntry { name, size: s.size() })
        })
        .collect::<Result<_, Hdf5Error>>()?;

    grp.new_dataset_builder()
        .with_data(&scenario_groups)
        .create("groups")
        .map_err(|source| Hdf5Error::HDF5Error {
            path: file.filename().into(),
            source,
        })?;

    let scenarios: Array1<H5ScenarioIndex> = select_scenarios(domain.indices(), positions)
        .map(|s| {
            let indices = hdf5_metno::types::VarLenArray::from_slice(s.simulation_indices());
            let schema_indices = hdf5_metno::types::VarLenArray::from_slice(s.schema_indices());
            let label = hdf5_metno::types::VarLenUnicode::from_str(&s.label()).map_err(|source| {
                Hdf5Error::HDF5VarLenUnicode {
                    path: file.filename().into(),
                    source,
                }
            })?;

            Ok(H5ScenarioIndex {
                index: s.simulation_id(),
                indices,
                schema_indices,
                label,
            })
        })
        .collect::<Result<_, Hdf5Error>>()?;

    grp.new_dataset_builder()
        .with_data(&scenarios)
        .create("indices")
        .map_err(|source| Hdf5Error::HDF5Error {
            path: file.filename().into(),
            source,
        })?;

    Ok(())
}

#[derive(Clone, Debug)]
pub struct HDF5RecorderBuilder {
    meta: RecorderMeta,
    filename: PathBuf,
    metric_set: String,
}

impl HDF5RecorderBuilder {
    pub fn new<P: Into<PathBuf>>(name: &str, filename: P, metric_set: &str) -> Self {
        Self {
            meta: RecorderMeta::new(name),
            filename: filename.into(),
            metric_set: metric_set.into(),
        }
    }
}

impl RecorderBuilder for HDF5RecorderBuilder {
    fn name(&self) -> &str {
        &self.meta.name
    }

    fn build(self: Box<Self>, resolution_maps: &ResolutionMaps) -> Result<Box<dyn Recorder>, RecorderBuilderError> {
        let metric_set_idx = resolution_maps.metric_sets.get(&self.metric_set).ok_or_else(|| {
            RecorderBuilderError::MetricSetNotFound {
                name: self.metric_set.clone(),
            }
        })?;

        let r = HDF5Recorder {
            meta: self.meta,
            filename: self.filename,
            metric_set_idx: *metric_set_idx,
        };

        Ok(Box::new(r))
    }
}
