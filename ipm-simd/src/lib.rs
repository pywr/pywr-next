//! An interior point solver for many small linear programs that share a constraint matrix.
//!
//! The solver is generic over the group of values it works on (see [`Lanes`]). With `f64` it
//! solves one program at a time; with [`wide::f64x4`] it solves four at once using SIMD.
mod common;
mod lanes;
mod path_following_direct;

use common::Matrix;
pub use ipm_common::{LpBatch, LpOutcome, LpStatus, MatrixStructure};
pub use lanes::Lanes;
pub use path_following_direct::INFINITE_BOUND;
use path_following_direct::{PathData, Progress, RowData, WorkData, normal_eqn_init, normal_eqn_step};
use std::num::NonZeroUsize;
use std::sync::Arc;
use wide::f64x4;

/// The tolerances a solution must meet.
///
/// Each is relative to the size of the program:
///
/// - primal feasibility: `|| b - Ax - w || / (1 + || b ||)`
/// - dual feasibility: `|| c - A^T y + z || / (1 + || c ||)`
/// - optimality: the sum of the complementarity products, `x.z + s_u.v + s_l.q`, divided by
///   `1 + |c.x|`. For a feasible point this is the gap between the primal and dual objectives.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Tolerances {
    pub primal_feasibility: f64,
    pub dual_feasibility: f64,
    pub optimality: f64,
}

impl Default for Tolerances {
    fn default() -> Self {
        Self {
            primal_feasibility: 1e-8,
            dual_feasibility: 1e-8,
            // An interior point is not at a vertex, and the flows it gives are only as accurate
            // as the gap allows. This is tight enough for flows to agree with a simplex
            // solver's to about 1e-6.
            optimality: 1e-10,
        }
    }
}

/// The result of solving one linear program per lane.
pub struct Solution<'a, T> {
    /// The value of each column, with one linear program per lane.
    pub x: &'a [T],
    /// The status of the linear program in each lane.
    pub status: &'a [LpStatus],
}

/// A path-following interior point solver that factorises the normal equations directly.
///
/// It solves one linear program per lane of `T`:
///
/// ```text
/// maximise c.x  subject to  l <= Ax <= u,  x >= 0
/// ```
///
/// The constraint matrix is given once. The bounds on the rows and the objective are given to
/// each solve, and may differ between lanes. A bound of [`INFINITE_BOUND`] or more in magnitude
/// is no bound, and a row with equal bounds is an equality.
pub struct PathFollowingDirectSolver<T> {
    structure: Arc<MatrixStructure>,
    /// The constraint matrix, with its rows in the order they are factorised.
    a: Matrix<T>,
    at: Matrix<T>,
    l_data: Vec<T>,
    rows: RowData<T>,
    path: PathData<T>,
    affine_path: PathData<T>,
    delta_path: PathData<T>,
    work: WorkData<T>,
    progress: Progress<T>,
    status: Vec<LpStatus>,
}

/// The solver for four linear programs at a time.
pub type PathFollowingDirectSimdSolver = PathFollowingDirectSolver<f64x4>;

/// The solver for one linear program at a time.
pub type PathFollowingDirectScalarSolver = PathFollowingDirectSolver<f64>;

impl<T: Lanes> PathFollowingDirectSolver<T> {
    /// Create a solver for matrices with the given structure. Every value of the matrix is zero
    /// until [`Self::set_matrix_values`] is called.
    pub fn new(structure: Arc<MatrixStructure>) -> Self {
        let num_rows = structure.num_rows();
        let num_cols = structure.num_cols();

        Self {
            a: Matrix::from_pattern(structure.a_indptr.clone(), structure.a_indices.clone()),
            at: Matrix::from_pattern(structure.at_indptr.clone(), structure.at_indices.clone()),
            l_data: vec![T::splat(0.0); structure.factor_len()],
            rows: RowData::new(num_rows),
            path: PathData::new(num_rows, num_cols),
            affine_path: PathData::new(num_rows, num_cols),
            delta_path: PathData::new(num_rows, num_cols),
            work: WorkData::new(num_rows, num_cols),
            progress: Progress::new(num_cols),
            status: vec![LpStatus::default(); T::LANES],
            structure,
        }
    }

    /// Create a solver for the constraint matrix given in compressed sparse row form, with the
    /// same values in every lane.
    ///
    /// This finds the matrix's structure. To set up several solvers for matrices with the same
    /// entries, find it once with [`MatrixStructure::new`] and give it to [`Self::new`].
    pub fn from_data(
        num_rows: usize,
        num_cols: usize,
        row_offsets: Vec<usize>,
        col_indices: Vec<usize>,
        values: Vec<f64>,
    ) -> Self {
        let structure = MatrixStructure::new(num_rows, num_cols, &row_offsets, &col_indices);
        let mut solver = Self::new(Arc::new(structure));
        let values: Vec<T> = values.iter().map(|&v| T::splat(v)).collect();
        solver.set_matrix_values(&values);
        solver
    }

    /// The structure of the solver's matrix.
    pub fn structure(&self) -> &Arc<MatrixStructure> {
        &self.structure
    }

    /// Set the values of the constraint matrix's entries, which may differ between lanes.
    ///
    /// The entries are in the order of the pattern the structure was found from. An entry may be
    /// zero.
    pub fn set_matrix_values(&mut self, values: &[T]) {
        assert_eq!(
            values.len(),
            self.structure.num_entries(),
            "One value is needed for each entry of the matrix."
        );
        for (index, &value) in values.iter().enumerate() {
            let position = self.structure.entry_order[index];
            self.a.data[position] = value;
            self.at.data[self.structure.at_map[position]] = value;
        }
    }

    /// Solve one linear program per lane.
    ///
    /// The solve stops when every lane has stopped or after `max_iterations` steps. Each lane
    /// stops when its program is optimal, infeasible or unbounded, or when it can make no more
    /// progress. A lane that stops making progress is optimal if its best iterate came within a
    /// thousand times every tolerance, and is returned to that iterate; otherwise it has failed
    /// for numerical reasons. The returned status gives the outcome of each lane; the solution of
    /// a lane that is not optimal is its best iterate, which may be far from feasible, or its last
    /// iterate if no iterate was finite.
    pub fn solve(
        &mut self,
        row_lower: &[T],
        row_upper: &[T],
        c: &[T],
        tolerances: &Tolerances,
        max_iterations: NonZeroUsize,
    ) -> Solution<'_, T> {
        assert_eq!(row_lower.len(), self.a.size, "One lower bound is needed for each row.");
        assert_eq!(row_upper.len(), self.a.size, "One upper bound is needed for each row.");
        assert_eq!(
            c.len(),
            self.at.size,
            "One objective coefficient is needed for each column."
        );

        self.rows
            .set_bounds(row_lower, row_upper, &self.structure.row_order, self.at.size);
        normal_eqn_init(&self.rows, c, &mut self.path);
        self.progress.reset();

        // Lanes that reach the iteration limit keep this status.
        self.status.fill(LpStatus {
            iterations: max_iterations.get() as u32,
            outcome: LpOutcome::IterationLimit,
        });
        let all_lanes = (1u32 << T::LANES) - 1;
        let mut done = 0u32;

        for iter in 0..max_iterations.get() {
            let outcomes = normal_eqn_step(
                &self.a,
                &self.at,
                &self.structure.factor,
                &mut self.l_data,
                &self.rows,
                &mut self.path,
                &mut self.affine_path,
                &mut self.delta_path,
                &mut self.work,
                &mut self.progress,
                c,
                tolerances,
                done,
            );

            for (lane, outcome) in outcomes.iter().enumerate().take(T::LANES) {
                if let Some(outcome) = outcome {
                    self.status[lane] = LpStatus {
                        iterations: iter as u32,
                        outcome: *outcome,
                    };
                    done |= 1 << lane;
                }
            }

            if done == all_lanes {
                break;
            }
        }

        let not_optimal = (0..T::LANES)
            .filter(|&lane| !self.status[lane].converged())
            .fold(0u32, |lanes, lane| lanes | (1 << lane));
        if not_optimal != 0 {
            self.progress.restore_best(not_optimal, &mut self.path.x);
        }

        Solution {
            x: self.path.x.as_slice(),
            status: self.status.as_slice(),
        }
    }

    /// Recompute the Cholesky factor of the normal matrix at the current iterate.
    ///
    /// This exists so the factorisation can be benchmarked in isolation.
    #[doc(hidden)]
    pub fn refactorise(&mut self) {
        path_following_direct::normal_matrix_cholesky_decomposition(
            &self.a,
            &self.at,
            &self.structure.factor,
            &self.work.d,
            &self.work.diag,
            &mut self.work.gather,
            &mut self.l_data,
        );
    }

    /// Repeat the triangular solves with the current factor and right-hand side.
    ///
    /// This exists so the triangular solves can be benchmarked in isolation.
    #[doc(hidden)]
    pub fn resolve(&mut self) {
        path_following_direct::cholesky_solve(
            &self.structure.factor,
            &self.l_data,
            &self.work.rhs,
            &mut self.delta_path.y,
        );
    }
}
