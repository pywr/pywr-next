# Solvers

At every time-step Pywr allocates water by solving a linear program: the flow on each edge is a
variable, nodes and other components add constraints, and the costs on nodes make up the objective.
A solver is the library that solves these programs. Pywr has several, and the same model gives the
same allocation with any of them that supports its features, to within their tolerances.

## Choosing a solver

The solver is chosen when a model is run. With the command line:

```bash
pywr-cli run model.json --solver ipm-simd --threads 8
```

Apart from Clp, the solvers are optional and have to be enabled when Pywr is built, with the Cargo
feature of the same name:

| Solver               | Cargo feature | Method                          | Scenarios solved          |
|----------------------|---------------|---------------------------------|---------------------------|
| `clp` (the default)  | `clp`         | Simplex                         | One at a time             |
| `highs`              | `highs`       | Simplex, and branch and bound   | One at a time             |
| `cbc`                | `cbc`         | Simplex, and branch and bound   | One at a time             |
| `microlp`            | `microlp`     | Simplex, and branch and bound   | One at a time             |
| `ipm-simd`           | `ipm-simd`    | Interior point                  | Four at a time, with SIMD |
| `clipmf64`           | `ipm-ocl`     | Interior point, double precision | Many at a time on an OpenCL device |
| `clipmf32`           | `ipm-ocl`     | Interior point, single precision | Many at a time on an OpenCL device |

With `--threads`, the scenarios, or groups of them, are solved in parallel.

## Features

Not every solver can solve every model. Pywr checks the features a model needs against those of the
solver before it runs, and stops with an error if the solver lacks one.

| Feature                                     | Clp | HiGHS | CBC | microlp | Interior point |
|---------------------------------------------|:---:|:-----:|:---:|:-------:|:--------------:|
| Minimum flows                               |  ✓  |   ✓   |  ✓  |    ✓    |       ✓        |
| Aggregated nodes                            |  ✓  |   ✓   |  ✓  |    ✓    |       ✓        |
| Aggregated node factors                     |  ✓  |   ✓   |  ✓  |    ✓    |       ✓        |
| Aggregated node factors that change         |  ✓  |   ✓   |     |    ✓    |       ✓        |
| Virtual storage                             |  ✓  |   ✓   |  ✓  |    ✓    |       ✓        |
| Mutual exclusivity                          |     |   ✓   |  ✓  |    ✓    |                |

Mutual exclusivity needs integer variables, which only the solvers with branch and bound have.

## Interior point solvers

The interior point solvers solve the programs of many scenarios together. The programs of a model
share their constraint matrix, and differ only in their bounds and costs, so the work of setting up
and of each step can be shared: the SIMD solver solves four scenarios at once on each core, and the
OpenCL solvers one scenario on each work item of a device. They suit models with many scenarios.

They differ from the simplex solvers in a few ways that can show in a model's results.

- **The solution is not exact.** An interior point method approaches the solution from inside the
  feasible region and stops when it is close enough. Flows agree with those of a simplex solver to
  about 1e-6. A result that depends on a value landing exactly on a threshold can differ: a storage
  volume that should be exactly on a control curve may be a little below it, and give the next
  drought level.
- **Ties are split differently.** Where several allocations are equally good, a simplex solver picks
  one at a vertex of the feasible region, while an interior point method gives one in the middle of
  them. Both are optimal, but the flows on the individual edges differ.
- **A failure names its scenario.** If a program cannot be solved, the error says which scenario it
  was for and why: whether it was infeasible, unbounded, reached the iteration limit, or was lost to
  rounding error.

Because their flows are approximate, a storage's volume may end a time-step slightly outside its
bounds. It is clamped to them, and is a mass-balance error only if it is further out than the
solver's volume tolerance: by default a thousand times its primal feasibility tolerance, relative
to the storage's max volume. The setting `volume_tolerance` changes this.

### Best effort

With the setting `best_effort`, a program that the solver cannot solve to its tolerances does not
stop the run. The solver uses its best iterate instead, the number of programs that needed this is
reported in the solver's timings, and volumes are clamped to their bounds without a mass-balance
error. This is for runs where finishing matters more than accuracy. The flows of such a program
can be far from feasible, so results are only as good as the share of programs that were solved
allows.

Relaxing the tolerances or the iteration limit is rarely a good way to make a run faster. The
iterations an interior point method needs fall only slowly as its tolerances are relaxed, and the
results soon degrade: on a medium-size benchmark model with 100 scenarios, tolerances of `1e-4`
saved a fifth of the run time and changed the mean annual deficit by 5%, while stopping after a
fixed number of iterations left most programs infeasible.

The OpenCL solvers use the first device of the default OpenCL platform. On most devices double
precision is much slower than single, but single precision only resolves flows to about 1e-4 of
their size; the single precision solver has looser tolerances to match. On models whose flows and
volumes span several orders of magnitude, single precision may not converge at all, and needs
`best_effort` to complete a run.

A device runs each program on a single work item, which is much slower than a CPU core, so the
OpenCL solvers are only faster than the SIMD solver when there are thousands of programs to solve
at once.
