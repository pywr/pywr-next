from collections.abc import Sequence
from datetime import datetime
from os import PathLike
from typing import Literal

import pyarrow as pa

class ParameterInfo:
    """Provides data for a custom Pywr parameter.

    This is a read-only object that provides information that can be used for custom parameters in Pywr. It
    is passed as the first argument to the `before` and `after` methods of custom parameter objects.
    """

    @property
    def timestep(self) -> Timestep:
        """Returns the current time-step object."""

    @property
    def scenario_index(self) -> ScenarioIndex:
        """Returns the current scenario index object."""

    def get_metric(self, name: str) -> float:
        """Returns a metric by name.

        Args:
            name: The name of the metric to retrieve.
        """

    def get_index(self, name: str) -> int:
        """Returns the index of a component by name.

        Args:
            name: The name of the component to retrieve the index for.
        """

class Timestep:
    """Represents a single time-step in a simulation.

    This is a read-only object that provides information about the current time-step.
    """

    @property
    def is_first(self) -> bool:
        """Returns true if this is the first time-step."""

    @property
    def days(self) -> float:
        """Returns the duration of the time-step in number of days including any fractional part."""

    @property
    def date(self) -> datetime:
        """Returns the date of the time-step."""

    @property
    def day(self) -> int:
        """Returns the day of the time-step."""

    @property
    def month(self) -> int:
        """Returns the month of the time-step."""

    @property
    def year(self) -> int:
        """Returns the year of the time-step."""

    @property
    def index(self) -> int:
        """Returns the current time-step index."""

    @property
    def day_of_year(self) -> int:
        """Returns the day of the year index of the timestep.

        The day of the year is one-based, meaning January 1st is day 1 and December 31st is day 365 (or 366 in leap years).
        """

    @property
    def day_of_year_index(self) -> int:
        """Returns the day of the year index of the timestep.

        The index is zero-based and accounts for leaps days. In non-leap years, 1 i to the index for
        days after Feb 28th.
        """

    @property
    def fractional_day_of_year(self) -> float:
        """Returns the fraction day of the year of the timestep.

        The index is zero-based and accounts for leaps days. In non-leap years, 1 is added to the index for
        days after Feb 28th. The fractional part is the fraction of the day that has passed since midnight
        (calculated to the nearest second).
        """

    @property
    def is_leap_year(self) -> bool:
        """Returns true if the year of the timestep is a leap year."""

class ScenarioIndex:
    """Represents a scenario index in a Pywr model.

    This is a read-only object that provides information about the current scenario index.
    """

    @property
    def simulation_id(self) -> int:
        """Returns the current simulation id."""

    @property
    def simulation_indices(self) -> list[int]:
        """Returns indices for each scenario group for this simulation."""

class ModelSchema:
    def __init__(
        self,
        title: str,
        start: datetime,
        end: datetime,
    ) -> None: ...
    @classmethod
    def from_path(cls, path: PathLike) -> ModelSchema:
        """Create a new schema object from a file path.

        Args:
            path: The path to the schema JSON file.
        """

    @classmethod
    def from_json_string(cls, json_string: str) -> ModelSchema:
        """Create a new schema object from a JSON string.

        Args:
            json_string: The JSON string representing the schema.
        """

    def to_json_string(self) -> str:
        """Serialize the schema to a JSON string."""

    def build(
        self, data_path: PathLike | None = None, output_path: PathLike | None = None
    ) -> Model:
        """Build the schema in to a Pywr model."""

    def build_problem(
        self,
        problem_config: ProblemConfig,
        data_path: PathLike | None = None,
        output_path: PathLike | None = None,
    ) -> ModelProblem:
        """Build the schema in to a Pywr model, and create an optimisation problem for it.

        Args:
            problem_config: The variables, objectives and constraints of the problem.
            data_path: Optional path to the model's input data.
            output_path: Optional path for the model's outputs.
        """

class MultiNetworkModelSchema:
    def __init__(
        self,
        title: str,
        start: datetime,
        end: datetime,
    ) -> None: ...
    @classmethod
    def from_path(cls, path: PathLike) -> MultiNetworkModelSchema:
        """Create a new schema object from a file path.

        Args:
            path: The path to the schema JSON file.
        """

    @classmethod
    def from_json_string(cls, json_string: str) -> MultiNetworkModelSchema:
        """Create a new schema object from a JSON string.

        Args:
            json_string: The JSON string representing the schema.
        """

    def to_json_string(self) -> str:
        """Serialize the schema to a JSON string."""

    def build(
        self, data_path: PathLike | None = None, output_path: PathLike | None = None
    ) -> MultiNetworkModel:
        """Build the schema in to a Pywr model."""

    def build_problem(
        self,
        problem_config: ProblemConfig,
        data_path: PathLike | None = None,
        output_path: PathLike | None = None,
    ) -> MultiNetworkModelProblem:
        """Build the schema in to a Pywr multi-network model, and create an optimisation
        problem for it.

        Each variable, objective and constraint in the problem config must give the
        `network` it belongs to.

        Args:
            problem_config: The variables, objectives and constraints of the problem.
            data_path: Optional path to the model's input data.
            output_path: Optional path for the model's outputs.
        """

class Model:
    def run(
        self,
        solver_name: str,
        solver_kwargs: dict | None = None,
        *,
        component_timings: bool = False,
    ) -> ModelResult:
        """Run the model using the specified solver.

        Args:
            solver_name: The name of the solver to use.
            solver_kwargs: Optional keyword arguments to pass to the solver.
            component_timings: Collect and report the time spent in each component.
                This slows the run down.
        """

class MultiNetworkModel:
    def run(
        self,
        solver_name: str,
        solver_kwargs: dict | None = None,
        *,
        component_timings: bool = False,
    ) -> MultiNetworkModelResult:
        """Run the model using the specified solver.

        Args:
            solver_name: The name of the solver to use.
            solver_kwargs: Optional keyword arguments to pass to the solver.
            component_timings: Collect and report the time spent in each component.
                This slows the run down.
        """

class ModelResult:
    @property
    def network_result(self) -> NetworkResult:
        """Returns the network result object."""

    @property
    def timings(self) -> ModelTimings:
        """Returns the model timings object."""

class ProblemConfig:
    """The definition of an optimisation problem for a model.

    This defines the variable parameters, and the objectives and constraints, which are
    calculated from the aggregated values of the model's outputs.
    """

    @classmethod
    def from_path(cls, path: PathLike) -> ProblemConfig:
        """Create a new problem config from a file path.

        Args:
            path: The path to the problem config JSON file.
        """

    @classmethod
    def from_json_string(cls, json_string: str) -> ProblemConfig:
        """Create a new problem config from a JSON string.

        Args:
            json_string: The JSON string representing the problem config.
        """

    def to_json_string(self) -> str:
        """Serialize the problem config to a JSON string."""

class ModelProblem:
    """An optimisation problem for a model.

    Each evaluation runs the model with the given variable values and returns the values of
    the objectives and constraints. Evaluations are independent, so `evaluate_batch` runs
    them in parallel.
    """

    @property
    def size(self) -> tuple[int, int]:
        """The number of float and integer variable values required."""

    def lower_bounds(self) -> tuple[list[float], list[int]]:
        """The lower bounds of the float and integer variable values."""

    def upper_bounds(self) -> tuple[list[float], list[int]]:
        """The upper bounds of the float and integer variable values."""

    @property
    def variables(self) -> list[ProblemVariable]:
        """The problem's variables, in the order of their values."""

    @property
    def labels_f64(self) -> list[str]:
        """A label for each float value, of the form `name[label]`.

        The labels do not include the network, so they may repeat in a multi-network model.
        """

    @property
    def labels_u64(self) -> list[str]:
        """A label for each integer value, of the form `name[label]`.

        The labels do not include the network, so they may repeat in a multi-network model.
        """

    def variable_groups(self) -> dict[str, list[ProblemVariable]]:
        """A dictionary from each group name to the variables in that group."""

    def describe_json(self) -> str:
        """The description of the problem's variables as a JSON string.

        The JSON mirrors the variable descriptions, and its format is not yet stable.
        """

    @property
    def objective_names(self) -> list[str]:
        """The names of the outputs used as objectives."""

    @property
    def objective_senses(self) -> list[Literal["Minimise", "Maximise"]]:
        """Whether each objective should be minimised or maximised."""

    @property
    def constraint_names(self) -> list[str]:
        """The names of the outputs used as constraints."""

    @property
    def constraint_bounds(self) -> list[tuple[float | None, float | None]]:
        """The lower and upper bound of each constraint, or `None` if not defined."""

    def evaluate(
        self,
        values_f64: Sequence[float],
        values_u64: Sequence[int] | None = None,
        solver_name: str = "clp",
        solver_kwargs: dict | None = None,
    ) -> Evaluation:
        """Evaluate the problem with the given variable values.

        Args:
            values_f64: The float variable values.
            values_u64: The integer variable values, if the problem has any.
            solver_name: The name of the solver to use.
            solver_kwargs: Optional keyword arguments to pass to the solver.
        """

    def evaluate_batch(
        self,
        values_f64: Sequence[Sequence[float]],
        values_u64: Sequence[Sequence[int]] | None = None,
        solver_name: str = "clp",
        solver_kwargs: dict | None = None,
    ) -> list[Evaluation]:
        """Evaluate the problem with each set of variable values in parallel.

        The number of threads used can be controlled with the `RAYON_NUM_THREADS`
        environment variable.

        Args:
            values_f64: A set of float variable values for each evaluation.
            values_u64: A set of integer variable values for each evaluation, if the
                problem has any.
            solver_name: The name of the solver to use.
            solver_kwargs: Optional keyword arguments to pass to the solver.
        """

class MultiNetworkModelProblem:
    """An optimisation problem for a multi-network model.

    This is the same as `ModelProblem`, except that each objective and constraint belongs
    to one of the model's networks. The variable values are in the order the variables are
    listed in the problem config, regardless of which network they belong to.
    """

    @property
    def size(self) -> tuple[int, int]:
        """The number of float and integer variable values required."""

    def lower_bounds(self) -> tuple[list[float], list[int]]:
        """The lower bounds of the float and integer variable values."""

    def upper_bounds(self) -> tuple[list[float], list[int]]:
        """The upper bounds of the float and integer variable values."""

    @property
    def variables(self) -> list[ProblemVariable]:
        """The problem's variables, in the order of their values."""

    @property
    def labels_f64(self) -> list[str]:
        """A label for each float value, of the form `name[label]`.

        The labels do not include the network, so they may repeat in a multi-network model.
        """

    @property
    def labels_u64(self) -> list[str]:
        """A label for each integer value, of the form `name[label]`.

        The labels do not include the network, so they may repeat in a multi-network model.
        """

    def variable_groups(self) -> dict[str, list[ProblemVariable]]:
        """A dictionary from each group name to the variables in that group."""

    def describe_json(self) -> str:
        """The description of the problem's variables as a JSON string.

        The JSON mirrors the variable descriptions, and its format is not yet stable.
        """

    @property
    def objective_names(self) -> list[str]:
        """The names of the outputs used as objectives."""

    @property
    def objective_networks(self) -> list[str]:
        """The names of the networks of the outputs used as objectives."""

    @property
    def objective_senses(self) -> list[Literal["Minimise", "Maximise"]]:
        """Whether each objective should be minimised or maximised."""

    @property
    def constraint_names(self) -> list[str]:
        """The names of the outputs used as constraints."""

    @property
    def constraint_networks(self) -> list[str]:
        """The names of the networks of the outputs used as constraints."""

    @property
    def constraint_bounds(self) -> list[tuple[float | None, float | None]]:
        """The lower and upper bound of each constraint, or `None` if not defined."""

    def evaluate(
        self,
        values_f64: Sequence[float],
        values_u64: Sequence[int] | None = None,
        solver_name: str = "clp",
        solver_kwargs: dict | None = None,
    ) -> Evaluation:
        """Evaluate the problem with the given variable values.

        Args:
            values_f64: The float variable values.
            values_u64: The integer variable values, if the problem has any.
            solver_name: The name of the solver to use.
            solver_kwargs: Optional keyword arguments to pass to the solver.
        """

    def evaluate_batch(
        self,
        values_f64: Sequence[Sequence[float]],
        values_u64: Sequence[Sequence[int]] | None = None,
        solver_name: str = "clp",
        solver_kwargs: dict | None = None,
    ) -> list[Evaluation]:
        """Evaluate the problem with each set of variable values in parallel.

        The number of threads used can be controlled with the `RAYON_NUM_THREADS`
        environment variable.

        Args:
            values_f64: A set of float variable values for each evaluation.
            values_u64: A set of integer variable values for each evaluation, if the
                problem has any.
            solver_name: The name of the solver to use.
            solver_kwargs: Optional keyword arguments to pass to the solver.
        """

class ProblemVariable:
    """A variable of an optimisation problem, and the position of its values."""

    @property
    def name(self) -> str:
        """The name of the variable parameter."""

    @property
    def network(self) -> str | None:
        """The name of the network of the parameter, or `None` for a single-network model."""

    @property
    def config_type(self) -> str:
        """The type of the variable config, such as `"MonthlyProfile"`."""

    @property
    def groups(self) -> list[str]:
        """The names of the groups of related variables this variable belongs to."""

    @property
    def description(self) -> str | None:
        """A description of what the variable controls, if one was given."""

    @property
    def f64(self) -> slice:
        """The positions of the variable's values in the problem's float values."""

    @property
    def u64(self) -> slice:
        """The positions of the variable's values in the problem's integer values."""

    @property
    def f64_labels(self) -> list[str]:
        """A label for each of the variable's float values, such as `"Jan"`."""

    @property
    def u64_labels(self) -> list[str]:
        """A label for each of the variable's integer values, such as `"point[0].day"`."""

    @property
    def links(self) -> list[ValueLink]:
        """Links between the variable's values that describe one thing."""

class ValueLink:
    """Values of a variable that describe one thing, such as an RBF profile point."""

    @property
    def name(self) -> str:
        """The name of the thing the values describe, such as `"point[0]"`."""

    @property
    def f64(self) -> list[int]:
        """The positions of the linked values in the problem's float values."""

    @property
    def u64(self) -> list[int]:
        """The positions of the linked values in the problem's integer values."""

class Evaluation:
    """The result of evaluating a `ModelProblem` or `MultiNetworkModelProblem`."""

    @property
    def objectives(self) -> list[float]:
        """The objective values, in the order of the problem's objectives."""

    @property
    def constraints(self) -> list[float]:
        """The constraint values, in the order of the problem's constraints."""

    @property
    def constraint_violations(self) -> list[float]:
        """The amount each constraint value is outside its bounds (zero if satisfied)."""

    @property
    def is_feasible(self) -> bool:
        """Whether all the constraints are satisfied."""

class MultiNetworkModelResult:
    def network_results(self, name: str) -> NetworkResult:
        """Get the network result for a specific network by name.

        Args:
            name: The name of the network to retrieve the results for.
        """

    @property
    def timings(self) -> MultiNetworkModelTimings:
        """Returns the model timings object."""

class GroupedValues:
    """The aggregated values of an output, one for each combination of the scenario groups
    that its aggregation leaves unaggregated."""

    @property
    def groups(self) -> list[str]:
        """The names of the scenario groups that are not aggregated, in the order of the
        model's scenario domain. Empty when every group is aggregated."""

    @property
    def labels(self) -> list[tuple[str, ...]]:
        """The scenario labels of each value, one for each of the unaggregated groups."""

    @property
    def indices(self) -> list[tuple[int, ...]]:
        """The scenario indices of each value, one for each of the unaggregated groups.

        These are the indices in the full group, even when only a subset of the group is
        simulated.
        """

    @property
    def values(self) -> list[float]:
        """The values, in the order their first scenario was simulated."""

    def to_dict(self) -> dict[tuple[str, ...], float]:
        """The values in a dictionary, keyed by the tuple of their scenario labels."""

    def __len__(self) -> int: ...

class NetworkResult:
    def aggregated_value(self, name: str) -> float:
        """Get the aggregated value of a recorder by name, if it exists and can be aggregated.

        An output whose aggregation leaves any scenario group unaggregated has no single
        value; use `aggregated_values` for it.

        Args:
            name: The name of the output to retrieve.
        """

    def aggregated_values(self, name: str) -> GroupedValues:
        """Get the aggregated values of a recorder by name, if it exists and can be aggregated.

        There is one value for each combination of the scenario groups that the output's
        aggregation leaves unaggregated, or a single value when every group is aggregated.

        Args:
            name: The name of the output to retrieve.
        """

    def to_record_batch(self, name: str) -> pa.RecordBatch:
        """Get the output of a recorder by name as an Arrow record batch.

        Args:
            name: The name of the output to retrieve.
        """

    def output_names(self) -> list[str]:
        """Get a list of all available output names."""

class ModelTimings:
    @property
    def total_duration(self) -> float:
        """Total duration of the model run in seconds."""

    @property
    def speed(self) -> float:
        """Model speed in timesteps per second."""

class MultiNetworkModelTimings:
    @property
    def total_duration(self) -> float:
        """Total duration of the model run in seconds."""

    @property
    def speed(self) -> float:
        """Model speed in timesteps per second."""

class Metric: ...
class ComponentConversionError: ...
class ConversionError: ...

def convert_model_from_v1_json_string(
    data: str,
) -> tuple[ModelSchema, list[ComponentConversionError]]: ...
def convert_metric_from_v1_json_string(data: str) -> Metric: ...
def export_schema(out_path: PathLike) -> None: ...

class PywrError(Exception): ...
class SchemaReadError(PywrError): ...
class SchemaBuildError(PywrError): ...
class MultiNetworkSchemaBuildError(PywrError): ...
class NetworkBuildError(PywrError): ...
class NetworkTransferError(PywrError): ...
class SetupError(PywrError): ...
class StepError(PywrError): ...
class FinaliseError(PywrError): ...
class AggregationError(PywrError): ...
class RecorderDoesNotSupportAggregation(PywrError): ...
class ProblemBuildError(PywrError): ...
class ProblemEvaluateError(PywrError): ...

def run_server(socket_name: str): ...
