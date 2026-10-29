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

Both methods take a `solver_name`, which defaults to `"clp"`. Problems can be evaluated with the
single-scenario solvers (`"clp"`, `"cbc"` and `"highs"`) and with the multi-scenario solvers
(`"ipm-simd"`, `"clipm-f32"` and `"clipm-f64"`), which solve all of a model's scenarios
together. Which solvers are available depends on the features Pywr was built with.

With the OpenCL solvers (`"clipm-f32"` and `"clipm-f64"`), `evaluate_batch` evaluates the sets
of values one at a time rather than in parallel. These solvers already solve all of a model's
scenarios in parallel on the device, so evaluating several sets of values at once would only
compete for the same device.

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
