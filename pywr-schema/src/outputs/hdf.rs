#[cfg(feature = "core")]
use crate::error::SchemaError;
use crate::meta::NamedMeta;
use crate::visit::{Reference, ReferenceMut, VisitReferences};
#[cfg(all(feature = "core", feature = "hdf5"))]
use pywr_core::recorders::HDF5RecorderBuilder;
use pywr_schema_macros::PywrVisitPaths;
use schemars::JsonSchema;
#[cfg(feature = "core")]
use std::path::Path;
use std::path::PathBuf;

#[derive(serde::Deserialize, serde::Serialize, Debug, Clone, Default, JsonSchema, PywrVisitPaths)]
#[serde(deny_unknown_fields)]
pub struct Hdf5Output {
    pub meta: NamedMeta,
    pub filename: PathBuf,
    /// The metric set to save
    pub metric_set: String,
}

/// Written out rather than derived: a derive would walk `metric_set` as a plain `String`.
impl VisitReferences for Hdf5Output {
    fn visit_references<F: FnMut(Reference<'_>)>(&self, visitor: &mut F) {
        visitor(Reference::MetricSet(&self.metric_set));
    }

    fn visit_references_mut<F: FnMut(ReferenceMut<'_>)>(&mut self, visitor: &mut F) {
        visitor(ReferenceMut::MetricSet(&mut self.metric_set));
    }
}

#[cfg(all(feature = "core", feature = "hdf5"))]
impl Hdf5Output {
    pub fn add_to_network(
        &self,
        network: &mut pywr_core::network::NetworkBuilder,
        output_path: Option<&Path>,
    ) -> Result<(), SchemaError> {
        let filename = match (output_path, self.filename.is_relative()) {
            (Some(odir), true) => odir.join(&self.filename),
            _ => self.filename.to_path_buf(),
        };

        let recorder = HDF5RecorderBuilder::new(&self.meta.name, filename, &self.metric_set);

        network.recorder(Box::new(recorder));

        Ok(())
    }
}

#[cfg(all(feature = "core", not(feature = "hdf5")))]
impl Hdf5Output {
    pub fn add_to_network(
        &self,
        _network: &mut pywr_core::network::NetworkBuilder,
        _output_path: Option<&Path>,
    ) -> Result<(), SchemaError> {
        Err(SchemaError::FeatureNotEnabled("hdf5".to_string()))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(feature = "core", feature = "hdf5"))]
    use crate::FileSystem;
    use crate::ModelSchema;
    use crate::visit::VisitPaths;
    #[cfg(all(feature = "core", feature = "hdf5"))]
    use pywr_core::solvers::ClpSolverSettings;
    use std::fs::read_to_string;
    use std::path::PathBuf;
    use std::str::FromStr;
    #[cfg(all(feature = "core", feature = "hdf5"))]
    use tempfile::TempDir;

    fn model_str() -> String {
        read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/hdf1.json")).expect("Failed to read hdf1.json")
    }

    #[test]
    fn test_schema() {
        let data = model_str();
        let schema = ModelSchema::from_str(&data).unwrap();

        assert_eq!(schema.network.nodes.len(), 3);
        assert_eq!(schema.network.edges.len(), 2);

        let num_outputs = schema.network.outputs.as_ref().map(|o| o.len());
        assert_eq!(num_outputs, Some(1));

        let expected_paths = vec![PathBuf::from_str("outputs.h5").unwrap()];
        let mut found_paths = Vec::new();
        schema.visit_paths(&mut |path| {
            found_paths.push(path.to_path_buf());
        });
        assert_eq!(found_paths, expected_paths);
    }

    #[test]
    #[cfg(all(feature = "core", feature = "hdf5"))]
    fn test_run() {
        let data = model_str();
        let schema = ModelSchema::from_str(&data).unwrap();

        let temp_dir = TempDir::new().unwrap();

        let builder = schema
            .create_model_builder(&FileSystem, None, Some(temp_dir.path()))
            .unwrap();
        let model = builder.build().unwrap();

        model.run(&ClpSolverSettings::default()).unwrap();

        // After model run there should be an output file.
        let expected_path = temp_dir.path().join("outputs.h5");
        assert!(expected_path.exists());

        // The file is tagged with the version of Pywr that wrote it. `PYWR_VERSION` is the
        // integer major version (readers use it to distinguish v2 output from v1) and
        // `PYWR_VERSION_STR` is the full version string.
        let file = hdf5_metno::File::open(&expected_path).unwrap();

        let expected_major: i64 = env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap();
        let major: i64 = file.attr("PYWR_VERSION").unwrap().read_scalar().unwrap();
        assert_eq!(major, expected_major);

        let version: hdf5_metno::types::VarLenUnicode = file.attr("PYWR_VERSION_STR").unwrap().read_scalar().unwrap();
        assert_eq!(version.as_str(), env!("CARGO_PKG_VERSION"));
    }

    /// The scenario indices record each scenario's index in the schema as well as its index in
    /// the simulation, which differ when a subset of a group is run.
    #[test]
    #[cfg(all(feature = "core", feature = "hdf5"))]
    fn test_run_records_schema_indices() {
        let mut schema = ModelSchema::from_str(&model_str()).unwrap();
        schema.scenarios = Some(
            serde_json::from_str(
                r#"{ "groups": [{ "name": "replicate", "size": 3, "subset": { "type": "Indices", "indices": [1, 2] } }] }"#,
            )
            .unwrap(),
        );

        let temp_dir = TempDir::new().unwrap();
        let model = schema
            .create_model_builder(&FileSystem, None, Some(temp_dir.path()))
            .unwrap()
            .build()
            .unwrap();
        model.run(&ClpSolverSettings::default()).unwrap();

        let file = hdf5_metno::File::open(temp_dir.path().join("outputs.h5")).unwrap();
        let scenarios: Vec<pywr_core::recorders::H5ScenarioIndex> =
            file.dataset("scenarios/indices").unwrap().read_raw().unwrap();
        let indices: Vec<_> = scenarios
            .iter()
            .map(|s| (s.indices.to_vec(), s.schema_indices.to_vec()))
            .collect();
        assert_eq!(indices, [(vec![0], vec![1]), (vec![1], vec![2])]);
    }
}
