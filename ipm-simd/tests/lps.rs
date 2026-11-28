//! Tests of the SIMD interior point kernel on linear programs with known answers.
//!
//! The kernel solves `maximise c.x` subject to `Ax <= b` for the first rows, `Ax = b` for the
//! rest, and `x >= 0`.
//!
//! The ignored tests state what the kernel should do in cases it does not yet handle. Run them
//! with `cargo test -p ipm-simd --test lps -- --ignored`.
use ipm_simd::{LpBatch, LpStatus, PathFollowingDirectSimdSolver, Tolerances};
use std::num::NonZeroUsize;
use std::path::Path;
use wide::f64x4;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();

/// A linear program given by its dense rows; the inequality rows come first.
struct Lp {
    inequality: Vec<Vec<f64>>,
    equality: Vec<Vec<f64>>,
    c: Vec<f64>,
}

impl Lp {
    fn num_cols(&self) -> usize {
        self.c.len()
    }

    fn solver(&self) -> PathFollowingDirectSimdSolver {
        let mut row_offsets = vec![0];
        let mut col_indices = Vec::new();
        let mut values = Vec::new();

        for row in self.inequality.iter().chain(&self.equality) {
            assert_eq!(row.len(), self.num_cols());
            for (col, &value) in row.iter().enumerate() {
                if value != 0.0 {
                    col_indices.push(col);
                    values.push(value);
                }
            }
            row_offsets.push(col_indices.len());
        }

        PathFollowingDirectSimdSolver::from_data(
            self.inequality.len() + self.equality.len(),
            self.num_cols(),
            row_offsets,
            col_indices,
            values,
            self.inequality.len(),
        )
    }

    /// Solve the program with a different right-hand side in each lane.
    fn solve(&self, b: [&[f64]; 4]) -> ([Vec<f64>; 4], [LpStatus; 4]) {
        let num_rows = self.inequality.len() + self.equality.len();
        let b: Vec<f64x4> = (0..num_rows)
            .map(|row| f64x4::from([b[0][row], b[1][row], b[2][row], b[3][row]]))
            .collect();
        let c: Vec<f64x4> = self.c.iter().map(|&v| f64x4::splat(v)).collect();

        let mut solver = self.solver();
        let solution = solver.solve(&b, &c, &Tolerances::default(), MAX_ITERATIONS);

        let x = std::array::from_fn(|lane| solution.x.iter().map(|v| v.as_array()[lane]).collect());
        (x, solution.status)
    }

    /// Solve the program with the same right-hand side in every lane.
    fn solve_one(&self, b: &[f64]) -> (Vec<f64>, LpStatus) {
        let (x, status) = self.solve([b, b, b, b]);
        let [x0, ..] = x;
        (x0, status[0])
    }

    fn objective(&self, x: &[f64]) -> f64 {
        self.c.iter().zip(x).map(|(c, x)| c * x).sum()
    }
}

fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

/// Two columns with their own upper bounds and a shared one.
fn two_column_lp(c: [f64; 2]) -> Lp {
    Lp {
        inequality: vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, 1.0]],
        equality: vec![],
        c: c.to_vec(),
    }
}

#[test]
fn unique_optimum_at_a_vertex() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve_one(&[4.0, 3.0, 5.0]);

    assert!(status.converged);
    assert_close(x[0], 4.0, 1e-6);
    assert_close(x[1], 1.0, 1e-6);
    assert_close(lp.objective(&x), 9.0, 1e-6);
}

/// Each lane holds its own program, and the lanes do not all converge at the same iteration.
#[test]
fn lanes_are_solved_independently() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve([
        &[4.0, 3.0, 5.0],
        &[1.0, 1.0, 5.0],
        &[400.0, 300.0, 450.0],
        &[2.0, 3.0, 4.0],
    ]);

    let expected = [[4.0, 1.0], [1.0, 1.0], [400.0, 50.0], [2.0, 2.0]];
    for lane in 0..4 {
        assert!(status[lane].converged, "lane {lane} did not converge");
        assert_close(x[lane][0], expected[lane][0], 1e-5);
        assert_close(x[lane][1], expected[lane][1], 1e-5);
    }
}

/// An equality row, as a mass balance at a link node: flow in equals flow out.
#[test]
fn equality_row() {
    let lp = Lp {
        inequality: vec![vec![1.0, 0.0], vec![0.0, 1.0]],
        equality: vec![vec![1.0, -1.0]],
        c: vec![0.0, 1.0],
    };
    let (x, status) = lp.solve_one(&[5.0, 8.0, 0.0]);

    assert!(status.converged);
    assert_close(x[0], 5.0, 1e-6);
    assert_close(x[1], 5.0, 1e-6);
}

/// Every point on an edge of the feasible region is optimal. The solution need not be a
/// vertex, but it must be feasible and reach the optimal objective.
#[test]
fn many_optimal_solutions() {
    let lp = two_column_lp([1.0, 1.0]);
    let (x, status) = lp.solve_one(&[4.0, 4.0, 5.0]);

    assert!(status.converged);
    assert_close(lp.objective(&x), 5.0, 1e-6);
    assert!(x[0] <= 4.0 + 1e-6 && x[1] <= 4.0 + 1e-6);
    assert!(x[0] >= -1e-6 && x[1] >= -1e-6);
}

/// A bound of zero leaves a column with no interior.
#[test]
fn zero_upper_bound() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve_one(&[0.0, 0.0, 5.0]);

    assert!(status.converged);
    assert_close(x[0], 0.0, 1e-6);
    assert_close(x[1], 0.0, 1e-6);
}

/// One column is held at zero by its bound while the other is free to reach its own.
///
/// The stopping test is relative to the size of the dual variables, which start large, so it
/// can pass before the solution is accurate.
#[test]
#[ignore = "the solve stops early: the second column is 2e-4 short of its bound"]
fn zero_bound_beside_an_active_bound() {
    let lp = two_column_lp([2.0, 1.0]);
    let (x, status) = lp.solve_one(&[0.0, 3.0, 5.0]);

    assert!(status.converged);
    assert_close(x[0], 0.0, 1e-6);
    assert_close(x[1], 3.0, 1e-6);
}

/// The same equality row given twice makes the normal matrix singular.
#[test]
#[ignore = "the normal matrix is singular and the solve panics with NaN"]
fn repeated_equality_row() {
    let lp = Lp {
        inequality: vec![vec![1.0, 0.0], vec![0.0, 1.0]],
        equality: vec![vec![1.0, -1.0], vec![1.0, -1.0]],
        c: vec![0.0, 1.0],
    };
    let (x, status) = lp.solve_one(&[5.0, 8.0, 0.0, 0.0]);

    assert!(status.converged);
    assert_close(x[0], 5.0, 1e-6);
    assert_close(x[1], 5.0, 1e-6);
}

/// No point satisfies `x0 <= -1` with `x0 >= 0`.
#[test]
#[ignore = "the solve panics with NaN instead of reporting the program did not converge"]
fn infeasible() {
    let lp = two_column_lp([2.0, 1.0]);
    let (_, status) = lp.solve_one(&[-1.0, 3.0, 5.0]);

    assert!(!status.converged);
    assert_eq!(status.iterations as usize, MAX_ITERATIONS.get());
}

/// Nothing limits the second column, so the objective can grow without bound.
#[test]
#[ignore = "the solve panics with NaN instead of reporting the program did not converge"]
fn unbounded() {
    let lp = Lp {
        inequality: vec![vec![1.0, 0.0]],
        equality: vec![],
        c: vec![1.0, 1.0],
    };
    let (_, status) = lp.solve_one(&[4.0]);

    assert!(!status.converged);
}

/// The programs captured from the random benchmark models reach the objective Clp found.
#[test]
fn fixtures_match_reference_objective() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let fixtures = LpBatch::read_json_dir(&dir).expect("Failed to read the linear program fixtures.");
    assert!(!fixtures.is_empty(), "No fixtures found in {}", dir.display());

    for batch in &fixtures {
        assert_eq!(batch.reference_objective.len(), batch.num_lps());

        let mut solver = PathFollowingDirectSimdSolver::from_data(
            batch.num_rows,
            batch.num_cols,
            batch.row_offsets.clone(),
            batch.col_indices.clone(),
            batch.values.clone(),
            batch.num_inequality_constraints,
        );

        for (group, lps) in (0..batch.num_lps()).collect::<Vec<_>>().chunks(4).enumerate() {
            // A final group with fewer than four programs repeats its last one.
            let lane_lp = |lane: usize| lps[lane.min(lps.len() - 1)];
            let pack = |vectors: &[Vec<f64>], len: usize| -> Vec<f64x4> {
                (0..len)
                    .map(|i| f64x4::from(std::array::from_fn::<f64, 4, _>(|lane| vectors[lane_lp(lane)][i])))
                    .collect()
            };
            let b = pack(&batch.b, batch.num_rows);
            let c = pack(&batch.c, batch.num_cols);

            let solution = solver.solve(&b, &c, &Tolerances::default(), MAX_ITERATIONS);

            for (lane, &lp) in lps.iter().enumerate() {
                assert!(
                    solution.status[lane].converged,
                    "{}: program {lp} in group {group} did not converge",
                    batch.name
                );

                let objective: f64 = solution
                    .x
                    .iter()
                    .zip(&batch.c[lp])
                    .map(|(x, c)| x.as_array()[lane] * c)
                    .sum();
                let reference = batch.reference_objective[lp];
                assert!(
                    (objective - reference).abs() <= 1e-6 * reference.abs().max(1.0),
                    "{}: program {lp} has objective {objective} but the reference is {reference}",
                    batch.name
                );
            }
        }
    }
}
