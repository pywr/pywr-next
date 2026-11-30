//! Tests of the interior point kernel on linear programs with known answers.
//!
//! The kernel solves `maximise c.x` subject to `l <= Ax <= u` and `x >= 0`, one program in each
//! of its lanes. Every test is run with each program alone and with several together, and at
//! the baseline SIMD level and the best the CPU has; all must agree.
use ipm_simd::{
    LANES, Level, LpBatch, LpOutcome, LpStatus, MatrixStructure, PathFollowingDirectSolver, Real, Tolerances,
};
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();
const INF: f64 = f64::INFINITY;

/// A linear program given by its dense rows.
struct Lp {
    rows: Vec<Vec<f64>>,
    c: Vec<f64>,
}

/// The bounds of every row of one program.
#[derive(Clone)]
struct Bounds {
    lower: Vec<f64>,
    upper: Vec<f64>,
}

impl Bounds {
    /// Bounds from a `(lower, upper)` pair for each row.
    fn new(bounds: &[(f64, f64)]) -> Self {
        Self {
            lower: bounds.iter().map(|b| b.0).collect(),
            upper: bounds.iter().map(|b| b.1).collect(),
        }
    }
}

/// A vector with `f(lane)` in each lane.
fn lanes<R: Real>(f: impl Fn(usize) -> f64) -> [R; LANES] {
    std::array::from_fn(|lane| R::from_f64(f(lane)))
}

impl Lp {
    fn solver<R: Real>(&self, level: Level) -> PathFollowingDirectSolver<R> {
        let mut row_offsets = vec![0];
        let mut col_indices = Vec::new();
        let mut values = Vec::new();

        for row in &self.rows {
            assert_eq!(row.len(), self.c.len());
            for (col, &value) in row.iter().enumerate() {
                if value != 0.0 {
                    col_indices.push(col);
                    values.push(value);
                }
            }
            row_offsets.push(col_indices.len());
        }

        let structure = MatrixStructure::new(self.rows.len(), self.c.len(), &row_offsets, &col_indices);
        let mut solver = PathFollowingDirectSolver::with_level(level, Arc::new(structure));
        let values: Vec<[R; LANES]> = values.iter().map(|&v| lanes(|_| v)).collect();
        solver.set_matrix_values(&values);
        solver
    }

    /// Solve the program with the bounds `bounds[lane]` in each lane.
    fn solve_lanes<R: Real>(&self, bounds: &[Bounds], level: Level) -> Vec<(Vec<f64>, LpStatus)> {
        assert_eq!(bounds.len(), LANES);
        let lower: Vec<[R; LANES]> = (0..self.rows.len())
            .map(|row| lanes(|lane| bounds[lane].lower[row]))
            .collect();
        let upper: Vec<[R; LANES]> = (0..self.rows.len())
            .map(|row| lanes(|lane| bounds[lane].upper[row]))
            .collect();
        let c: Vec<[R; LANES]> = self.c.iter().map(|&v| lanes(|_| v)).collect();

        let mut solver = self.solver::<R>(level);
        let solution = solver.solve(&lower, &upper, &c, &Tolerances::default(), MAX_ITERATIONS);

        (0..LANES)
            .map(|lane| {
                let x = solution.x.iter().map(|v| v[lane].into()).collect();
                (x, solution.status[lane])
            })
            .collect()
    }

    /// Solve the program for each of four sets of bounds.
    ///
    /// They are solved together, each one alone, and together at the baseline SIMD level. All
    /// must take the same number of iterations and agree on the solution; the result of solving
    /// them together is returned.
    fn solve4(&self, bounds: [&Bounds; 4]) -> Vec<(Vec<f64>, LpStatus)> {
        let together: Vec<Bounds> = (0..LANES).map(|lane| bounds[lane % 4].clone()).collect();
        let mut solved = self.solve_lanes::<f64>(&together, Level::new());

        let baseline = self.solve_lanes::<f64>(&together, Level::baseline());
        for (lane, ((x, status), (base_x, base_status))) in solved.iter().zip(&baseline).enumerate() {
            assert_eq!(status, base_status, "lane {lane} differs at the baseline level");
            assert_same(x, base_x, &format!("lane {lane} at the baseline level"));
        }

        for (lane, bounds) in bounds.iter().enumerate() {
            let alone = vec![(*bounds).clone(); LANES];
            let (x, status) = self.solve_lanes::<f64>(&alone, Level::new()).remove(0);
            assert_eq!(solved[lane].1, status, "lane {lane} differs from solving it alone");
            assert_same(&solved[lane].0, &x, &format!("lane {lane} solved alone"));
        }

        solved.truncate(4);
        solved
    }

    /// Solve the program for one set of bounds.
    fn solve(&self, bounds: &[(f64, f64)]) -> (Vec<f64>, LpStatus) {
        let bounds = Bounds::new(bounds);
        self.solve4([&bounds, &bounds, &bounds, &bounds]).remove(0)
    }

    fn objective(&self, x: &[f64]) -> f64 {
        self.c.iter().zip(x).map(|(c, x)| c * x).sum()
    }
}

/// The lanes of a vector are computed independently, and the same way at every SIMD level, so
/// the results agree exactly. A program that is not solved may end with values that are not
/// finite.
fn assert_same(x: &[f64], expected: &[f64], what: &str) {
    for (a, b) in x.iter().zip(expected) {
        assert!(a == b || (a.is_nan() && b.is_nan()), "{what}: {a} differs from {b}");
    }
}

fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

/// Two columns with a row each and a row for their sum.
fn two_column_lp(c: [f64; 2]) -> Lp {
    Lp {
        rows: vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, 1.0]],
        c: c.to_vec(),
    }
}

#[test]
fn unique_optimum_at_a_vertex() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve(&[(-INF, 4.0), (-INF, 3.0), (-INF, 5.0)]);

    assert!(status.converged());
    assert_close(x[0], 4.0, 1e-6);
    assert_close(x[1], 1.0, 1e-6);
    assert_close(lp.objective(&x), 9.0, 1e-6);
}

/// The start is scaled to the data, so bounds and costs far from one are solved as well.
#[test]
fn bounds_and_costs_far_from_one() {
    let lp = two_column_lp([2000.0, 1000.0]);
    let (x, status) = lp.solve(&[(-INF, 4e5), (-INF, 3e5), (-INF, 5e5)]);
    assert!(status.converged());
    assert_close(x[0], 4e5, 1e-6 * 4e5);
    assert_close(x[1], 1e5, 1e-6 * 4e5);

    let lp = two_column_lp([2e-3, 1e-3]);
    let (x, status) = lp.solve(&[(-INF, 4e-3), (-INF, 3e-3), (-INF, 5e-3)]);
    assert!(status.converged());
    assert_close(x[0], 4e-3, 1e-8);
    assert_close(x[1], 1e-3, 1e-8);
}

/// Each lane can have its own matrix values, with the same entries.
#[test]
fn matrix_values_differ_between_lanes() {
    // In each lane the first column carries a different loss factor into the sum row.
    let lp = two_column_lp([2.0, 1.0]);
    let mut solver = lp.solver::<f64>(Level::new());
    let factors = [1.0, 0.5, 3.0, 0.0, 1.5, 1.0, 0.25, 5.0];
    // The entries in order: row 0 col 0, row 1 col 1, row 2 col 0, row 2 col 1.
    let values = [[1.0; LANES], [1.0; LANES], factors, [1.0; LANES]];
    solver.set_matrix_values(&values);

    let lower = vec![[-INF; LANES]; 3];
    let upper = vec![[4.0; LANES], [3.0; LANES], [5.0; LANES]];
    let c = vec![[2.0; LANES], [1.0; LANES]];
    let solution = solver.solve(&lower, &upper, &c, &Tolerances::default(), MAX_ITERATIONS);

    // `x0 <= 4`, `x1 <= 3` and `factor x0 + x1 <= 5`, maximising `2 x0 + x1`. Where the sum row
    // binds, the column worth more per unit of it is filled first: `x0` is worth `2 / factor`.
    for (lane, &factor) in factors.iter().enumerate() {
        let expected = if 4.0 * factor + 3.0 <= 5.0 {
            [4.0, 3.0]
        } else if factor < 2.0 {
            let x0 = f64::min(4.0, 5.0 / factor);
            [x0, 5.0 - factor * x0]
        } else {
            [2.0 / factor, 3.0]
        };
        assert!(solution.status[lane].converged(), "lane {lane} did not converge");
        assert_close(solution.x[0][lane], expected[0], 1e-6);
        assert_close(solution.x[1][lane], expected[1], 1e-6);
    }
}

/// Each lane holds its own program, and the lanes do not all converge at the same iteration.
#[test]
fn lanes_are_solved_independently() {
    let lp = two_column_lp([2.0, 1.0]);
    let upper = |u: [f64; 3]| Bounds::new(&[(-INF, u[0]), (-INF, u[1]), (-INF, u[2])]);
    let solutions = lp.solve4([
        &upper([4.0, 3.0, 5.0]),
        &upper([1.0, 1.0, 5.0]),
        &upper([400.0, 300.0, 450.0]),
        &upper([2.0, 3.0, 4.0]),
    ]);

    let expected = [[4.0, 1.0], [1.0, 1.0], [400.0, 50.0], [2.0, 2.0]];
    for (lane, (x, status)) in solutions.iter().enumerate() {
        assert!(status.converged(), "lane {lane} did not converge");
        assert_close(x[0], expected[lane][0], 1e-5);
        assert_close(x[1], expected[lane][1], 1e-5);
    }
    let iterations: Vec<_> = solutions.iter().map(|(_, status)| status.iterations).collect();
    assert!(iterations.iter().any(|&i| i != iterations[0]));
}

/// An equality row, as a mass balance at a link node: flow in equals flow out.
#[test]
fn equality_row() {
    let lp = Lp {
        rows: vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, -1.0]],
        c: vec![0.0, 1.0],
    };
    let (x, status) = lp.solve(&[(-INF, 5.0), (-INF, 8.0), (0.0, 0.0)]);

    assert!(status.converged());
    assert_close(x[0], 5.0, 1e-6);
    assert_close(x[1], 5.0, 1e-6);
}

/// A row with a lower bound only, as a minimum flow. The objective pushes the column down.
#[test]
fn lower_bound_row() {
    let lp = two_column_lp([-1.0, 1.0]);
    let (x, status) = lp.solve(&[(2.0, INF), (-INF, 3.0), (-INF, 10.0)]);

    assert!(status.converged());
    assert_close(x[0], 2.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);
}

/// A row with both bounds, where the objective decides which of them is reached.
#[test]
fn ranged_row() {
    let bounds = [(1.0, 4.0), (-INF, 3.0), (-INF, 10.0)];

    // Pushed up to the upper bound.
    let (x, status) = two_column_lp([1.0, 1.0]).solve(&bounds);
    assert!(status.converged());
    assert_close(x[0], 4.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);

    // Pushed down to the lower bound.
    let (x, status) = two_column_lp([-1.0, 1.0]).solve(&bounds);
    assert!(status.converged());
    assert_close(x[0], 1.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);
}

/// A row with both bounds that is narrower than the value the slacks start from, and one that
/// is very narrow, as a storage node that is almost full.
#[test]
fn narrow_ranged_row() {
    let lp = two_column_lp([1.0, 1.0]);

    let (x, status) = lp.solve(&[(2.0, 2.5), (-INF, 3.0), (-INF, 10.0)]);
    assert!(status.converged());
    assert_close(x[0], 2.5, 1e-6);

    let (x, status) = lp.solve(&[(2.0, 2.0 + 1e-7), (-INF, 3.0), (-INF, 10.0)]);
    assert!(status.converged());
    assert_close(x[0], 2.0, 1e-6);
}

/// A ranged row on the difference of two columns, as the change in volume of a storage node:
/// inflow less outflow is between what can be released and what can be stored.
#[test]
fn ranged_row_on_a_difference() {
    let lp = Lp {
        rows: vec![vec![1.0, -1.0], vec![1.0, 0.0], vec![0.0, 1.0]],
        c: vec![-1.0, 10.0],
    };
    // No more than 6 can be released, so the outflow of 20 that is wanted needs an inflow.
    let (x, status) = lp.solve(&[(-6.0, 4.0), (-INF, 30.0), (-INF, 20.0)]);

    assert!(status.converged());
    assert_close(x[0], 14.0, 1e-5);
    assert_close(x[1], 20.0, 1e-5);
}

/// A storage node with one outflow: the release is limited by the volume in the node.
fn storage_release_lp() -> Lp {
    Lp {
        rows: vec![vec![1.0], vec![-1.0]],
        c: vec![10.0],
    }
}

/// A full storage node can release but cannot store.
#[test]
fn storage_full() {
    let (x, status) = storage_release_lp().solve(&[(-INF, 10.0), (-100.0, 0.0)]);

    assert!(status.converged());
    assert_close(x[0], 10.0, 1e-6);
}

/// A part-full storage node whose volume, not the demand, limits the release.
#[test]
fn storage_nearly_empty() {
    let (x, status) = storage_release_lp().solve(&[(-INF, 10.0), (-4.0, 96.0)]);

    assert!(status.converged());
    assert_close(x[0], 4.0, 1e-6);
}

/// The volume in the node and the demand limit the release at almost the same value.
#[test]
fn storage_limit_beside_demand_limit() {
    let (x, status) = storage_release_lp().solve(&[(-INF, 10.0), (-10.000000029325667, 89.99999997067434)]);

    assert!(status.converged());
    assert_close(x[0], 10.0, 1e-6);
}

/// An empty storage node can release nothing, so the only feasible point is on a bound of
/// the row and of the column at once.
#[test]
fn storage_empty() {
    let (x, status) = storage_release_lp().solve(&[(-INF, 10.0), (-0.0, 100.0)]);

    assert!(status.converged());
    assert_close(x[0], 0.0, 1e-6);
}

/// A storage node whose volume has drifted below zero by rounding error, so it must release no
/// more than a tiny negative amount. The program is infeasible by much less than the tolerance,
/// and should be solved as if the node were empty.
#[test]
fn storage_slightly_below_empty() {
    let (x, status) = storage_release_lp().solve(&[(-INF, 10.0), (1.1312906167404435e-10, 100.00000000011313)]);

    assert!(status.converged());
    assert_close(x[0], 0.0, 1e-6);
}

/// A supply limited to `[0, 15]` feeding a demand limited to `[0, 0]` through one column, as a
/// node row from the shared builder gives on a day with no demand. The column is held at zero by
/// its own bound and by both rows at once.
#[test]
fn zero_demand_with_redundant_lower_bounds() {
    let lp = Lp {
        rows: vec![vec![1.0], vec![1.0]],
        c: vec![10.0],
    };
    let (x, status) = lp.solve(&[(0.0, 15.0), (0.0, 0.0)]);

    assert!(status.converged(), "{status:?}");
    assert_close(x[0], 0.0, 1e-6);
}

/// One column with two ranged rows, the tighter of which limits it, from a demand and a supply
/// in series.
#[test]
fn two_ranged_rows_on_one_column() {
    let lp = Lp {
        rows: vec![vec![1.0], vec![1.0]],
        c: vec![10.0],
    };
    let (x, status) = lp.solve(&[(0.0, 313.0), (0.0, 15.0)]);

    assert!(status.converged(), "{status:?}");
    assert_close(x[0], 15.0, 1e-6);
}

/// A row with neither bound does not constrain the program.
#[test]
fn free_row() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve(&[(-INF, 4.0), (-INF, 3.0), (-INF, INF)]);

    assert!(status.converged());
    assert_close(x[0], 4.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);
}

/// A bound of the magnitude solvers use for "no bound" is treated as none.
#[test]
fn large_bounds_are_infinite() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve(&[(-f64::MAX, 4.0), (-1e30, 3.0), (-1e20, f64::MAX)]);

    assert!(status.converged());
    assert_close(x[0], 4.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);
}

/// The same row is a different kind in each lane.
#[test]
fn row_kind_differs_between_lanes() {
    let lp = two_column_lp([2.0, 1.0]);
    let with_sum = |sum: (f64, f64)| Bounds::new(&[(-INF, 4.0), (-INF, 3.0), sum]);
    let solutions = lp.solve4([
        &with_sum((-INF, 5.0)),
        &with_sum((5.0, 5.0)),
        &with_sum((-INF, INF)),
        &with_sum((1.0, 6.0)),
    ]);

    let expected = [[4.0, 1.0], [4.0, 1.0], [4.0, 3.0], [4.0, 2.0]];
    for (lane, (x, status)) in solutions.iter().enumerate() {
        assert!(status.converged(), "lane {lane} did not converge");
        assert_close(x[0], expected[lane][0], 1e-5);
        assert_close(x[1], expected[lane][1], 1e-5);
    }
}

/// Every point on an edge of the feasible region is optimal. The solution need not be a
/// vertex, but it must be feasible and reach the optimal objective.
#[test]
fn many_optimal_solutions() {
    let lp = two_column_lp([1.0, 1.0]);
    let (x, status) = lp.solve(&[(-INF, 4.0), (-INF, 4.0), (-INF, 5.0)]);

    assert!(status.converged());
    assert_close(lp.objective(&x), 5.0, 1e-6);
    assert!(x[0] <= 4.0 + 1e-6 && x[1] <= 4.0 + 1e-6);
    assert!(x[0] >= -1e-6 && x[1] >= -1e-6);
}

/// A bound of zero leaves a column with no interior.
#[test]
fn zero_upper_bound() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve(&[(-INF, 0.0), (-INF, 0.0), (-INF, 5.0)]);

    assert!(status.converged());
    assert_close(x[0], 0.0, 1e-6);
    assert_close(x[1], 0.0, 1e-6);
}

/// One column is held at zero by its bound while the other is free to reach its own.
#[test]
fn zero_bound_beside_an_active_bound() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve(&[(-INF, 0.0), (-INF, 3.0), (-INF, 5.0)]);

    assert!(status.converged());
    assert_close(x[0], 0.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);
}

/// The same equality row given twice makes the normal matrix singular.
#[test]
fn repeated_equality_row() {
    let lp = Lp {
        rows: vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, -1.0], vec![1.0, -1.0]],
        c: vec![0.0, 1.0],
    };
    let (x, status) = lp.solve(&[(-INF, 5.0), (-INF, 8.0), (0.0, 0.0), (0.0, 0.0)]);

    assert!(status.converged());
    assert_close(x[0], 5.0, 1e-6);
    assert_close(x[1], 5.0, 1e-6);
}

/// Two columns that carry flow each way between two storage nodes, with opposite costs.
///
/// Only their difference matters, so adding the same amount to both changes neither the rows
/// nor the objective, and the set of optimal solutions is unbounded.
#[test]
fn opposing_columns_between_storage_nodes() {
    let lp = Lp {
        rows: vec![
            // The release from the second node is limited by a demand.
            vec![0.0, 0.0, 1.0],
            // The net inflow to the first node, which can release 3.
            vec![-1.0, 1.0, 0.0],
            // The net inflow to the second node, which can release 4.
            vec![1.0, -1.0, -1.0],
        ],
        c: vec![0.05, -0.05, 10.0],
    };
    let (x, status) = lp.solve(&[(-INF, 10.0), (-3.0, 7.0), (-4.0, 6.0)]);

    assert!(status.converged());
    assert_close(x[0] - x[1], 3.0, 1e-6);
    assert_close(x[2], 7.0, 1e-6);
    assert_close(lp.objective(&x), 70.15, 1e-6);
}

/// No point satisfies `x0 <= -1` with `x0 >= 0`.
#[test]
fn infeasible() {
    let lp = two_column_lp([2.0, 1.0]);
    let (_, status) = lp.solve(&[(-INF, -1.0), (-INF, 3.0), (-INF, 5.0)]);

    assert_eq!(status.outcome, LpOutcome::PrimalInfeasible);
}

/// No point satisfies a minimum flow above a maximum on the same column.
#[test]
fn infeasible_lower_bound_above_upper_bound() {
    let lp = Lp {
        rows: vec![vec![1.0, 0.0], vec![1.0, 1.0]],
        c: vec![1.0, 1.0],
    };
    let (_, status) = lp.solve(&[(5.0, INF), (-INF, 3.0)]);

    assert_eq!(status.outcome, LpOutcome::PrimalInfeasible);
}

/// Nothing limits the second column, so the objective can grow without bound.
#[test]
fn unbounded() {
    let lp = Lp {
        rows: vec![vec![1.0, 0.0]],
        c: vec![1.0, 1.0],
    };
    let (_, status) = lp.solve(&[(-INF, 4.0)]);

    assert_eq!(status.outcome, LpOutcome::DualInfeasible);
}

/// An infeasible program in one lane does not stop the others reaching their solutions.
#[test]
fn infeasible_lane_beside_feasible_lanes() {
    let lp = two_column_lp([2.0, 1.0]);
    let feasible = Bounds::new(&[(-INF, 4.0), (-INF, 3.0), (-INF, 5.0)]);
    let infeasible = Bounds::new(&[(-INF, -1.0), (-INF, 3.0), (-INF, 5.0)]);
    let solutions = lp.solve4([&feasible, &infeasible, &feasible, &feasible]);

    assert_eq!(solutions[1].1.outcome, LpOutcome::PrimalInfeasible);
    for lane in [0, 2, 3] {
        let (x, status) = &solutions[lane];
        assert!(status.converged(), "lane {lane} did not converge");
        assert_close(x[0], 4.0, 1e-6);
        assert_close(x[1], 1.0, 1e-6);
    }
}

/// Solve every program of a batch and return the objective and status of each: [`LANES`] at a
/// time, or each alone with every lane holding it.
fn solve_batch<R: Real>(batch: &LpBatch, level: Level, alone: bool, tolerances: &Tolerances) -> Vec<(f64, LpStatus)> {
    let structure = MatrixStructure::new(batch.num_rows, batch.num_cols, &batch.row_offsets, &batch.col_indices);
    let mut solver = PathFollowingDirectSolver::<R>::with_level(level, Arc::new(structure));
    let values: Vec<[R; LANES]> = batch.values.iter().map(|&v| lanes(|_| v)).collect();
    solver.set_matrix_values(&values);

    let lower: Vec<_> = (0..batch.num_lps()).map(|lp| batch.lower(lp)).collect();
    let upper: Vec<_> = (0..batch.num_lps()).map(|lp| batch.upper(lp)).collect();
    let mut results = Vec::with_capacity(batch.num_lps());
    let group = if alone { 1 } else { LANES };

    for lps in (0..batch.num_lps()).collect::<Vec<_>>().chunks(group) {
        // A group with too few programs repeats its last one.
        let lane_lp = |lane: usize| lps[lane.min(lps.len() - 1)];
        let pack = |vectors: &[Vec<f64>], len: usize| -> Vec<[R; LANES]> {
            (0..len).map(|i| lanes(|lane| vectors[lane_lp(lane)][i])).collect()
        };
        let solution = solver.solve(
            &pack(&lower, batch.num_rows),
            &pack(&upper, batch.num_rows),
            &pack(&batch.c, batch.num_cols),
            tolerances,
            MAX_ITERATIONS,
        );

        for (lane, &lp) in lps.iter().enumerate() {
            let objective = solution
                .x
                .iter()
                .zip(&batch.c[lp])
                .map(|(x, c)| x[lane].into() * c)
                .sum();
            results.push((objective, solution.status[lane]));
        }
    }

    results
}

/// Solve a batch in double precision, and check that the results are the same with each
/// program alone and at the baseline SIMD level.
fn solve_batch_checked(batch: &LpBatch) -> Vec<(f64, LpStatus)> {
    let tolerances = Tolerances::default();
    let together = solve_batch::<f64>(batch, Level::new(), false, &tolerances);
    let alone = solve_batch::<f64>(batch, Level::new(), true, &tolerances);
    let baseline = solve_batch::<f64>(batch, Level::baseline(), false, &tolerances);
    for (lp, (result, (alone, baseline))) in together.iter().zip(alone.iter().zip(&baseline)).enumerate() {
        assert_eq!(
            result.1, alone.1,
            "{}: program {lp} differs when solved alone",
            batch.name
        );
        assert_eq!(
            result.1, baseline.1,
            "{}: program {lp} differs at the baseline level",
            batch.name
        );
        assert_same(&[result.0], &[alone.0], &format!("{}: program {lp} alone", batch.name));
        assert_same(
            &[result.0],
            &[baseline.0],
            &format!("{}: program {lp} at the baseline", batch.name),
        );
    }
    together
}

/// A program from a random benchmark model where Mehrotra's corrected steps become very short
/// once the gap is small, and the solve stalls unless it falls back to a more centred direction.
#[test]
fn short_steps_near_solution() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/short-steps-near-solution.json");
    let batch = LpBatch::read_json(&path).expect("Failed to read the linear program.");

    let results = solve_batch_checked(&batch);
    assert!(results[0].1.converged(), "{:?}", results[0].1);
}

/// A program from a random benchmark model where a bound on one flow is active beside the
/// mass balance it feeds. The pivots of those rows are small and badly rounded near the
/// solution, and treating them as lost stops this program converging.
#[test]
fn active_bound_beside_mass_balance() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/active-bound-beside-mass-balance.json");
    let batch = LpBatch::read_json(&path).expect("Failed to read the linear program.");

    let results = solve_batch_checked(&batch);
    assert!(results[0].1.converged(), "{:?}", results[0].1);
}

/// A program from a medium-size benchmark model where single-entry equality rows fix three flows
/// at zero. An equality row's dual is free, so without dual regularisation it and the flow's dual
/// grow together without limit, until rounding error in the dual residual stops the solve.
#[test]
fn equality_fixes_flow() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/equality-fixes-flow.json");
    let batch = LpBatch::read_json(&path).expect("Failed to read the linear program.");

    let results = solve_batch_checked(&batch);
    assert!(results[0].1.converged(), "{:?}", results[0].1);
}

/// A program from a medium-size benchmark model that reaches an acceptable iterate, after which
/// rounding error throws the iterates far from the solution and they come to look like a ray of
/// the duals. The solve must stop at the acceptable iterate rather than report the program
/// infeasible. The program's values must be read exactly for this to happen.
#[test]
fn rounding_after_acceptable_iterate() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rounding-after-acceptable.json");
    let batch = LpBatch::read_json(&path).expect("Failed to read the linear program.");

    let results = solve_batch_checked(&batch);
    assert!(results[0].1.converged(), "{:?}", results[0].1);
}

/// A program from a medium-size benchmark model whose optimal objective is close to zero. The gap
/// relative to the objective stays level while both fall, so the solve must count a falling gap
/// as progress rather than stop as stalled.
#[test]
fn objective_near_zero() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/objective-near-zero.json");
    let batch = LpBatch::read_json(&path).expect("Failed to read the linear program.");
    let results = solve_batch_checked(&batch);
    assert!(results[0].1.converged(), "{:?}", results[0].1);
}

/// The programs captured from the random benchmark models reach the objective Clp found, and
/// take the same number of iterations however they are solved.
#[test]
fn fixtures_match_reference_objective() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let fixtures = LpBatch::read_json_dir(&dir).expect("Failed to read the linear program fixtures.");
    assert!(!fixtures.is_empty(), "No fixtures found in {}", dir.display());

    for batch in &fixtures {
        assert_eq!(batch.reference_objective.len(), batch.num_lps());

        for (lp, (objective, status)) in solve_batch_checked(batch).iter().enumerate() {
            assert!(status.converged(), "{}: program {lp} did not converge", batch.name);
            let reference = batch.reference_objective[lp];
            assert!(
                (objective - reference).abs() <= 1e-6 * reference.abs().max(1.0),
                "{}: program {lp} has objective {objective} but the reference is {reference}",
                batch.name
            );
        }
    }
}

/// Single precision reaches its looser tolerances on the captured programs, the same way at
/// every SIMD level.
#[test]
fn single_precision() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let tolerances = Tolerances::single_precision();

    for batch in LpBatch::read_json_dir(&dir).unwrap() {
        let results = solve_batch::<f32>(&batch, Level::new(), false, &tolerances);
        let baseline = solve_batch::<f32>(&batch, Level::baseline(), false, &tolerances);
        for (lp, ((objective, status), (base_objective, base_status))) in results.iter().zip(&baseline).enumerate() {
            assert!(status.converged(), "{}: program {lp}: {status:?}", batch.name);
            assert_eq!(
                status, base_status,
                "{}: program {lp} at the baseline level",
                batch.name
            );
            assert_same(
                &[*objective],
                &[*base_objective],
                &format!("{}: program {lp}", batch.name),
            );
            let reference = batch.reference_objective[lp];
            assert!(
                (objective - reference).abs() <= 1e-4 * reference.abs().max(1.0),
                "{}: program {lp} has objective {objective} but the reference is {reference}",
                batch.name
            );
        }
    }
}
