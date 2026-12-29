# Optimisation

Pywr models can be used with optimisation algorithms, such as multi-objective evolutionary
algorithms, to search for good values of some of a model's parameters. The algorithm repeatedly
chooses values for these _variable_ parameters, runs the model with them, and uses the results to
calculate the _objectives_ (values to minimise or maximise) and _constraints_ (values that must be
within bounds).

Pywr does not include any optimisation algorithms. Instead, it provides a way to define a problem
for a model, and to evaluate the problem for given variable values, which can be used with an
optimisation library of your choice.

## Defining a problem

A problem is defined in a JSON file that is separate from the model, so that a model can be used
with different problems. The file has three sections:

- `variables`: the parameters whose values can be varied, and how. The values of the variables
  are given as a list, and are split between the parameters in the order they are listed here.
- `objectives`: the outputs whose aggregated values are minimised or maximised.
- `constraints` (optional): the outputs whose aggregated values must be within a lower and/or
  upper bound.

Objectives and constraints refer to outputs by name. The outputs must be able to aggregate their
results to a single value, such as a `Memory` output with a time and scenario aggregation.

The example below defines a problem for a model with a single demand. The demand is variable
between 0.0 and 20.0. The objectives are to minimise the mean demand and to maximise the mean
delivered flow, and a constraint requires the mean delivered flow to be at least 5.0.

```json
{{#include ../py-listings/optimisation/problem.json}}
```

### Variable parameters

Each variable parameter has a `config` whose `type` depends on the type of the parameter:

| Config type          | Parameter types        | Variable values                                                           |
|----------------------|------------------------|---------------------------------------------------------------------------|
| `ActivationFunction` | `Constant`, `Offset`   | One value, transformed by the activation function.                        |
| `MonthlyProfile`     | `MonthlyProfile`       | Twelve values, one for each month, within the given bounds.               |
| `RbfProfile`         | `RbfProfile`           | One value per point, and optionally one day of the year per point.        |

Activation functions transform the variable value before it is used by the parameter. For
example, the `Unit` function uses the value directly within its `min` and `max`, while the
`BinaryStep` function returns one of two values depending on whether the variable value is
positive. This allows, for example, a binary-like decision to be represented by a continuous
variable.

Most variable values are floats. The day of the year of an `RbfProfile`'s points are integers,
and are given separately from the float values.

### Grouping related variables

Each variable can also list the `groups` of related variables it belongs to, and give a
`description` of what it controls. Variables that share a group name are related, such as the
control curves and release rule of one reservoir, and a variable can belong to several groups.
Groups do not change how the variable is applied, but optimisation tools can use them, for example
to perturb all the variables of one reservoir together.

```json
{
  "name": "res-a-upper-cc",
  "groups": ["reservoir-a", "control-curves"],
  "description": "Upper control curve for reservoir A",
  "config": {"type": "MonthlyProfile", "upper_bounds": [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]}
}
```

### Multi-network models

A problem can also be defined for a [multi-network model](./multi_models.md). Each variable,
objective and constraint must then give the `network` it belongs to, and `network` must not be
given for a single-network model. The variable values are still split between the parameters in
the order they are listed, regardless of which network they belong to.

The example below makes the demand of each of two networks variable, where the second network is
supplied by the flow delivered by the first. Its objectives are to maximise the mean delivered flow
of each network.

```json
{{#include ../../pywr-schema/tests/multi-problem1/problem.json}}
```

In Python, the problem is built with `MultiNetworkModelSchema.build_problem`, which returns a
`MultiNetworkModelProblem`. This has the same methods as a `ModelProblem`, and also gives the
network of each objective and constraint (`objective_networks` and `constraint_networks`).

## Evaluating a problem in Python

A problem is built from a model schema and a `ProblemConfig`:

[//]: # (@formatter:off)

```python,ignore
{{ #include ../py-listings/optimisation/random_search.py:build}}
```

[//]: # (@formatter:on)

The `ModelProblem` gives the number of variable values (`size`), their bounds (`lower_bounds()`
and `upper_bounds()`), and the names and senses of the objectives and constraints. Its
`evaluate` method runs the model with the given variable values, and returns an `Evaluation` of
the objective and constraint values. `evaluate_batch` evaluates several sets of values in
parallel, which is useful for population-based algorithms.

The problem also describes its variables. `variables` gives a `ProblemVariable` for each variable,
in the order of its values, with:

- its parameter `name`, `network` (for a multi-network model), `config_type`, `groups` and
  `description`;
- `f64` and `u64`, slices that give the positions of its values in the float and integer values;
- `f64_labels` and `u64_labels`, a label for each of its values, such as `Jan` for a monthly
  profile or `point[0].day` for an RBF profile;
- `links`, which link values that describe one thing. An RBF profile has one link per point,
  which pairs the point's float value with its integer day of the year.

`labels_f64` and `labels_u64` give a label for every value, such as `demand[value]`, which can be
used to name the columns of a table of variable values. These labels do not include the network,
so in a multi-network model two parameters with the same name in different networks have the same
labels; use the `name` and `network` of each `ProblemVariable` where a unique key is needed.
`variable_groups()` returns a dictionary from each group name to the variables in it, and
`describe_json()` returns the description of the variables as JSON for other tools.

[//]: # (@formatter:off)

```python,ignore
{{ #include ../py-listings/optimisation/random_search.py:describe}}
```

[//]: # (@formatter:on)

The objective values are returned as calculated, so objectives that are maximised are not
negated. `Evaluation.constraint_violations` gives the amount by which each constraint is outside
its bounds, which is zero when the constraint is satisfied.

The listing below uses a simple random search to find the values that give the best trade-off
between the two objectives.

[//]: # (@formatter:off)

```python,ignore
{{ #include ../py-listings/optimisation/random_search.py:search}}
```

[//]: # (@formatter:on)

> **Note:** Each evaluation sets up and runs the model from scratch, including all of its outputs.
> Outputs that write files, such as CSV or HDF5 outputs, will rewrite their files on every
> evaluation. Models used for optimisation should normally only use `Memory` outputs.
