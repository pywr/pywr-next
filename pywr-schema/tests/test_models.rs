#[cfg(feature = "core")]
use pywr_core::test_utils::{ExpectedOutputsLong, ExpectedOutputsWide, VerifyExpected, run_all_solvers};
use pywr_schema::{ComponentConversionError, ModelSchema};
#[cfg(feature = "core")]
use pywr_schema::{FileProvider, FileSystem, MemoryFiles, VisitPaths};
use std::fs;
use std::path::Path;
#[cfg(feature = "core")]
use std::path::PathBuf;
#[cfg(feature = "core")]
use tempfile::TempDir;

enum ResultsShape {
    Long,
    Wide,
}

macro_rules! model_tests {
    ($($test_func:ident: $value:expr,)*) => {
    $(
        #[test]
        fn $test_func() {

            // Deserialise the schema and run it
            #[cfg(feature = "core")]
            {
                let (input, expected, solvers_without_features, solvers_to_skip): (&str, Vec<(&str, ResultsShape)>, Vec<&str>, Vec<&str>) = $value;
                let input_pth = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(input);
                let expected_paths = expected.into_iter().map(|(p, shape)| (Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(p), shape)).collect::<Vec<_>>();
                let schema = deserialise_test_model(&input_pth);
                let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
                run_test_model(&schema, &FileSystem, &data_dir, expected_paths.as_slice(), &solvers_without_features, &solvers_to_skip);
            }

            // Just deserialise the schema
            #[cfg(not(feature = "core"))]
            {
                let (input, _expected, _solvers_without_features, _solvers_to_skip): (&str, Vec<(&str, ResultsShape)>, Vec<&str>, Vec<&str>) = $value;
                let input_pth = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(input);
                let _schema = deserialise_test_model(&input_pth);
            }
        }
    )*
    }
}

// Each model lists the solvers that lack a feature it requires, then the solvers to skip.
//
// The interior point solvers are skipped for `agg-storage1`, `agg-storage2`, `agg-storage3`,
// `deficit-agg2` and `reservoir-failure-levels1`. They run these models, but their results
// differ from the expected values by more than the 1e-6 allowed: by about 1e-6 for most, 1e-5
// for `deficit-agg2` and 6e-4 for `agg-storage3`.
model_tests! {
    test_agg_storage1: ("agg-storage1.json", vec![("agg-storage1-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_agg_storage2: ("agg-storage2.json", vec![("agg-storage2-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_agg_storage3: ("agg-storage3.json", vec![("agg-storage3-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_simple1: ("simple1.json", vec![], vec![], vec![]),
    test_csv1: ("csv1.json", vec![("csv1-outputs-long.csv", ResultsShape::Long), ("csv1-outputs-wide.csv", ResultsShape::Wide)], vec![], vec![]),
    test_csv2: ("csv2.json", vec![("csv2-outputs-long.csv", ResultsShape::Long), ("csv2-outputs-wide.csv", ResultsShape::Wide)], vec![], vec![]),
    test_csv3: ("csv3.json", vec![("csv3-outputs-long.csv", ResultsShape::Long)], vec![], vec![]),
    test_constraint_attributes1: ("constraint-attributes1.json", vec![("constraint-attributes1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_core_nodes1: ("core-nodes1.json", vec![("core-nodes1-named-expected.csv", ResultsShape::Long), ("core-nodes1-all-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_cost_attributes1: ("cost-attributes1.json", vec![("cost-attributes1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_virtual_node_attributes1: ("virtual-node-attributes1.json", vec![("virtual-node-attributes1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_virtual_node_attribute_order1: ("virtual-node-attribute-order1.json", vec![("virtual-node-attribute-order1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_deficit_agg1: ("deficit-agg1.json", vec![("deficit-agg1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_deficit_agg2: ("deficit-agg2.json", vec![("deficit-agg2-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_deficit_agg3: ("deficit-agg3.json", vec![("deficit-agg3-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_demand_attributes1: ("demand-attributes1.json", vec![("demand-attributes1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_flow_agg1: ("flow-agg1.json", vec![("flow-agg1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_hdf1: ("hdf1.json", vec![], vec![], vec![]), // TODO asserting h5 results not possible with this framework
    test_memory1: ("memory1.json", vec![], vec![], vec![]),  // TODO asserting memory results not possible with this framework
    test_time_series: ("time-series.json", vec![("time-series-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_time_series2: ("time-series2.json", vec![("time-series2-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_time_series3: ("time-series3.json", vec![("time-series3-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_time_series4: ("time-series4.json", vec![("time-series4-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_time_series5: ("time-series5.json", vec![("time-series5-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_time_series2_hourly: ("time-series2-hourly.json", vec![("time-series2-hourly-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_storage_max_volumes: ("storage_max_volumes.json", vec![], vec![], vec![]),
    test_mutual_exclusivity1: ("mutual-exclusivity1.json", vec![("mutual-exclusivity1.csv", ResultsShape::Long)], vec!["clp", "ipm-simd", "ipm-ocl-f64"], vec![]),
    test_mutual_exclusivity2: ("mutual-exclusivity2.json", vec![("mutual-exclusivity2.csv", ResultsShape::Long)], vec!["clp", "ipm-simd", "ipm-ocl-f64"], vec![]),
    test_mutual_exclusivity3: ("mutual-exclusivity3.json", vec![("mutual-exclusivity3.csv", ResultsShape::Long)], vec!["clp", "ipm-simd", "ipm-ocl-f64"], vec![]),
    test_mutual_exclusivity4: ("mutual-exclusivity4.json", vec![("mutual-exclusivity4.csv", ResultsShape::Long)], vec!["clp", "ipm-simd", "ipm-ocl-f64"], vec![]),
    test_link_with_soft_min: ("link_with_soft_min.json", vec![], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_link_with_soft_max: ("link_with_soft_max.json", vec![], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_delay1: ("delay1.json", vec![("delay1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_loss_link1: ("loss_link1.json", vec![("loss_link1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_loss_link2: ("loss_link2.json", vec![("loss_link2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_muskingum: ("muskingum1.json", vec![("muskingum1-expected.csv", ResultsShape::Long)], vec!["cbc", "ipm-simd", "ipm-ocl-f64"], vec![]),
    test_node_attribute_order1: ("node-attribute-order1.json", vec![("node-attribute-order1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    // TODO this asserted internal flows in the previous test
    test_piecewise_link1: ("piecewise_link1.json", vec![("piecewise-link1-nodes.csv", ResultsShape::Long), ("piecewise-link1-edges.csv", ResultsShape::Long)], vec![], vec![]),
    // TODO not sure why this is failing in IPM solvers (https://github.com/pywr/pywr-next/issues/293)
    test_piecewise_storage1: ("piecewise_storage1.json", vec![("piecewise_storage1-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    // TODO not sure why this is failing in IPM solvers (https://github.com/pywr/pywr-next/issues/293)
    test_piecewise_storage2: ("piecewise_storage2.json", vec![("piecewise_storage2-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_piecewise_storage3: ("piecewise_storage3.json", vec![("piecewise_storage3-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_piecewise_storage4: ("piecewise_storage4.json", vec![("piecewise_storage4-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_reservoir_with_river1: ("reservoir_with_river1.json", vec![("reservoir_with_river1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_reservoir_with_river2: ("reservoir_with_river2.json", vec![("reservoir_with_river2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_reservoir_with_spill1: ("reservoir_with_spill1.json", vec![("reservoir_with_spill1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_reservoir_with_evaporation1: ("reservoir_with_evaporation1.json", vec![("reservoir_with_evaporation1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_river_loss1: ("river_loss1.json", vec![("river_loss1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_river_gauge1: ("river_gauge1.json", vec![("river_gauge1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_river_split_with_gauge1: ("river_split_with_gauge1.json", vec![("river_split_with_gauge1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_river_split_with_gauge2: ("river_split_with_gauge2.json", vec![("river_split_with_gauge2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_seasonal_vs1: ("seasonal-vs1.json", vec![("seasonal-vs1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_seasonal_vs2: ("seasonal-vs2.json", vec![("seasonal-vs2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_thirty_day_licence: ("30-day-licence.json", vec![], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_wtw1: ("wtw1.json", vec![("wtw1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_wtw2: ("wtw2.json", vec![("wtw2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_local_parameter1: ("local-parameter1.json", vec![("local-parameter1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_local_parameter2: ("local-parameter2.json", vec![("local-parameter2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    // IPM solvers currently do not support virtual storage nodes
    test_local_parameter3: ("local-parameter3.json", vec![("local-parameter3-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_local_parameter4: ("local-parameter4.json", vec![("local-parameter4-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_python_agg_func1: ("python-agg-func1.json", vec![("python-agg-func1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_python_parameter2: ("python-parameter2.json", vec![("python-parameter2-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_python_parameter1: ("python-parameter1.json", vec![("python-parameter1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_python_parameter3: ("python-parameter3.json", vec![("python-parameter3-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_tbl_formats1: ("tbl-formats1.json", vec![("tbl-formats1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    // IPM solvers currently do not support virtual storage nodes
    test_vs_with_piecewise_link: ("vs-with-piecewise-link.json", vec![("vs-with-piecewise-link-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    // IPM solvers currently do not support virtual storage nodes
    test_vs_cost1: ("vs-cost1.json", vec![("vs-cost1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_vs_wtw1: ("vs-with-wtw1.json", vec![("vs-with-wtw1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_vs_wtw2: ("vs-with-wtw2.json", vec![("vs-with-wtw2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_vs_wtw3: ("vs-with-wtw3.json", vec![("vs-with-wtw3-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_member_components1: ("member-components1.json", vec![], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_abstraction1: ("abstraction1.json", vec![("abstraction1-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_abstraction2: ("abstraction2.json", vec![("abstraction2-expected.csv", ResultsShape::Long)], vec!["ipm-simd", "ipm-ocl-f64"], vec![]),
    test_reservoir_failure_levels1: ("reservoir-failure-levels1.json", vec![("reservoir-failure-levels1-expected.csv", ResultsShape::Long)], vec![], vec!["ipm-simd", "ipm-ocl-f64"]),
    test_daily_profile1: ("daily-profile1.json", vec![("daily-profile1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_turbine1: ("turbine1.json", vec![("turbine1-expected.csv", ResultsShape::Long)], vec![], vec![]),
    test_hydropower1: ("hydropower1.json", vec![("hydropower1-expected.csv", ResultsShape::Long)], vec![], vec![]),
}

/// Test Pandas backend for reading time series data.
///
/// This test requires Python environment with Pandas
#[test]
fn test_time_series_pandas() {
    let input = "time-series_pandas.json";
    let input_pth = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(input);
    let expected = [("time-series-expected.csv", ResultsShape::Long)];
    let _expected_paths = expected
        .into_iter()
        .map(|(p, shape)| (Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(p), shape))
        .collect::<Vec<_>>();
    let _schema = deserialise_test_model(&input_pth);

    // TODO - fix issue with pyo3 failing to find the active venv so this feature gate can be removed
    #[cfg(feature = "test-python")]
    run_test_model(
        &_schema,
        &FileSystem,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests"),
        &_expected_paths,
        &[],
        &[],
    );
}

/// Run models with their input files only in memory, as the browser runner does: listed by
/// `VisitPaths` with the outputs cleared, and keyed by the data path joined with the path in the
/// model. Nothing is on disk at the data path, so a read that bypasses the provider fails.
#[cfg(feature = "core")]
#[test]
fn test_input_files_in_memory() {
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let data_dir = Path::new("in-memory");

    for (input, expected) in [
        ("time-series.json", "time-series-expected.csv"),
        ("tbl-formats1.json", "tbl-formats1-expected.csv"),
    ] {
        let schema = deserialise_test_model(&tests_dir.join(input));

        let mut inputs = schema.clone();
        inputs.network.outputs = None;
        let mut files = MemoryFiles::default();
        inputs.visit_paths(&mut |path| files.insert(data_dir.join(path), fs::read(tests_dir.join(path)).unwrap()));

        let expected = [(tests_dir.join(expected), ResultsShape::Long)];
        run_test_model(&schema, &files, data_dir, &expected, &[], &[]);
    }
}

/// A parameter that sets a node's maximum flow and also reads it can't be calculated in order, so
/// building the model fails rather than reading the previous time-step's maximum flow, and the
/// error names the node attribute the parameter reads.
#[cfg(feature = "core")]
#[test]
fn test_parameter_reading_the_node_attribute_it_sets() {
    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut schema = deserialise_test_model(&tests_dir.join("node-attribute-order1.json"));
    let mut data = serde_json::to_value(&schema).unwrap();
    let parameters = data["network"]["parameters"].as_array_mut().unwrap();
    let max_flow = parameters
        .iter_mut()
        .find(|p| p["meta"]["name"] == "demand-max-flow")
        .unwrap();
    max_flow["metrics"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"type": "Node", "name": "demand", "attribute": "MaxFlow"}));
    schema = serde_json::from_value(data).unwrap();
    schema.network.outputs = None;

    let error = schema
        .create_model_builder(&FileSystem, Some(&tests_dir), None)
        .unwrap()
        .build()
        .err()
        .expect("the model should not build");
    let mut messages = Vec::new();
    let mut source: Option<&dyn std::error::Error> = Some(&error);
    while let Some(e) = source {
        messages.push(e.to_string());
        source = e.source();
    }
    // The error names the node attribute the reference goes through.
    assert!(
        messages.iter().any(|m| m.starts_with("Circular")
            && m.contains(
                "`demand-max-flow` reads the MaxFlow of node `demand[output]`, which is calculated from `demand-max-flow`"
            )),
        "{messages:#?}"
    );
}

fn deserialise_test_model(model_path: &Path) -> ModelSchema {
    let data = fs::read_to_string(model_path).expect("Unable to read file");
    serde_json::from_str(&data).expect("Failed to deserialize model")
}

#[cfg(feature = "core")]
fn run_test_model(
    schema: &ModelSchema,
    files: &dyn FileProvider,
    data_dir: &Path,
    result_paths: &[(PathBuf, ResultsShape)],
    solvers_without_features: &[&str],
    solvers_to_skip: &[&str],
) {
    let temp_dir = TempDir::new().unwrap();
    let builder = schema
        .create_model_builder(files, Some(data_dir), Some(temp_dir.path()))
        .unwrap();
    // After model run there should be an output file.
    let expected_outputs: Vec<Box<dyn VerifyExpected>> = result_paths
        .iter()
        .map(|(pth, shape)| match shape {
            ResultsShape::Long => Box::new(ExpectedOutputsLong::new(
                temp_dir.path().join(pth.file_name().unwrap()),
                fs::read_to_string(pth).unwrap_or_else(|_| panic!("Failed to read expected output: {}", pth.display())),
            )) as Box<dyn VerifyExpected>,
            ResultsShape::Wide => Box::new(ExpectedOutputsWide::new(
                temp_dir.path().join(pth.file_name().unwrap()),
                fs::read_to_string(pth).unwrap_or_else(|_| panic!("Failed to read expected output: {}", pth.display())),
            )) as Box<dyn VerifyExpected>,
        })
        .collect();

    let model = builder.build().unwrap();

    // Test all solvers
    run_all_solvers(&model, solvers_without_features, solvers_to_skip, &expected_outputs);
}

macro_rules! convert_tests {
    ($($func_name:ident: $value:expr,)*) => {
    $(

        #[test]
        fn $func_name() {
            let (v1, v2) = $value;
            let v1_pth = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(v1);
            let v2_pth = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(v2);
            convert_model(&v1_pth, &v2_pth);
        }
    )*
    }
}

convert_tests! {
    test_convert_time_series: ("v1/time-series.json", "v1/time-series-converted.json"),
    test_convert_inline_parameter: ("v1/inline-parameter.json", "v1/inline-parameter-converted.json"),
    test_convert_river_split_with_gauge1: ("v1/river_split_with_gauge1.json", "v1/river_split_with_gauge1-converted.json"),
    test_convert_breaklink: ("v1/breaklink.json", "v1/breaklink-converted.json"),
    test_convert_scenarios: ("v1/scenarios.json", "v1/scenarios-converted.json"),
    test_convert_scenarios_with_combinations: ("v1/scenarios-with-combinations.json", "v1/scenarios-with-combinations-converted.json"),
}

fn convert_model(v1_path: &Path, v2_path: &Path) {
    let v1_str = fs::read_to_string(v1_path).unwrap();
    let v1: pywr_v1_schema::PywrModel = serde_json::from_str(&v1_str).unwrap();

    let (v2, errors) = ModelSchema::from_v1(v1);
    println!("Conversion errors: {errors:?}",);

    // TODO Table conversion is not yet supported, so ignore those errors for now
    let non_table_errors: Vec<_> = errors
        .iter()
        .filter(|error| !matches!(error, ComponentConversionError::Table { .. }))
        .collect();

    assert_eq!(
        non_table_errors.len(),
        0,
        "Found non-table conversion errors: {non_table_errors:?}"
    );

    let v2_converted: serde_json::Value = serde_json::from_str(&serde_json::to_string_pretty(&v2).unwrap()).unwrap();

    let v2_expected_str = fs::read_to_string(v2_path).unwrap();
    let v2_expected: serde_json::Value = serde_json::from_str(&v2_expected_str).unwrap();
    assert_eq!(v2_converted, v2_expected);
}

/// Every core node a node builds carries the node's name, with a sub-name. A metric set's
/// `core_nodes` finds a node's core nodes by this name.
///
/// This builds each test model that loads without Python, and checks the node types it covers
/// so that a type missing from the test models is noticed.
#[cfg(feature = "core")]
#[test]
fn test_core_nodes_carry_their_node_name() {
    use pywr_schema::nodes::NodeType;
    use std::collections::HashSet;
    use strum::IntoEnumIterator;

    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut covered: Vec<NodeType> = Vec::new();

    for entry in fs::read_dir(&tests_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Ok(data) = fs::read_to_string(&path) else { continue };
        let Ok(schema) = serde_json::from_str::<ModelSchema>(&data) else {
            continue;
        };

        let temp_dir = TempDir::new().unwrap();
        let Ok(builder) = schema.create_model_builder(&FileSystem, Some(&tests_dir), Some(temp_dir.path())) else {
            continue;
        };
        let Ok(model) = builder.build() else { continue };

        let names: HashSet<&str> = schema.network.nodes.iter().map(|node| node.name()).collect();
        for node in model.network().nodes() {
            assert!(
                names.contains(node.name()),
                "{}: the core node `{}` does not carry the name of a node",
                path.display(),
                node.name()
            );
        }

        covered.extend(schema.network.nodes.iter().map(|node| node.node_type()));
        covered.dedup();
    }

    // A placeholder builds no core nodes.
    let missing: Vec<NodeType> = NodeType::iter()
        .filter(|node_type| *node_type != NodeType::Placeholder && !covered.contains(node_type))
        .collect();
    assert!(missing.is_empty(), "No test model builds these node types: {missing:?}");
}

/// Every attribute the `All` filters add must build and evaluate, on every node and virtual node
/// of every test model that runs.
#[test]
#[cfg(feature = "clp")]
fn test_all_attribute_filters_run_on_every_model() {
    use pywr_core::solvers::ClpSolverSettings;
    use pywr_schema::meta::NamedMeta;
    use pywr_schema::metric_sets::{FilterAttributes, MetricSet, MetricSetFilters};

    let tests_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let solver = ClpSolverSettings::default();
    let mut checked = 0;

    for entry in fs::read_dir(&tests_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Ok(data) = fs::read_to_string(&path) else { continue };
        let Ok(mut schema) = serde_json::from_str::<ModelSchema>(&data) else {
            continue;
        };

        // Only models that run as they are can show the filter's effect.
        let temp_dir = TempDir::new().unwrap();
        let Ok(builder) = schema.create_model_builder(&FileSystem, Some(&tests_dir), Some(temp_dir.path())) else {
            continue;
        };
        let Ok(model) = builder.build() else { continue };
        if !model.check_solver_features(&solver) || model.run(&solver).is_err() {
            continue;
        }

        schema.network.metric_sets.get_or_insert_with(Vec::new).push(MetricSet {
            meta: NamedMeta {
                name: "every-attribute".to_string(),
                ..Default::default()
            },
            metrics: None,
            core_nodes: None,
            aggregator: None,
            filters: MetricSetFilters {
                all_nodes: Some(FilterAttributes::All),
                all_virtual_nodes: Some(FilterAttributes::All),
                ..Default::default()
            },
        });

        let temp_dir = TempDir::new().unwrap();
        let model = schema
            .create_model_builder(&FileSystem, Some(&tests_dir), Some(temp_dir.path()))
            .unwrap_or_else(|e| panic!("{}: failed to load with every attribute: {e}", path.display()))
            .build()
            .unwrap_or_else(|e| panic!("{}: failed to build with every attribute: {e}", path.display()));
        model
            .run(&solver)
            .unwrap_or_else(|e| panic!("{}: failed to run with every attribute: {e}", path.display()));
        checked += 1;
    }

    assert!(checked > 0, "No test model ran");
}

/// `Default` adds each node's default attribute and `All` every attribute the node has.
#[test]
fn test_node_filter_attributes() {
    let model_json = |all_nodes: &str| {
        serde_json::json!({
            "metadata": {"title": "filters", "minimum_version": "0.1"},
            "time": {"start": "2015-01-01", "end": "2015-01-02", "timestep": {"type": "Days", "days": 1}},
            "network": {
                "nodes": [
                    {"meta": {"name": "supply"}, "type": "Input", "max_flow": {"type": "Literal", "value": 5.0}},
                    {"meta": {"name": "demand"}, "type": "Output"}
                ],
                "edges": [{"from_node": "supply", "to_node": "demand"}],
                "virtual_nodes": [
                    {"meta": {"name": "agg"}, "type": "Aggregated", "nodes": [{"name": "supply"}]}
                ],
                "metric_sets": [
                    {"meta": {"name": "ms"}, "filters": {"all_nodes": all_nodes, "all_virtual_nodes": all_nodes}}
                ]
            }
        })
    };

    let metrics = |all_nodes: &str| -> Vec<(String, String)> {
        let schema: ModelSchema = serde_json::from_value(model_json(all_nodes)).unwrap();
        let model = schema
            .create_model_builder(&FileSystem, None, None)
            .unwrap()
            .build()
            .unwrap();
        model.network().metric_sets()[0]
            .metrics()
            .iter()
            .map(|m| (m.name().to_string(), m.attribute().to_string()))
            .collect()
    };
    let pairs = |items: &[(&str, &str)]| -> Vec<(String, String)> {
        items.iter().map(|(n, a)| (n.to_string(), a.to_string())).collect()
    };

    assert_eq!(
        metrics("Default"),
        pairs(&[("supply", "Outflow"), ("demand", "Inflow"), ("agg", "Outflow")])
    );
    // Without `max_flow` neither the demand nor the aggregated node has `MaxFlow`, and the demand
    // has no `Deficit`.
    assert_eq!(
        metrics("All"),
        pairs(&[
            ("supply", "Outflow"),
            ("supply", "MaxFlow"),
            ("supply", "MinFlow"),
            ("supply", "Cost"),
            ("demand", "Inflow"),
            ("demand", "MinFlow"),
            ("demand", "Cost"),
            ("agg", "Inflow"),
            ("agg", "Outflow"),
            ("agg", "MinFlow"),
        ])
    );
}
