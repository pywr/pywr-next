//! An interior point solver for many small linear programs that share a constraint matrix.
//!
//! The solver is generic over the group of values it works on (see [`Lanes`]). With `f64` it
//! solves one program at a time; with [`wide::f64x4`] it solves four at once using SIMD.
mod common;
mod lanes;
mod path_following_direct;

use common::Matrix;
use ipm_common::SparseNormalCholeskyIndices;
pub use ipm_common::{LpBatch, LpStatus};
pub use lanes::Lanes;
use nalgebra_sparse::CsrMatrix;
pub use path_following_direct::INFINITE_BOUND;
use path_following_direct::{FactorIndices, PathData, RowData, WorkData, normal_eqn_init, normal_eqn_step};
use std::num::NonZeroUsize;
use wide::f64x4;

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
            optimality: 1e-8,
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
    factor: FactorIndices,
    l_data: Vec<T>,
    rows: RowData<T>,
    path: PathData<T>,
    delta_path: PathData<T>,
    work: WorkData<T>,
    status: Vec<LpStatus>,
}

/// The solver for four linear programs at a time.
pub type PathFollowingDirectSimdSolver = PathFollowingDirectSolver<f64x4>;

/// The solver for one linear program at a time.
pub type PathFollowingDirectScalarSolver = PathFollowingDirectSolver<f64>;

impl<T: Lanes> PathFollowingDirectSolver<T> {
    /// Create a solver for the constraint matrix given in compressed sparse row form.
    pub fn from_data(
        num_rows: usize,
        num_cols: usize,
        row_offsets: Vec<usize>,
        col_indices: Vec<usize>,
        values: Vec<f64>,
    ) -> Self {
        let a = CsrMatrix::try_from_csr_data(num_rows, num_cols, row_offsets, col_indices, values)
            .expect("Failed to create matrix from given data");
        let at = a.transpose();

        let normal_indices = SparseNormalCholeskyIndices::from_matrix(&a);
        let l_data = vec![T::splat(0.0); normal_indices.lindices.len()];

        Self {
            a: Matrix::from_sparse_matrix(&a),
            at: Matrix::from_sparse_matrix(&at),
            factor: FactorIndices::from_indices(&normal_indices),
            l_data,
            rows: RowData::new(num_rows),
            path: PathData::new(num_rows, num_cols),
            delta_path: PathData::new(num_rows, num_cols),
            work: WorkData::new(num_rows, num_cols),
            status: vec![LpStatus::default(); T::LANES],
        }
    }

    /// Solve one linear program per lane.
    ///
    /// The solve stops when every lane has converged or after `max_iterations` steps. Lanes that
    /// did not converge are reported in the returned status; their solution is the last iterate.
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
        normal_eqn_init(&self.rows, &mut self.path);

        let delta = T::splat(0.1);
        self.status.fill(LpStatus::default());
        let mut iter = 0;

        loop {
            let converged = normal_eqn_step(
                &self.a,
                &self.at,
                &self.factor,
                &mut self.l_data,
                &self.rows,
                &mut self.path,
                &mut self.delta_path,
                &mut self.work,
                c,
                delta,
                tolerances,
            );

            // A converged lane takes no further steps, so its count stops at the first
            // iteration it is seen to have converged.
            for (lane, lane_status) in self.status.iter_mut().enumerate() {
                if !lane_status.converged && converged & (1 << lane) != 0 {
                    lane_status.iterations = iter as u32;
                    lane_status.converged = true;
                }
            }

            if self.status.iter().all(|s| s.converged) {
                break;
            }

            iter += 1;

            if iter >= max_iterations.get() {
                // Lanes that have not converged have taken every step allowed.
                for lane_status in self.status.iter_mut().filter(|s| !s.converged) {
                    lane_status.iterations = iter as u32;
                }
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
            &self.path.x,
            &self.path.z,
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
