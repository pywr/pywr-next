import json
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq
import pytest
from pywr import (
    METRIC_EXTENSION_NAME,
    CoreNodeSource,
    EdgeSource,
    MetricColumnExtensionType,
    MetricColumnMetadata,
    ModelSchema,
    NodeSource,
    ParameterSource,
    ProjectRunMetadata,
    RunMetadata,
    ScenarioGroupMetadata,
    ScenarioMetadata,
    SourceFileMetadata,
    get_run_metadata,
    get_scenario_groups,
    get_scenarios,
    metric_source_from_dict,
    register_metric_extension_type,
    scenario_to_pandas,
)


def test_metric_extension_metadata_round_trips_through_ipc_stream():
    metadata = MetricColumnMetadata(
        metric_set="outputs",
        source=NodeSource(name="reservoir", node_type="Storage"),
        attribute="volume",
    )
    extension = MetricColumnExtensionType(metadata, 2)
    field = pa.field(
        "outputs.reservoir.volume",
        extension.storage_type,
        nullable=False,
        metadata={
            b"ARROW:extension:name": METRIC_EXTENSION_NAME.encode(),
            b"ARROW:extension:metadata": extension.__arrow_ext_serialize__(),
        },
    )
    schema = pa.schema(
        [
            pa.field("time_start", pa.timestamp("ms")),
            pa.field("time_end", pa.timestamp("ms")),
            field,
        ],
        metadata={
            b"PYWR_SCENARIOS": b'[{"simulation_id":0,"simulation_indices":[0],"scenario_labels":["a"]},'
            b'{"simulation_id":1,"simulation_indices":[1],"scenario_labels":["b"]}]',
            b"PYWR_SCENARIO_GROUPS": b'[{"name":"case","size":2}]',
        },
    )
    sink = pa.BufferOutputStream()
    with pa.ipc.new_stream(sink, schema) as writer:
        writer.write_batch(
            pa.record_batch(
                [
                    pa.array([0, 1], type=pa.timestamp("ms")),
                    pa.array([1, 2], type=pa.timestamp("ms")),
                    pa.array([[1.5, None], [2.5, 3.5]], type=extension.storage_type),
                ],
                schema=schema,
            )
        )

    reader = pa.ipc.open_stream(sink.getvalue())
    result = reader.read_next_batch()
    result_type = result.schema.field("outputs.reservoir.volume").type

    assert isinstance(result_type, MetricColumnExtensionType)
    assert result_type.extension_name == METRIC_EXTENSION_NAME
    assert result_type.storage_type == extension.storage_type
    assert result_type.metadata == metadata
    assert result.column(2).storage.to_pylist() == [[1.5, None], [2.5, 3.5]]
    assert get_scenarios(result.schema) == [
        ScenarioMetadata(0, [0], ["a"]),
        ScenarioMetadata(1, [1], ["b"]),
    ]
    assert get_scenario_groups(result.schema) == [ScenarioGroupMetadata("case", 2)]
    frame = scenario_to_pandas(pa.Table.from_batches([result]), 1)
    assert frame["outputs.reservoir.volume"].isna().iloc[0]
    assert frame["outputs.reservoir.volume"].iloc[1] == 3.5
    with pytest.raises(IndexError, match="out of range"):
        scenario_to_pandas(pa.Table.from_batches([result]), 2)
    combined = scenario_to_pandas(pa.Table.from_batches([result, result]), 0)
    assert combined["outputs.reservoir.volume"].tolist() == [1.5, 2.5, 1.5, 2.5]


def test_metric_extension_serialization_and_validation():
    metadata = MetricColumnMetadata("nodes", NodeSource("demand", "Output"), "outflow")
    extension = MetricColumnExtensionType(metadata, 2)

    assert (
        MetricColumnExtensionType.__arrow_ext_deserialize__(
            extension.storage_type, extension.__arrow_ext_serialize__()
        ).metadata
        == metadata
    )

    with pytest.raises(TypeError, match="float64 storage"):
        MetricColumnExtensionType.__arrow_ext_deserialize__(pa.int64(), b"{}")
    with pytest.raises(ValueError, match="missing required"):
        MetricColumnExtensionType.__arrow_ext_deserialize__(
            extension.storage_type, b"{}"
        )


def test_metric_extension_records_a_network_only_when_it_has_one():
    single = MetricColumnMetadata("nodes", NodeSource("demand", "Output"), "outflow")
    serialized = MetricColumnExtensionType(single, 2).__arrow_ext_serialize__()
    assert "network" not in json.loads(serialized)

    multi = MetricColumnMetadata(
        "nodes", NodeSource("demand", "Output"), "outflow", network="supply"
    )
    extension = MetricColumnExtensionType(multi, 2)
    serialized = extension.__arrow_ext_serialize__()
    assert json.loads(serialized)["network"] == "supply"
    assert (
        MetricColumnExtensionType.__arrow_ext_deserialize__(
            extension.storage_type, serialized
        ).metadata
        == multi
    )

    with pytest.raises(TypeError, match="'network' must be a string or null"):
        MetricColumnMetadata.from_dict(
            {
                "metric_set": "nodes",
                "source": {"type": "Node", "name": "demand", "node_type": "Output"},
                "attribute": "outflow",
                "network": 1,
            }
        )


def test_metric_extension_registration_is_idempotent():
    register_metric_extension_type()


@pytest.mark.parametrize(
    ("key", "value", "error"),
    [
        (b"PYWR_SCENARIOS", b'{"simulation_id":0}', "list of objects"),
        (b"PYWR_SCENARIOS", b'[{"simulation_id":0}]', "missing required"),
        (
            b"PYWR_SCENARIOS",
            b'[{"simulation_id":true,"simulation_indices":[0],"scenario_labels":["a"]}]',
            "nonnegative integer",
        ),
        (
            b"PYWR_SCENARIOS",
            b'[{"simulation_id":0,"simulation_indices":[0],"schema_indices":[-1],"scenario_labels":["a"]}]',
            "schema_indices",
        ),
        (b"PYWR_SCENARIO_GROUPS", b'[{"name":"case","size":0}]', "positive integer"),
        (b"PYWR_SCENARIO_GROUPS", b"not json", "UTF-8 JSON"),
    ],
)
def test_scenario_metadata_rejects_invalid_values(key, value, error):
    reader = get_scenarios if key == b"PYWR_SCENARIOS" else get_scenario_groups
    with pytest.raises((TypeError, ValueError), match=error):
        reader(pa.schema([], metadata={key: value}))


def test_scenario_metadata_reads_schema_indices_when_present():
    metadata = {
        b"PYWR_SCENARIOS": b'[{"simulation_id":0,"simulation_indices":[0],"schema_indices":[2],"scenario_labels":["c"]},'
        b'{"simulation_id":1,"simulation_indices":[1],"scenario_labels":["d"]}]'
    }
    assert get_scenarios(pa.schema([], metadata=metadata)) == [
        ScenarioMetadata(0, [0], ["c"], schema_indices=[2]),
        ScenarioMetadata(1, [1], ["d"]),
    ]


def test_scenario_metadata_requires_schema_entries():
    with pytest.raises(ValueError, match="missing PYWR_SCENARIOS"):
        get_scenarios(pa.schema([]))
    with pytest.raises(ValueError, match="missing PYWR_SCENARIO_GROUPS"):
        get_scenario_groups(pa.schema([]))


def test_parquet_output_reads_as_the_arrow_stream_table(tmp_path: Path):
    output = {"metric_set": "nodes", "batch_size": 2}
    schema_data = {
        "metadata": {"title": "Arrow and Parquet outputs", "minimum_version": "0.1"},
        "scenarios": {
            "groups": [{"name": "case", "size": 2, "labels": ["dry", "wet"]}]
        },
        "time": {
            "start": "2015-01-01",
            "end": "2015-01-05",
            "timestep": {"type": "Days", "days": 1},
        },
        "network": {
            "nodes": [
                {
                    "meta": {"name": "supply"},
                    "type": "Input",
                    "max_flow": {"type": "Literal", "value": 15},
                },
                {
                    "meta": {"name": "demand"},
                    "type": "Output",
                    "max_flow": {"type": "Literal", "value": 10},
                },
            ],
            "edges": [{"from_node": "supply", "to_node": "demand"}],
            "metric_sets": [
                {
                    "meta": {"name": "nodes"},
                    "metrics": [
                        {"type": "Node", "name": "demand"},
                        {"type": "Node", "name": "supply"},
                    ],
                }
            ],
            "outputs": [
                {
                    "meta": {"name": "stream"},
                    "type": "ArrowStream",
                    "filename": "outputs.arrow",
                    **output,
                },
                {
                    "meta": {"name": "parquet"},
                    "type": "Parquet",
                    "filename": "outputs.parquet",
                    **output,
                },
            ],
        },
    }
    model = ModelSchema.from_json_string(json.dumps(schema_data)).build(
        data_path=tmp_path, output_path=tmp_path
    )
    model.run("clp")

    with pa.ipc.open_stream(tmp_path / "outputs.arrow") as reader:
        stream_table = reader.read_all()
    parquet_table = pq.read_table(tmp_path / "outputs.parquet")

    assert parquet_table.schema.equals(stream_table.schema, check_metadata=True)
    assert isinstance(parquet_table.schema.field(2).type, MetricColumnExtensionType)
    assert parquet_table.schema.field(2).type.metadata == MetricColumnMetadata(
        metric_set="nodes",
        source=NodeSource(name="demand", node_type="Output"),
        attribute="Inflow",
    )
    assert parquet_table.equals(stream_table)
    assert get_scenarios(parquet_table.schema) == get_scenarios(stream_table.schema)
    assert get_scenario_groups(parquet_table.schema) == [
        ScenarioGroupMetadata("case", 2)
    ]
    assert scenario_to_pandas(parquet_table, 1).equals(
        scenario_to_pandas(stream_table, 1)
    )


def test_run_metadata_is_read_when_present():
    assert get_run_metadata(pa.schema([])) is None

    value = {
        "run_name": "baseline",
        "project": {
            "definition": "with-option",
            "files": [{"path": "pywr-project.json", "sha256": "ab" * 32}],
        },
        "extra": {"analyst": "someone"},
    }
    schema = pa.schema([], metadata={b"PYWR_RUN": json.dumps(value).encode()})
    assert get_run_metadata(schema) == RunMetadata(
        run_name="baseline",
        project=ProjectRunMetadata(
            definition="with-option",
            files=[SourceFileMetadata(path="pywr-project.json", sha256="ab" * 32)],
        ),
        extra={"analyst": "someone"},
    )

    # Fields left out take their defaults, matching the Rust type.
    schema = pa.schema([], metadata={b"PYWR_RUN": b"{}"})
    assert get_run_metadata(schema) == RunMetadata()
    assert get_run_metadata(schema).extra == {}

    with pytest.raises(TypeError):
        get_run_metadata(pa.schema([], metadata={b"PYWR_RUN": b"[]"}))


def test_metric_sources_round_trip_and_label():
    sources = [
        (NodeSource("demand", "Output"), "demand"),
        (CoreNodeSource("res", "Link", sub_name="spill"), "res[spill]"),
        (CoreNodeSource("res", "Storage", sub_name="storage"), "res[storage]"),
        (EdgeSource("a", "b", from_slot="x"), "a[x]->b"),
        (ParameterSource("control", "Constant", parent="res"), "res.control"),
    ]
    for source, label in sources:
        assert metric_source_from_dict(source.to_dict()) == source
        assert source.label == label

    # The Rust writer emits every field, with null for an unset optional one.
    assert metric_source_from_dict(
        {
            "type": "Edge",
            "from_node": "a",
            "from_slot": None,
            "to_node": "b",
            "to_slot": None,
        }
    ) == EdgeSource("a", "b")
    assert EdgeSource("a", "b").to_dict() == {
        "type": "Edge",
        "from_node": "a",
        "to_node": "b",
        "from_slot": None,
        "to_slot": None,
    }

    with pytest.raises(ValueError, match="Unknown"):
        metric_source_from_dict({"type": "Widget", "name": "w"})
    with pytest.raises(ValueError, match="missing required"):
        metric_source_from_dict({"type": "Node", "name": "demand"})
    with pytest.raises(ValueError, match="unknown field"):
        metric_source_from_dict(
            {"type": "Node", "name": "demand", "node_type": "Output", "extra": "x"}
        )
    with pytest.raises(TypeError, match="must be a string"):
        metric_source_from_dict({"type": "Table", "name": 1})
