//! An interior point solver for many small linear programs that share a constraint matrix.
//!
//! The solver works on [`LANES`] programs at once, one in each lane of a SIMD vector, in double
//! or single precision (see [`Real`]). The SIMD instructions are chosen when the solver is
//! created, from those the CPU has (see [`Level`]), so one build runs well on any CPU.
mod common;
mod lanes;
mod path_following_direct;

use common::Matrix;
pub use fearless_simd::Level;
use fearless_simd::{Simd, dispatch, f32x8, f64x8};
pub use ipm_common::{LpBatch, LpOutcome, LpStatus, MatrixStructure};
pub use lanes::LANES;
use lanes::Lanes;
pub use path_following_direct::INFINITE_BOUND;
use path_following_direct::{PathData, Progress, RowData, WorkData, normal_eqn_init, normal_eqn_step};
use std::num::NonZeroUsize;
use std::sync::Arc;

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

impl Tolerances {
    /// Tolerances that single precision can meet.
    pub fn single_precision() -> Self {
        Self {
            primal_feasibility: 1e-5,
            dual_feasibility: 1e-5,
            optimality: 1e-6,
        }
    }
}

/// A floating point type the solver can work in: `f64` or `f32`.
///
/// Single precision does twice the work of double in each instruction, but resolves flows only
/// to about 1e-5 of the size of the program; see [`Tolerances::single_precision`].
pub trait Real: Copy + Default + PartialEq + std::fmt::Debug + Send + Sync + Into<f64> + 'static {
    /// The SIMD vector of [`LANES`] values of this type at the level `S`.
    #[doc(hidden)]
    type Vector<S: Simd>: Lanes<Level = S, Real = Self>;

    /// The nearest value of this type.
    fn from_f64(value: f64) -> Self;
}

impl Real for f64 {
    type Vector<S: Simd> = f64x8<S>;

    fn from_f64(value: f64) -> Self {
        value
    }
}

impl Real for f32 {
    type Vector<S: Simd> = f32x8<S>;

    fn from_f64(value: f64) -> Self {
        value as f32
    }
}

/// The result of solving one linear program per lane.
pub struct Solution<'a, R> {
    /// The value of each column, with one linear program per lane.
    pub x: &'a [[R; LANES]],
    /// The status of the linear program in each lane.
    pub status: &'a [LpStatus],
}

/// A path-following interior point solver that factorises the normal equations directly.
///
/// It solves one linear program per lane:
///
/// ```text
/// maximise c.x  subject to  l <= Ax <= u,  x >= 0
/// ```
///
/// The constraint matrix is given once. The bounds on the rows and the objective are given to
/// each solve, and may differ between lanes. A bound of [`INFINITE_BOUND`] or more in magnitude
/// is no bound, and a row with equal bounds is an equality.
///
/// Every vector has one entry per row or column, each an array with the value of each lane.
pub struct PathFollowingDirectSolver<R: Real> {
    structure: Arc<MatrixStructure>,
    kernel: Box<dyn Kernel<R>>,
}

impl<R: Real> PathFollowingDirectSolver<R> {
    /// Create a solver for matrices with the given structure, using the best SIMD instructions
    /// the CPU has. Every value of the matrix is zero until [`Self::set_matrix_values`] is
    /// called.
    pub fn new(structure: Arc<MatrixStructure>) -> Self {
        Self::with_level(Level::new(), structure)
    }

    /// Create a solver that uses the SIMD instructions of `level`. The results are the same at
    /// every level; this is for tests and benchmarks.
    pub fn with_level(level: Level, structure: Arc<MatrixStructure>) -> Self {
        let kernel = dispatch!(level, simd => new_kernel::<R, _>(simd, &structure));
        Self { structure, kernel }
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
        let values: Vec<[R; LANES]> = values.iter().map(|&v| [R::from_f64(v); LANES]).collect();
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
    pub fn set_matrix_values(&mut self, values: &[[R; LANES]]) {
        assert_eq!(
            values.len(),
            self.structure.num_entries(),
            "One value is needed for each entry of the matrix."
        );
        self.kernel.set_matrix_values(&self.structure, values);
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
        row_lower: &[[R; LANES]],
        row_upper: &[[R; LANES]],
        c: &[[R; LANES]],
        tolerances: &Tolerances,
        max_iterations: NonZeroUsize,
    ) -> Solution<'_, R> {
        assert_eq!(
            row_lower.len(),
            self.structure.num_rows(),
            "One lower bound is needed for each row."
        );
        assert_eq!(
            row_upper.len(),
            self.structure.num_rows(),
            "One upper bound is needed for each row."
        );
        assert_eq!(
            c.len(),
            self.structure.num_cols(),
            "One objective coefficient is needed for each column."
        );
        let (x, status) = self
            .kernel
            .solve(&self.structure, row_lower, row_upper, c, tolerances, max_iterations);
        Solution { x, status }
    }

    /// Recompute the Cholesky factor of the normal matrix at the current iterate.
    ///
    /// This exists so the factorisation can be benchmarked in isolation.
    #[doc(hidden)]
    pub fn refactorise(&mut self) {
        self.kernel.refactorise(&self.structure);
    }

    /// Repeat the triangular solves with the current factor and right-hand side.
    ///
    /// This exists so the triangular solves can be benchmarked in isolation.
    #[doc(hidden)]
    pub fn resolve(&mut self) {
        self.kernel.resolve(&self.structure);
    }
}

/// The solver for one precision at one SIMD level, behind a type that does not depend on the
/// level.
trait Kernel<R>: Send + Sync {
    fn set_matrix_values(&mut self, structure: &MatrixStructure, values: &[[R; LANES]]);

    fn solve(
        &mut self,
        structure: &MatrixStructure,
        row_lower: &[[R; LANES]],
        row_upper: &[[R; LANES]],
        c: &[[R; LANES]],
        tolerances: &Tolerances,
        max_iterations: NonZeroUsize,
    ) -> (&[[R; LANES]], &[LpStatus]);

    fn refactorise(&mut self, structure: &MatrixStructure);

    fn resolve(&mut self, structure: &MatrixStructure);
}

fn new_kernel<R: Real, S: Simd>(level: S, structure: &MatrixStructure) -> Box<dyn Kernel<R>> {
    Box::new(LaneKernel::<R::Vector<S>>::new(level, structure))
}

/// The state of the solver for the vector type `T`.
struct LaneKernel<T: Lanes> {
    level: T::Level,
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
    /// The bounds and objective of a solve.
    lower: Vec<T>,
    upper: Vec<T>,
    c: Vec<T>,
    /// The solution, as arrays.
    x: Vec<[T::Real; LANES]>,
    status: Vec<LpStatus>,
}

impl<T: Lanes> LaneKernel<T> {
    fn new(level: T::Level, structure: &MatrixStructure) -> Self {
        let num_rows = structure.num_rows();
        let num_cols = structure.num_cols();
        let zero = T::splat(level, 0.0);

        Self {
            level,
            a: Matrix::from_pattern(level, structure.a_indptr.clone(), structure.a_indices.clone()),
            at: Matrix::from_pattern(level, structure.at_indptr.clone(), structure.at_indices.clone()),
            l_data: vec![zero; structure.factor_len()],
            rows: RowData::new(level, num_rows),
            path: PathData::new(level, num_rows, num_cols),
            affine_path: PathData::new(level, num_rows, num_cols),
            delta_path: PathData::new(level, num_rows, num_cols),
            work: WorkData::new(level, num_rows, num_cols),
            progress: Progress::new(level, num_cols),
            lower: vec![zero; num_rows],
            upper: vec![zero; num_rows],
            c: vec![zero; num_cols],
            x: vec![[T::Real::default(); LANES]; num_cols],
            status: vec![LpStatus::default(); LANES],
        }
    }

    /// Solve the programs in `lower`, `upper` and `c`. This must be called with the instructions
    /// of the level enabled; see [`Lanes::vectorize`].
    #[inline(always)]
    fn solve_vectorized(&mut self, structure: &MatrixStructure, tolerances: &Tolerances, max_iterations: NonZeroUsize) {
        self.rows
            .set_bounds(&self.lower, &self.upper, &structure.row_order, self.at.size);
        normal_eqn_init(&self.rows, &self.c, &mut self.path);
        self.progress.reset();

        // Lanes that reach the iteration limit keep this status.
        self.status.fill(LpStatus {
            iterations: max_iterations.get() as u32,
            outcome: LpOutcome::IterationLimit,
        });
        let all_lanes = (1u32 << LANES) - 1;
        let mut done = 0u32;

        for iter in 0..max_iterations.get() {
            let outcomes = normal_eqn_step(
                &self.a,
                &self.at,
                &structure.factor,
                &mut self.l_data,
                &self.rows,
                &mut self.path,
                &mut self.affine_path,
                &mut self.delta_path,
                &mut self.work,
                &mut self.progress,
                &self.c,
                tolerances,
                done,
            );

            for (lane, outcome) in outcomes.iter().enumerate() {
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

        let not_optimal = (0..LANES)
            .filter(|&lane| !self.status[lane].converged())
            .fold(0u32, |lanes, lane| lanes | (1 << lane));
        if not_optimal != 0 {
            self.progress.restore_best(not_optimal, &mut self.path.x);
        }
    }
}

impl<T: Lanes> Kernel<T::Real> for LaneKernel<T> {
    fn set_matrix_values(&mut self, structure: &MatrixStructure, values: &[[T::Real; LANES]]) {
        let level = self.level;
        for (index, &value) in values.iter().enumerate() {
            let position = structure.entry_order[index];
            let value = T::load(level, value);
            self.a.data[position] = value;
            self.at.data[structure.at_map[position]] = value;
        }
    }

    fn solve(
        &mut self,
        structure: &MatrixStructure,
        row_lower: &[[T::Real; LANES]],
        row_upper: &[[T::Real; LANES]],
        c: &[[T::Real; LANES]],
        tolerances: &Tolerances,
        max_iterations: NonZeroUsize,
    ) -> (&[[T::Real; LANES]], &[LpStatus]) {
        let level = self.level;
        for (vector, &values) in self.lower.iter_mut().zip(row_lower) {
            *vector = T::load(level, values);
        }
        for (vector, &values) in self.upper.iter_mut().zip(row_upper) {
            *vector = T::load(level, values);
        }
        for (vector, &values) in self.c.iter_mut().zip(c) {
            *vector = T::load(level, values);
        }

        T::vectorize(
            level,
            #[inline(always)]
            || self.solve_vectorized(structure, tolerances, max_iterations),
        );

        for (values, vector) in self.x.iter_mut().zip(&self.path.x) {
            *values = vector.store();
        }
        (&self.x, &self.status)
    }

    fn refactorise(&mut self, structure: &MatrixStructure) {
        T::vectorize(
            self.level,
            #[inline(always)]
            || {
                path_following_direct::normal_matrix_cholesky_decomposition(
                    &self.a,
                    &self.at,
                    &structure.factor,
                    &self.work.d,
                    &self.work.diag,
                    &mut self.work.gather,
                    &mut self.l_data,
                )
            },
        );
    }

    fn resolve(&mut self, structure: &MatrixStructure) {
        T::vectorize(
            self.level,
            #[inline(always)]
            || {
                path_following_direct::cholesky_solve(
                    &structure.factor,
                    &self.l_data,
                    &self.work.rhs,
                    &mut self.delta_path.y,
                )
            },
        );
    }
}
