//! An interior point solver for many small linear programs that share a constraint matrix.
//!
//! The solver is generic over the group of values it works on (see [`Lanes`]). With `f64` it
//! solves one program at a time; with [`wide::f64x4`] it solves four at once using SIMD.
mod common;
mod lanes;
mod path_following_direct;

use common::Matrix;
use ipm_common::SparseNormalCholeskyIndices;
pub use ipm_common::{LpBatch, LpOutcome, LpStatus};
pub use lanes::Lanes;
use nalgebra_sparse::CsrMatrix;
pub use path_following_direct::INFINITE_BOUND;
use path_following_direct::{FactorIndices, PathData, Progress, RowData, WorkData, normal_eqn_init, normal_eqn_step};
use std::num::NonZeroUsize;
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
    a: Matrix<T>,
    at: Matrix<T>,
    /// The position in `at` of each entry of `a`.
    at_map: Vec<usize>,
    factor: FactorIndices,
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
    /// Create a solver for the constraint matrix given in compressed sparse row form.
    ///
    /// The values are the same in every lane; use [`Self::set_matrix_values`] to give each lane
    /// its own.
    pub fn from_data(
        num_rows: usize,
        num_cols: usize,
        row_offsets: Vec<usize>,
        col_indices: Vec<usize>,
        values: Vec<f64>,
    ) -> Self {
        let a = CsrMatrix::try_from_csr_data(num_rows, num_cols, row_offsets, col_indices, values)
            .expect("Failed to create matrix from given data");

        let normal_indices = SparseNormalCholeskyIndices::from_matrix(&a);
        let l_data = vec![T::splat(0.0); normal_indices.lindices.len()];

        let a = Matrix::from_sparse_matrix(&a);
        let (at, at_map) = a.transpose(num_cols);

        Self {
            a,
            at,
            at_map,
            factor: FactorIndices::from_indices(&normal_indices),
            l_data,
            rows: RowData::new(num_rows),
            path: PathData::new(num_rows, num_cols),
            affine_path: PathData::new(num_rows, num_cols),
            delta_path: PathData::new(num_rows, num_cols),
            work: WorkData::new(num_rows, num_cols),
            progress: Progress::new(num_cols),
            status: vec![LpStatus::default(); T::LANES],
        }
    }

    /// Set the values of the constraint matrix's entries, which may differ between lanes.
    ///
    /// The entries are in the order they were given to [`Self::from_data`]; which entries there
    /// are cannot change. An entry may be zero.
    pub fn set_matrix_values(&mut self, values: &[T]) {
        assert_eq!(
            values.len(),
            self.a.data.len(),
            "One value is needed for each entry of the matrix."
        );
        for (index, &value) in values.iter().enumerate() {
            self.a.data[index] = value;
            self.at.data[self.at_map[index]] = value;
        }
    }

    /// Solve one linear program per lane.
    ///
    /// The solve stops when every lane has stopped or after `max_iterations` steps. Each lane
    /// stops when its program is optimal, infeasible or unbounded, or when it can make no more
    /// progress. A lane that stops making progress is optimal if its best iterate came within a
    /// thousand times every tolerance, and is returned to that iterate; otherwise it has failed
    /// for numerical reasons. The returned status gives the outcome of each lane; the solution of
    /// a lane that is not optimal is its last iterate.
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

        self.rows.set_bounds(row_lower, row_upper, self.at.size);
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
                &self.factor,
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
            &self.factor.a_norm,
            &self.factor.l_decomp,
            &self.work.d,
            &self.work.diag,
            &self.factor.l,
            &mut self.l_data,
        );
    }

    /// Repeat the triangular solves with the current factor and right-hand side.
    ///
    /// This exists so the triangular solves can be benchmarked in isolation.
    #[doc(hidden)]
    pub fn resolve(&mut self) {
        path_following_direct::cholesky_solve(
            self.a.size,
            &self.factor.l,
            &self.factor.lt,
            &self.l_data,
            &self.work.rhs,
            &mut self.delta_path.y,
        );
    }
}
