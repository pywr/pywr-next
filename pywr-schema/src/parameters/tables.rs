#[cfg(all(feature = "core", feature = "hdf5"))]
use crate::FileSystem;
use crate::digest::Checksum;
#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
#[cfg(feature = "core")]
use crate::network::LoadArgs;
use crate::parameters::ConversionData;
use crate::v1::{TryIntoV2, try_convert_parameter_attr};
use crate::visit::{Reference, ReferenceMut, VisitReferences};
use crate::{ComponentConversionError, TryFromV1};
#[cfg(all(feature = "core", feature = "hdf5"))]
use arrow::array::Float64Array;
#[cfg(all(feature = "core", feature = "hdf5"))]
use ndarray::Array2;
#[cfg(all(feature = "core", feature = "hdf5"))]
use pywr_core::parameters::ParameterName;
use pywr_schema_macros::{PywrVisitMetrics, PywrVisitPaths, skip_serializing_none};
use pywr_v1_schema::parameters::TablesArrayParameter as TablesArrayParameterV1;
use schemars::JsonSchema;
use std::path::PathBuf;

/// A parameter that reads a time series of values, one per time-step, from an array in an HDF5 file.
///
/// The array is found in the file at `url`, in the group named by `where`, as the dataset named
/// by `node`. Its rows are time-steps. If `scenario` names a scenario group, each column holds
/// the values for one scenario in that group; otherwise only the first column is used. The
/// `timestep_offset` shifts which row is read, for example to read the previous time-step's
/// value; a row before the first or after the last reads the first or last row instead. This
/// parameter needs Pywr built with HDF5 support.
#[skip_serializing_none]
#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, JsonSchema, PywrVisitMetrics, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct TablesArrayParameter {
    pub meta: NamedMeta,
    /// The name of the array in the HDF5 file, within the group `where`.
    pub node: String,
    /// The group in the HDF5 file that holds the array, such as `"/"`.
    #[serde(rename = "where")]
    pub wh: String,
    /// The scenario group whose scenarios are the columns of the array. Leave it unset to read only
    /// the first column.
    pub scenario: Option<String>,
    /// A hash of the file, `"MD5"` or `"SHA256"`, checked when the model is loaded so a changed
    /// file is noticed. Leave it unset for no check.
    pub checksum: Option<Checksum>,
    /// The path to the HDF5 file.
    pub url: PathBuf,
    /// The number of rows to shift the row read, such as -1 to read the previous time-step's
    /// value. Leave it unset for 0.
    pub timestep_offset: Option<i32>,
}

impl VisitReferences for TablesArrayParameter {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        if let Some(scenario) = &self.scenario {
            visitor(Reference::ScenarioGroup(scenario));
        }
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        if let Some(scenario) = &mut self.scenario {
            visitor(ReferenceMut::ScenarioGroup(scenario));
        }
    }
}

#[cfg(all(feature = "core", feature = "hdf5"))]
impl TablesArrayParameter {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        args: &LoadArgs,
        parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        // Load the file from the HDF5 file (NB this is not Pandas format).

        // Handle the case of an optional data path with a relative url.
        let pth = if let Some(dp) = args.data_path {
            if self.url.is_relative() {
                dp.join(&self.url)
            } else {
                self.url.clone()
            }
        } else {
            self.url.clone()
        };

        if let Some(checksum) = &self.checksum {
            checksum.check(&FileSystem, &pth)?;
        }

        let hdf5_err = |source| SchemaError::HDF5Error {
            path: pth.clone(),
            source,
        };

        let file = hdf5_metno::File::open(&pth).map_err(hdf5_err)?; // open for reading
        let grp = file.group(&self.wh).map_err(hdf5_err)?; // find the group
        let ds = grp.dataset(&self.node).map_err(hdf5_err)?; // find the dataset
        let array = ds.read_2d::<f64>().map_err(hdf5_err)?;

        // Create an ArrayParameter using the loaded array.
        if let Some(scenario) = &self.scenario {
            // Convert to array of Float64Array for each column (scenario) in the 2D array.
            let array = array2_to_vec_array(array);
            let mut builder = pywr_core::parameters::Array2ParameterBuilder::from_primitive_arrays(
                ParameterName::new(&self.meta.name, parent),
                &array,
                scenario,
            );

            if let Some(to) = &self.timestep_offset {
                builder.timestep_offset(*to);
            }

            network.parameters().f64(Box::new(builder));
        } else {
            // Convert only the first column to a Float64Array for the 1D array parameter.
            let array = Float64Array::from_iter(array.column(0).iter().copied());

            let mut builder = pywr_core::parameters::Array1ParameterBuilder::from_primitive_array(
                ParameterName::new(&self.meta.name, parent),
                array,
            );
            if let Some(to) = &self.timestep_offset {
                builder.timestep_offset(*to);
            }

            network.parameters().f64(Box::new(builder));
        }

        Ok(())
    }
}

#[cfg(all(feature = "core", not(feature = "hdf5")))]
impl TablesArrayParameter {
    pub fn add_to_network(
        &self,
        _network: &mut pywr_core::network::NetworkBuilder,
        _args: &LoadArgs,
        _parent: Option<&str>,
    ) -> Result<(), SchemaError> {
        Err(SchemaError::FeatureNotEnabled("hdf5".to_string()))
    }
}

impl TryFromV1<TablesArrayParameterV1> for TablesArrayParameter {
    type Error = Box<ComponentConversionError>;
    fn try_from_v1(
        v1: TablesArrayParameterV1,
        parent_node: Option<&str>,
        conversion_data: &mut ConversionData,
    ) -> Result<Self, Self::Error> {
        let meta: NamedMeta = v1.meta.try_into_v2(parent_node, conversion_data)?;

        let checksum = match v1.checksum {
            Some(checksum) => Some(try_convert_parameter_attr(
                &meta.name,
                "checksum",
                checksum,
                parent_node,
                conversion_data,
            )?),
            None => None,
        };

        Ok(Self {
            meta,
            node: v1.node,
            wh: v1.wh,
            scenario: v1.scenario,
            checksum,
            url: v1.url,
            timestep_offset: None,
        })
    }
}

#[cfg(all(feature = "core", feature = "hdf5"))]
fn array2_to_vec_array(array: Array2<f64>) -> Vec<Float64Array> {
    array
        .columns()
        .into_iter()
        .map(|col| Float64Array::from_iter(col.iter().copied()))
        .collect()
}
