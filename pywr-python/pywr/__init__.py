from pathlib import Path

from ._pywr import (
    AggregationError,
    ComponentConversionError,
    ConversionError,
    Evaluation,
    FinaliseError,
    Metric,
    Model,
    ModelProblem,
    ModelResult,
    ModelSchema,
    ModelTimings,
    MultiNetworkModel,
    MultiNetworkModelProblem,
    MultiNetworkModelSchema,
    MultiNetworkModelTimings,
    MultiNetworkSchemaBuildError,
    NetworkBuildError,
    NetworkTransferError,
    ParameterInfo,
    ProblemBuildError,
    ProblemConfig,
    ProblemEvaluateError,
    ProblemVariable,
    PywrError,
    RecorderDoesNotSupportAggregation,
    ScenarioIndex,
    SchemaBuildError,
    SchemaReadError,
    SetupError,
    StepError,
    Timestep,
    ValueLink,
    convert_metric_from_v1_json_string,
    convert_model_from_v1_json_string,
    export_schema,
)
from .arrow import (
    METRIC_EXTENSION_NAME,
    MetricColumnExtensionType,
    MetricColumnMetadata,
    ProjectRunMetadata,
    RunMetadata,
    ScenarioGroupMetadata,
    ScenarioMetadata,
    SourceFileMetadata,
    get_run_metadata,
    get_scenario_groups,
    get_scenarios,
    register_metric_extension_type,
    scenario_to_pandas,
)

__all__ = [
    "METRIC_EXTENSION_NAME",
    "AggregationError",
    "ComponentConversionError",
    "ConversionError",
    "Evaluation",
    "FinaliseError",
    "Metric",
    "MetricColumnExtensionType",
    "MetricColumnMetadata",
    "Model",
    "ModelProblem",
    "ModelResult",
    "ModelSchema",
    "ModelTimings",
    "MultiNetworkModel",
    "MultiNetworkModelProblem",
    "MultiNetworkModelSchema",
    "MultiNetworkModelTimings",
    "MultiNetworkSchemaBuildError",
    "NetworkBuildError",
    "NetworkTransferError",
    "ParameterInfo",
    "ProblemBuildError",
    "ProblemConfig",
    "ProblemEvaluateError",
    "ProblemVariable",
    "ProjectRunMetadata",
    "PywrError",
    "RecorderDoesNotSupportAggregation",
    "RunMetadata",
    "ScenarioGroupMetadata",
    "ScenarioIndex",
    "ScenarioMetadata",
    "SchemaBuildError",
    "SchemaReadError",
    "SetupError",
    "SourceFileMetadata",
    "StepError",
    "Timestep",
    "ValueLink",
    "convert_metric_from_v1_json_string",
    "convert_model_from_v1_json_string",
    "export_schema",
    "get_run_metadata",
    "get_scenario_groups",
    "get_scenarios",
    "register_metric_extension_type",
    "run_from_path",
    "scenario_to_pandas",
]


def run_from_path(
    filename: Path,
    data_path: Path | None = None,
    output_path: Path | None = None,
    solver: str = "clp",
):
    """Load and run a Pywr model from a file path.

    If the `data_path` and `output_path` are not specified, they will be set to the
    directory containing the model file.
    """

    if data_path is None:
        data_path = filename.parent
    if output_path is None:
        output_path = filename.parent

    schema = ModelSchema.from_path(filename)
    model = schema.build(data_path=data_path, output_path=output_path)
    model.run(solver)
