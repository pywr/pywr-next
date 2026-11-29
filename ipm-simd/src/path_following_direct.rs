//! A primal-dual path-following method for linear programs with ranged rows.
//!
//! The linear program is
//!
//! ```text
//! maximise c.x  subject to  l <= Ax <= u,  x >= 0
//! ```
//!
//! where each row's `l` and `u` may be infinite. A slack `w` is added to every row, so that
//! `Ax + w = b` with `b = u` where the row has an upper bound and `b = l` otherwise. The bounds
//! on the row become bounds on its slack. The distance of the slack from each bound, and the
//! dual variable that goes with it, are:
//!
//! - from the upper bound of the row, `s_u = w`, with dual `v >= 0`;
//! - from the lower bound of the row, `s_l = t`, with dual `q >= 0`, where `w + t = k`, and
//!   `k = u - l` if the row has both bounds and `k = 0` if it has only a lower bound.
//!
//! `t` is a variable of its own rather than `k - w`: when the slack is close to its lower bound
//! that difference loses its precision, and can be zero when the distance is not.
//!
//! The dual of the row itself is `y = v - q`. A row with `l = u` has no slack and a free `y`.
//! A row with neither bound is left out of the program: its `y` is held at zero.
//!
//! Every row can be of a different kind in each lane. The kinds are told apart by indicator
//! values of zero or one (see [`RowData`]) so that the arithmetic is the same for every lane.
//!
//! Each step is Mehrotra's predictor-corrector method. The normal equations
//! `(A D A^T + E) dy = rhs` are factorised once by sparse Cholesky and solved twice: for the
//! affine direction, which aims straight at a solution, and for the corrected direction, which
//! adds centring and a second-order correction. `D` is diagonal with `1 / (z/x + rho)`, where
//! `rho` is a small primal regularisation, and `E` is diagonal with `1 / (v/s_u + q/t)` for a
//! row with a slack and zero for an equality row. The primal and dual variables take steps of
//! different lengths.
//!
//! Each lane stops when its program is optimal, or is found to be infeasible or unbounded, or
//! its iterates are no longer finite. A lane that has stopped takes no further steps.
use crate::Tolerances;
use crate::common::{Matrix, matrix_vector_product};
use crate::lanes::{LANES, Lanes};
use ipm_common::{CholeskyPattern, LpOutcome};

/// A bound at least this large in magnitude is treated as no bound at all.
pub const INFINITE_BOUND: f64 = 1e20;

/// The fraction of the distance to the boundary that a step may take.
const STEP_FRACTION: f64 = 0.995;

/// The primal regularisation `rho`. It bounds the entries of `D` by `1 / rho`, which keeps the
/// normal matrix from being dominated by columns whose `x` grows without limit.
const PRIMAL_REGULARISATION: f64 = 1e-10;

/// The dual regularisation `delta`, added to the diagonal of the normal matrix for each equality
/// row. An equality row's dual is free, so nothing else limits how far a step moves it. Where an
/// equality fixes a flow, as a row `0 <= x <= 0` does, that flow's dual `z` and the row's dual can
/// then grow together without limit as `x` approaches zero, until rounding error in the dual
/// residual stops the solve converging. This bounds each step's change in the dual by about
/// `1 / delta` times the primal residual.
const DUAL_REGULARISATION: f64 = 1e-8;

/// How nearly an iterate must satisfy the conditions of a ray, relative to its size.
///
/// A ray of the duals shows that no primal point is feasible, and a ray of the primal shows the
/// objective is unbounded. Each is tested only once the iterate's size, relative to the size of
/// the data, passes the reciprocal of this; below that the conditions could hold by chance.
const RAY_TOLERANCE: f64 = 1e-6;

/// A corrected step shorter than this, in either the primal or the dual, is replaced by a step
/// along a more centred direction if that is longer.
const SHORT_STEP: f64 = 0.1;

/// The least centring parameter of the direction that replaces a short step.
const SAFE_CENTRING: f64 = 0.5;

/// An iterate within this multiple of every tolerance is acceptable. A lane whose progress
/// stalls is stopped, and is optimal if its best iterate was acceptable.
const ACCEPTABLE_MULTIPLE: f64 = 1e3;

/// Progress is a reduction of the merit (see [`Progress`]) to this fraction of its best value.
const PROGRESS_FRACTION: f64 = 0.9;

/// A lane stops after this many steps in a row without progress once it is feasible.
const STALL_LIMIT: u32 = 5;

/// The kind of each row in each lane, for one solve.
///
/// The indicators are one where they apply and zero where they do not.
pub struct RowData<T: Lanes> {
    level: T::Level,
    /// The right-hand side `b` of `Ax + w = b`; zero for a row with neither bound.
    b: Vec<T>,
    /// One if the row has an upper bound and is not an equality.
    has_upper: Vec<T>,
    /// One if the row has a lower bound and is not an equality.
    has_lower: Vec<T>,
    /// One if the row has either bound and is not an equality, so that it has a slack.
    has_slack: Vec<T>,
    /// `u - l` for a row with both bounds, otherwise zero.
    range: Vec<T>,
    /// One if the row has neither bound.
    free: Vec<T>,
    /// The number of complementarity pairs in each lane: one per column, and one for each
    /// bound of each row.
    num_pairs: T,
}

impl<T: Lanes> RowData<T> {
    pub fn new(level: T::Level, num_rows: usize) -> Self {
        Self {
            level,
            b: vec![T::splat(level, 0.0); num_rows],
            has_upper: vec![T::splat(level, 0.0); num_rows],
            has_lower: vec![T::splat(level, 0.0); num_rows],
            has_slack: vec![T::splat(level, 0.0); num_rows],
            range: vec![T::splat(level, 0.0); num_rows],
            free: vec![T::splat(level, 0.0); num_rows],
            num_pairs: T::splat(level, 0.0),
        }
    }

    /// Classify every row from its bounds. The bounds of the row at each position are at the
    /// index `order` gives for it.
    ///
    /// A row whose lower bound is not below its upper bound is an equality at the upper bound.
    #[inline(always)]
    pub fn set_bounds(&mut self, lower: &[T], upper: &[T], order: &[usize], num_cols: usize) {
        let level = self.level;
        let mut num_pairs = [num_cols as f64; LANES];

        for row in 0..self.b.len() {
            let (lower, upper) = (lower[order[row]], upper[order[row]]);

            let mut kinds = [RowKind::Free; LANES];
            for (lane, kind) in kinds.iter_mut().enumerate().take(LANES) {
                *kind = RowKind::from_bounds(lower.lane(lane), upper.lane(lane));
                num_pairs[lane] += kind.num_bounds();
            }
            let indicator = |is: fn(RowKind) -> bool| T::from_fn(level, |lane| if is(kinds[lane]) { 1.0 } else { 0.0 });

            self.b[row] = T::from_fn(level, |lane| match kinds[lane] {
                RowKind::Free => 0.0,
                RowKind::Lower => lower.lane(lane),
                RowKind::Upper | RowKind::Ranged | RowKind::Equality => upper.lane(lane),
            });
            self.range[row] = T::from_fn(level, |lane| match kinds[lane] {
                RowKind::Ranged => upper.lane(lane) - lower.lane(lane),
                _ => 0.0,
            });
            self.has_upper[row] = indicator(|kind| matches!(kind, RowKind::Upper | RowKind::Ranged));
            self.has_lower[row] = indicator(|kind| matches!(kind, RowKind::Lower | RowKind::Ranged));
            self.has_slack[row] = indicator(|kind| !matches!(kind, RowKind::Equality | RowKind::Free));
            self.free[row] = indicator(|kind| matches!(kind, RowKind::Free));
        }

        self.num_pairs = T::from_fn(level, |lane| num_pairs[lane]);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum RowKind {
    /// `Ax <= u`
    Upper,
    /// `Ax >= l`
    Lower,
    /// `l <= Ax <= u` with `l < u`
    Ranged,
    /// `Ax = u`
    Equality,
    /// No bound.
    Free,
}

impl RowKind {
    /// The number of bounds that have a slack distance and a dual variable.
    fn num_bounds(self) -> f64 {
        match self {
            Self::Upper | Self::Lower => 1.0,
            Self::Ranged => 2.0,
            Self::Equality | Self::Free => 0.0,
        }
    }

    fn from_bounds(lower: f64, upper: f64) -> Self {
        let has_lower = lower > -INFINITE_BOUND;
        let has_upper = upper < INFINITE_BOUND;
        match (has_lower, has_upper) {
            (false, false) => Self::Free,
            (false, true) => Self::Upper,
            (true, false) => Self::Lower,
            (true, true) if lower < upper => Self::Ranged,
            (true, true) => Self::Equality,
        }
    }
}

/// The primal and dual variables of the path.
pub struct PathData<T> {
    /// The columns.
    pub x: Vec<T>,
    /// The duals of `x >= 0`.
    pub z: Vec<T>,
    /// The duals of the rows.
    pub y: Vec<T>,
    /// The slacks of the rows.
    pub w: Vec<T>,
    /// The distances of the rows' slacks from their lower bounds; zero for a row without one.
    pub t: Vec<T>,
    /// The duals of the rows' upper bounds.
    pub v: Vec<T>,
    /// The duals of the rows' lower bounds.
    pub q: Vec<T>,
}

impl<T: Lanes> PathData<T> {
    pub fn new(level: T::Level, num_rows: usize, num_cols: usize) -> Self {
        Self {
            x: vec![T::splat(level, 0.0); num_cols],
            z: vec![T::splat(level, 0.0); num_cols],
            y: vec![T::splat(level, 0.0); num_rows],
            w: vec![T::splat(level, 0.0); num_rows],
            t: vec![T::splat(level, 0.0); num_rows],
            v: vec![T::splat(level, 0.0); num_rows],
            q: vec![T::splat(level, 0.0); num_rows],
        }
    }
}

/// Buffers used within a step.
pub struct WorkData<T> {
    /// A work array the size of `x`.
    tmp: Vec<T>,
    /// The dual residual `c - A^T y + z`.
    rd: Vec<T>,
    /// The scaling `D` of each column.
    pub d: Vec<T>,
    /// `1/x` and `1/z`.
    inv_x: Vec<T>,
    inv_z: Vec<T>,
    /// `r_d + r_xz/x` for each column.
    g: Vec<T>,
    /// The target of each column's complementarity product, less its current value.
    rxz: Vec<T>,
    /// The primal residual `b - Ax - w`.
    rp: Vec<T>,
    /// The residual `k - w - t` of each row with a lower bound.
    rt: Vec<T>,
    /// The right-hand side of the normal equations.
    pub rhs: Vec<T>,
    /// The diagonal term `E` of the normal matrix, without the term for free rows.
    e: Vec<T>,
    /// The diagonal added to the normal matrix: `E`, or a large value for a free row.
    pub diag: Vec<T>,
    /// `r_v/s_u - (r_q - q r_t)/t` for each row.
    h: Vec<T>,
    /// `1/s_u` where the row has an upper bound, otherwise zero.
    inv_su: Vec<T>,
    /// `1/t` where the row has a lower bound, otherwise zero.
    inv_sl: Vec<T>,
    /// The dense work vector of the Cholesky factorisation; zero between factorisations.
    pub gather: Vec<T>,
    /// `1/v` where the row has an upper bound, otherwise zero.
    inv_v: Vec<T>,
    /// `1/q` where the row has a lower bound, otherwise zero.
    inv_q: Vec<T>,
    /// The target of each row's upper bound complementarity product, less its current value.
    rv: Vec<T>,
    /// The target of each row's lower bound complementarity product, less its current value.
    rq: Vec<T>,
}

impl<T: Lanes> WorkData<T> {
    pub fn new(level: T::Level, num_rows: usize, num_cols: usize) -> Self {
        let cols = || vec![T::splat(level, 0.0); num_cols];
        let rows = || vec![T::splat(level, 0.0); num_rows];
        Self {
            tmp: cols(),
            rd: cols(),
            d: cols(),
            inv_x: cols(),
            inv_z: cols(),
            g: cols(),
            rxz: cols(),
            rp: rows(),
            rt: rows(),
            rhs: rows(),
            e: rows(),
            diag: rows(),
            h: rows(),
            inv_su: rows(),
            inv_sl: rows(),
            gather: rows(),
            inv_v: rows(),
            inv_q: rows(),
            rv: rows(),
            rq: rows(),
        }
    }
}

/// The best iterate of each lane so far.
///
/// An iterate's merit is the largest of its relative primal and dual residuals and its relative
/// gap, each divided by its tolerance; it is optimal when the merit is at most one. Near a
/// solution that the arithmetic cannot resolve, as when a program is infeasible by less than
/// the tolerance, the merit can stop falling and then grow as the duals do. The best iterate is
/// kept so that it can be returned instead.
pub struct Progress<T: Lanes> {
    level: T::Level,
    /// The columns of the best iterate of each lane.
    best_x: Vec<T>,
    best_merit: [f64; LANES],
    /// The smallest sum of the complementarity products of each lane so far.
    best_gap: [f64; LANES],
    /// The steps taken since the merit last made progress.
    stalled: [u32; LANES],
}

impl<T: Lanes> Progress<T> {
    pub fn new(level: T::Level, num_cols: usize) -> Self {
        Self {
            level,
            best_x: vec![T::splat(level, 0.0); num_cols],
            best_merit: [f64::INFINITY; LANES],
            best_gap: [f64::INFINITY; LANES],
            stalled: [0; LANES],
        }
    }

    /// Forget the iterates of a previous solve.
    pub fn reset(&mut self) {
        self.best_merit = [f64::INFINITY; LANES];
        self.best_gap = [f64::INFINITY; LANES];
        self.stalled = [0; LANES];
    }

    /// Return the lanes in `lanes` to their best iterate, where they have one.
    #[inline(always)]
    pub fn restore_best(&self, lanes: u32, x: &mut [T]) {
        let level = self.level;
        let restore = T::from_fn(level, |lane| {
            if lanes & (1 << lane) != 0 && self.best_merit[lane].is_finite() {
                1.0
            } else {
                0.0
            }
        });
        let zero = T::splat(level, 0.0);
        for (x, &best) in x.iter_mut().zip(&self.best_x) {
            *x = restore.select_le(zero, *x, best);
        }
    }
}

/// Compute the Cholesky factor `L` of the normal matrix `A D A^T + diag`, by columns.
///
/// This is the up-looking method: each row of `L` is found in turn from the rows before it.
/// The row of the normal matrix is gathered into the dense work vector `x`, then reduced by the
/// columns of `L` found so far, each of which holds the entries of the rows before this one.
///
/// The normal matrix becomes singular to working precision when a row comes to depend on the
/// rows before it. This is usual near a solution where two rows limit the same flow. The pivot
/// of such a row is all rounding error, and can be exactly zero. A zero pivot is replaced by a
/// very large value, which leaves that row's `dy` at zero for this step; without this the
/// division by the pivot would fill the step with infinities.
///
/// A pivot that is small or negative for the same reason is still used, by its magnitude.
/// Skipping those rows as well was tried and stops some programs converging.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub fn normal_matrix_cholesky_decomposition<T: Lanes>(
    a: &Matrix<T>,
    at: &Matrix<T>,
    pattern: &CholeskyPattern,
    d: &[T],
    diag: &[T],
    x: &mut [T],
    l_data: &mut [T],
) {
    let level = a.level;
    let zero = T::splat(level, 0.0);

    for k in 0..a.size {
        // Gather row `k` of `A D A^T`, up to the diagonal, into `x`.
        for index in a.indptr[k]..a.indptr[k + 1] {
            let col = a.indices[index];
            let scaled = a.data[index] * d[col];
            for position in at.indptr[col]..at.indptr[col + 1] {
                let j = at.indices[position];
                if j > k {
                    break;
                }
                x[j] += scaled * at.data[position];
            }
        }
        let mut pivot = x[k] + diag[k];
        x[k] = zero;

        // Each entry `L[k, j]` in turn, with `j` increasing: its value is the gathered entry,
        // less the products already subtracted, divided by the pivot of column `j`. It then
        // reduces the later entries of row `k` through column `j`.
        let row_start = pattern.row_offsets[k];
        let row_end = pattern.row_offsets[k + 1] - 1;
        for entry in row_start..row_end {
            let j = pattern.row_cols[entry];
            let position = pattern.row_to_col[entry];
            let column_start = pattern.col_offsets[j];

            let value = x[j] / l_data[column_start];
            x[j] = zero;
            // The entries of column `j` before this one are in the rows between `j` and `k`.
            for p in column_start + 1..position {
                let i = pattern.col_rows[p];
                x[i] -= l_data[p] * value;
            }
            l_data[position] = value;
            pivot -= value * value;
        }

        let magnitude = pivot.abs();
        l_data[pattern.col_offsets[k]] = magnitude
            .select_le(zero, T::splat(level, T::SKIPPED_PIVOT), magnitude)
            .sqrt();
    }
}

/// Solve `L L^T x = b` for `x`, given `L` by columns.
#[inline(always)]
pub fn cholesky_solve<T: Lanes>(pattern: &CholeskyPattern, l_data: &[T], b: &[T], x: &mut [T]) {
    let n = pattern.col_offsets.len() - 1;
    x[..n].copy_from_slice(&b[..n]);

    // Forward substitution with `L`.
    for j in 0..n {
        let start = pattern.col_offsets[j];
        let xj = x[j] / l_data[start];
        x[j] = xj;
        for p in start + 1..pattern.col_offsets[j + 1] {
            let i = pattern.col_rows[p];
            x[i] -= l_data[p] * xj;
        }
    }

    // Backward substitution with `L^T`, whose rows are the columns of `L`.
    for j in (0..n).rev() {
        let start = pattern.col_offsets[j];
        let mut xj = x[j];
        for p in start + 1..pattern.col_offsets[j + 1] {
            xj -= l_data[p] * x[pattern.col_rows[p]];
        }
        x[j] = xj / l_data[start];
    }
}

/// The variables of the path, borrowed as slices of exactly the length they are indexed over.
///
/// A slice's length is known not to change, which lets the bounds checks be removed from the
/// loops; through the `Vec`s it would be read again after every write.
struct Vars<'a, T> {
    x: &'a mut [T],
    z: &'a mut [T],
    y: &'a mut [T],
    w: &'a mut [T],
    t: &'a mut [T],
    v: &'a mut [T],
    q: &'a mut [T],
}

impl<'a, T> Vars<'a, T> {
    #[inline(always)]
    fn new(path: &'a mut PathData<T>, num_rows: usize, num_cols: usize) -> Self {
        Self {
            x: &mut path.x[..num_cols],
            z: &mut path.z[..num_cols],
            y: &mut path.y[..num_rows],
            w: &mut path.w[..num_rows],
            t: &mut path.t[..num_rows],
            v: &mut path.v[..num_rows],
            q: &mut path.q[..num_rows],
        }
    }
}

/// The kind of each row, borrowed as slices.
struct Rows<'a, T: Lanes> {
    level: T::Level,
    b: &'a [T],
    has_upper: &'a [T],
    has_lower: &'a [T],
    has_slack: &'a [T],
    range: &'a [T],
    free: &'a [T],
}

impl<'a, T: Lanes> Rows<'a, T> {
    #[inline(always)]
    fn new(rows: &'a RowData<T>, num_rows: usize) -> Self {
        Self {
            level: rows.level,
            b: &rows.b[..num_rows],
            has_upper: &rows.has_upper[..num_rows],
            has_lower: &rows.has_lower[..num_rows],
            has_slack: &rows.has_slack[..num_rows],
            range: &rows.range[..num_rows],
            free: &rows.free[..num_rows],
        }
    }
}

/// Solve the Newton system for a direction, given the targets of the complementarity products
/// in `work.rxz`, `work.rv` and `work.rq`. The normal matrix must already be factorised.
///
/// Returns the reciprocals of the longest primal and dual steps along the direction that keep
/// every variable that must be positive from becoming negative. A reciprocal of zero means any
/// step is safe.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn solve_direction<T: Lanes>(
    a: &Matrix<T>,
    at: &Matrix<T>,
    factor: &CholeskyPattern,
    l_data: &[T],
    rows: &Rows<T>,
    vars: &Vars<T>,
    work: &mut WorkData<T>,
    dir: &mut Vars<T>,
) -> (T, T) {
    let level = rows.level;
    let one = T::splat(level, 1.0);
    let num_rows = a.size;
    let num_cols = at.size;
    let tmp = &mut work.tmp[..num_cols];
    let g = &mut work.g[..num_cols];
    let rd = &work.rd[..num_cols];
    let d = &work.d[..num_cols];
    let inv_x = &work.inv_x[..num_cols];
    let inv_z = &work.inv_z[..num_cols];
    let rxz = &work.rxz[..num_cols];
    let rp = &work.rp[..num_rows];
    let rt = &work.rt[..num_rows];
    let rhs = &mut work.rhs[..num_rows];
    let e = &work.e[..num_rows];
    let h = &mut work.h[..num_rows];
    let inv_su = &work.inv_su[..num_rows];
    let inv_sl = &work.inv_sl[..num_rows];
    let inv_v = &work.inv_v[..num_rows];
    let inv_q = &work.inv_q[..num_rows];
    let rv = &work.rv[..num_rows];
    let rq = &work.rq[..num_rows];

    // With `g = r_d + r_xz/x` and `h = r_v/s_u - (r_q - q r_t)/t` the system reduces to
    //     (A D A^T + E) dy = A D g + E h - r_p.
    for col in 0..num_cols {
        g[col] = rd[col] + rxz[col] * inv_x[col];
        tmp[col] = d[col] * g[col];
    }
    for row in 0..num_rows {
        h[row] = inv_su[row] * rv[row] - inv_sl[row] * (rq[row] - vars.q[row] * rt[row]);
        rhs[row] = (a.row_dot(row, tmp) + e[row] * h[row] - rp[row]) * (one - rows.free[row]);
    }

    cholesky_solve(factor, l_data, rhs, dir.y);

    // The other directions follow from `dy`:
    //     dx = D (g - A^T dy)
    //     dz = (r_xz - z dx) / x
    //     dw = E (h - dy)
    //     dv = (r_v - v dw) / s_u
    //     dt = r_t - dw
    //     dq = (r_q - q dt) / t
    // and the step limits from the ratios of each direction to its variable.
    let mut primal = T::splat(level, 0.0);
    let mut dual = T::splat(level, 0.0);

    for row in 0..num_rows {
        dir.y[row] = dir.y[row] * (one - rows.free[row]);
    }
    for col in 0..num_cols {
        let atdy = at.row_dot(col, dir.y);
        let dx = d[col] * (g[col] - atdy);
        let dz = (rxz[col] - vars.z[col] * dx) * inv_x[col];
        dir.x[col] = dx;
        dir.z[col] = dz;
        primal = primal.max(-dx * inv_x[col]);
        dual = dual.max(-dz * inv_z[col]);
    }
    for row in 0..num_rows {
        let dw = e[row] * (h[row] - dir.y[row]);
        let dt = rows.has_lower[row] * (rt[row] - dw);
        let dv = (rv[row] - vars.v[row] * dw) * inv_su[row];
        let dq = (rq[row] - vars.q[row] * dt) * inv_sl[row];
        dir.w[row] = dw;
        dir.t[row] = dt;
        dir.v[row] = dv;
        dir.q[row] = dq;
        primal = primal.max(-dw * inv_su[row]).max(-dt * inv_sl[row]);
        dual = dual.max(-dv * inv_v[row]).max(-dq * inv_q[row]);
    }

    (primal, dual)
}

/// Perform a single step of the predictor-corrector method.
///
/// The lanes whose bits are set in `done` have already stopped; they are not tested and take
/// no step. Returns the outcome of each lane that stops at this step.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub fn normal_eqn_step<T: Lanes>(
    a: &Matrix<T>,  // Sparse A matrix
    at: &Matrix<T>, // Sparse transpose of A matrix
    factor: &CholeskyPattern,
    l_data: &mut [T],
    rows: &RowData<T>,
    path: &mut PathData<T>,
    affine_path: &mut PathData<T>,
    delta_path: &mut PathData<T>,
    work: &mut WorkData<T>,
    progress: &mut Progress<T>,
    c: &[T],
    tolerances: &Tolerances,
    done: u32,
) -> [Option<LpOutcome>; LANES] {
    let level = rows.level;
    let zero = T::splat(level, 0.0);
    let one = T::splat(level, 1.0);
    let num_rows = a.size;
    let num_cols = at.size;
    let num_pairs = rows.num_pairs;

    let rows = Rows::new(rows, num_rows);
    let mut vars = Vars::new(path, num_rows, num_cols);
    let mut affine = Vars::new(affine_path, num_rows, num_cols);
    let mut delta = Vars::new(delta_path, num_rows, num_cols);
    let c = &c[..num_cols];

    // The residuals, objectives and sizes that the tests for stopping need.
    let mut rp_sq = zero;
    let mut b_sq = zero;
    let mut ax_w_sq = zero;
    {
        let rp = &mut work.rp[..num_rows];
        let rt = &mut work.rt[..num_rows];
        for row in 0..num_rows {
            let r = rows.has_lower[row] * (rows.range[row] - vars.w[row] - vars.t[row]);
            rt[row] = r;
            rp_sq += r * r;

            let not_free = one - rows.free[row];
            let ax_w = (a.row_dot(row, vars.x) + vars.w[row]) * not_free;
            let r = rows.b[row] * not_free - ax_w;
            rp[row] = r;
            rp_sq += r * r;
            b_sq += rows.b[row] * rows.b[row];
            ax_w_sq += ax_w * ax_w;
        }
    }

    let mut rd_sq = zero;
    let mut c_sq = zero;
    let mut aty_z_sq = zero;
    let mut pobj = zero;
    let mut gap = zero;
    let mut x_sq = zero;
    let mut z_sq = zero;
    {
        let tmp = &mut work.tmp[..num_cols];
        let rd = &mut work.rd[..num_cols];
        matrix_vector_product(at, vars.y, tmp);
        for col in 0..num_cols {
            let aty_z = tmp[col] - vars.z[col];
            let r = c[col] - aty_z;
            rd[col] = r;
            rd_sq += r * r;
            c_sq += c[col] * c[col];
            aty_z_sq += aty_z * aty_z;
            pobj += c[col] * vars.x[col];
            gap += vars.x[col] * vars.z[col];
            x_sq += vars.x[col] * vars.x[col];
            z_sq += vars.z[col] * vars.z[col];
        }
    }

    let mut dobj = zero;
    let mut w_sq = zero;
    let mut y_sq = zero;
    for row in 0..num_rows {
        gap += rows.has_upper[row] * vars.w[row] * vars.v[row] + rows.has_lower[row] * vars.t[row] * vars.q[row];
        dobj += rows.b[row] * vars.y[row] + rows.range[row] * vars.q[row];
        w_sq += vars.w[row] * vars.w[row];
        y_sq += vars.y[row] * vars.y[row];
    }
    let mu = gap / num_pairs;

    // Test each lane that has not stopped.
    let norm_b = b_sq.sqrt();
    let norm_c = c_sq.sqrt();
    let rel_primal = rp_sq.sqrt() / (one + norm_b);
    let rel_dual = rd_sq.sqrt() / (one + norm_c);
    let rel_gap = gap / (one + pobj.abs());
    let primal_size = (x_sq + w_sq).sqrt();
    let dual_size = (y_sq + z_sq).sqrt();
    let ax_w = ax_w_sq.sqrt();
    let aty_z = aty_z_sq.sqrt();

    let mut outcomes = [None; LANES];
    let mut stopped = done;
    // The lanes whose iterate is the best so far, and those to be returned to their best.
    let mut improved = 0u32;
    let mut restore = 0u32;

    for (lane, outcome) in outcomes.iter_mut().enumerate().take(LANES) {
        if done & (1 << lane) != 0 {
            continue;
        }
        let rel_primal = rel_primal.lane(lane);
        let rel_dual = rel_dual.lane(lane);
        let rel_gap = rel_gap.lane(lane);
        let pobj = pobj.lane(lane);
        let dobj = dobj.lane(lane);
        let primal_size = primal_size.lane(lane);
        let dual_size = dual_size.lane(lane);

        let merit = (rel_primal / tolerances.primal_feasibility)
            .max(rel_dual / tolerances.dual_feasibility)
            .max(rel_gap / tolerances.optimality);
        let finite = [merit, pobj, dobj, primal_size, dual_size]
            .iter()
            .all(|v| v.is_finite());

        // Only an iterate that is already feasible to the acceptable level can be stalled. Before
        // then the merit may fall slowly while the solve is still making progress.
        let feasible = rel_primal <= ACCEPTABLE_MULTIPLE * tolerances.primal_feasibility
            && rel_dual <= ACCEPTABLE_MULTIPLE * tolerances.dual_feasibility;
        // Once an acceptable iterate has been found, a step that does not improve on it counts
        // as stalled even if it has left the feasible region: the iterates can be lost to
        // rounding error near the solution, and the solve should then stop at the best one.
        let best_merit = progress.best_merit[lane];
        let had_acceptable = best_merit <= ACCEPTABLE_MULTIPLE;
        // While the gap is what keeps an iterate from being optimal, a fall in the gap itself is
        // progress. The merit measures the gap relative to the objective, so where the optimal
        // objective is near zero it can stay level while the gap falls quickly.
        let lane_gap = gap.lane(lane);
        let gap_bound = rel_gap / tolerances.optimality
            >= (rel_primal / tolerances.primal_feasibility).max(rel_dual / tolerances.dual_feasibility);
        let gap_progress = gap_bound && lane_gap < PROGRESS_FRACTION * progress.best_gap[lane];
        if finite && lane_gap < progress.best_gap[lane] {
            progress.best_gap[lane] = lane_gap;
        }
        if !finite || ((feasible || had_acceptable) && merit >= PROGRESS_FRACTION * best_merit && !gap_progress) {
            progress.stalled[lane] += 1;
        } else {
            progress.stalled[lane] = 0;
        }
        if finite && merit < best_merit {
            progress.best_merit[lane] = merit;
            improved |= 1 << lane;
        }

        // An acceptable iterate is nearly feasible in both the primal and the dual, so a ray
        // found after one is rounding error rather than a proof of infeasibility.
        let acceptable = progress.best_merit[lane] <= ACCEPTABLE_MULTIPLE;
        *outcome = if finite && merit <= 1.0 {
            Some(LpOutcome::Optimal)
        } else if finite
            && !acceptable
            && rel_primal > tolerances.primal_feasibility
            && dual_size * RAY_TOLERANCE > 1.0 + norm_c.lane(lane)
            && dobj < -RAY_TOLERANCE * dual_size
            && aty_z.lane(lane) < RAY_TOLERANCE * dual_size
        {
            // The duals approach a ray `(y, z)` with `A^T y = z >= 0` and `b.y + k.q < 0`,
            // which shows no primal point is feasible.
            Some(LpOutcome::PrimalInfeasible)
        } else if finite
            && !acceptable
            && rel_dual > tolerances.dual_feasibility
            && primal_size * RAY_TOLERANCE > 1.0 + norm_b.lane(lane)
            && pobj > RAY_TOLERANCE * primal_size
            && ax_w.lane(lane) < RAY_TOLERANCE * primal_size
        {
            // The primal variables approach a ray `(x, w)` with `Ax + w = 0` and `c.x > 0`,
            // along which the objective grows without limit.
            Some(LpOutcome::DualInfeasible)
        } else if !finite || progress.stalled[lane] >= STALL_LIMIT {
            // No more progress can be made; the best iterate is the answer if it is good enough.
            if progress.best_merit[lane] <= ACCEPTABLE_MULTIPLE {
                restore |= 1 << lane;
                Some(LpOutcome::Optimal)
            } else {
                Some(LpOutcome::NumericalError)
            }
        } else {
            None
        };

        if outcome.is_some() {
            stopped |= 1 << lane;
        }
    }

    // Keep the best iterate of each lane, and return to it the lanes that need it.
    if improved != 0 || restore != 0 {
        let improved = T::from_fn(level, |lane| if improved & (1 << lane) != 0 { 1.0 } else { 0.0 });
        let restore = T::from_fn(level, |lane| if restore & (1 << lane) != 0 { 1.0 } else { 0.0 });
        for (best, x) in progress.best_x.iter_mut().zip(vars.x.iter_mut()) {
            *best = improved.select_le(zero, *best, *x);
            *x = restore.select_le(zero, *x, *best);
        }
    }

    if stopped.count_ones() as usize == LANES {
        return outcomes;
    }
    // Zero in the lanes that have stopped.
    let active = T::from_fn(level, |lane| if stopped & (1 << lane) != 0 { 0.0 } else { 1.0 });

    // Factorise the normal matrix.
    {
        let d = &mut work.d[..num_cols];
        let inv_x = &mut work.inv_x[..num_cols];
        let inv_z = &mut work.inv_z[..num_cols];
        for col in 0..num_cols {
            inv_x[col] = one / vars.x[col];
            inv_z[col] = one / vars.z[col];
            d[col] = one / (vars.z[col] * inv_x[col] + T::splat(level, PRIMAL_REGULARISATION));
        }
        let e = &mut work.e[..num_rows];
        let diag = &mut work.diag[..num_rows];
        let inv_su = &mut work.inv_su[..num_rows];
        let inv_sl = &mut work.inv_sl[..num_rows];
        let inv_v = &mut work.inv_v[..num_rows];
        let inv_q = &mut work.inv_q[..num_rows];
        for row in 0..num_rows {
            let has_upper = rows.has_upper[row];
            let has_lower = rows.has_lower[row];
            let has_slack = rows.has_slack[row];

            // Where a bound is absent its distance is replaced by one, so the division is safe.
            inv_su[row] = has_upper / (has_upper * vars.w[row] + (one - has_upper));
            inv_sl[row] = has_lower / (has_lower * vars.t[row] + (one - has_lower));
            inv_v[row] = has_upper / (has_upper * vars.v[row] + (one - has_upper));
            inv_q[row] = has_lower / (has_lower * vars.q[row] + (one - has_lower));
            // `E` is zero for an equality row and for a free row.
            e[row] = has_slack / (vars.v[row] * inv_su[row] + vars.q[row] * inv_sl[row] + (one - has_slack));
            let equality = (one - has_slack) * (one - rows.free[row]);
            diag[row] = e[row]
                + rows.free[row] * T::splat(level, T::FREE_ROW_DIAGONAL)
                + equality * T::splat(level, DUAL_REGULARISATION);
        }
    }
    normal_matrix_cholesky_decomposition(
        a,
        at,
        factor,
        &work.d[..num_cols],
        &work.diag[..num_rows],
        &mut work.gather[..num_rows],
        l_data,
    );

    // The predictor: the affine direction, which aims for complementarity products of zero.
    for col in 0..num_cols {
        work.rxz[col] = -vars.x[col] * vars.z[col];
    }
    for row in 0..num_rows {
        work.rv[row] = -rows.has_upper[row] * vars.w[row] * vars.v[row];
        work.rq[row] = -rows.has_lower[row] * vars.t[row] * vars.q[row];
    }
    let (primal_limit, dual_limit) = solve_direction(a, at, factor, l_data, &rows, &vars, work, &mut affine);
    let alpha_p = step_length(primal_limit, one);
    let alpha_d = step_length(dual_limit, one);

    // The centring parameter is chosen from how far the affine step would reduce the gap.
    let gap_affine = complementarity_after(&rows, &vars, &affine, alpha_p, alpha_d);
    // The gap can underflow to zero in a lane that cannot be solved; avoid dividing by it.
    let ratio = gap_affine / gap.max(T::splat(level, T::MIN_POSITIVE));
    let sigma_mu = (ratio * ratio * ratio).min(one) * mu;

    // The corrector: aims for complementarity products of `sigma mu`, and corrects for the
    // second-order terms the affine direction left out.
    for col in 0..num_cols {
        work.rxz[col] = sigma_mu - vars.x[col] * vars.z[col] - affine.x[col] * affine.z[col];
    }
    for row in 0..num_rows {
        work.rv[row] = rows.has_upper[row] * (sigma_mu - vars.w[row] * vars.v[row] - affine.w[row] * affine.v[row]);
        work.rq[row] = rows.has_lower[row] * (sigma_mu - vars.t[row] * vars.q[row] - affine.t[row] * affine.q[row]);
    }
    let (primal_limit, dual_limit) = solve_direction(a, at, factor, l_data, &rows, &vars, work, &mut delta);
    let eta = T::splat(level, STEP_FRACTION);
    let mut alpha_p = step_length(primal_limit, eta);
    let mut alpha_d = step_length(dual_limit, eta);

    // Mehrotra's correction can point into the boundary when some complementarity products are
    // far below the others, and the step then stalls. Where the step is short, try a more
    // centred direction without the correction, and take whichever goes further.
    let shortest = alpha_p.min(alpha_d);
    let short = (0..LANES).any(|lane| stopped & (1 << lane) == 0 && shortest.lane(lane) < SHORT_STEP);
    if short {
        let centring = (sigma_mu / mu).max(T::splat(level, SAFE_CENTRING)) * mu;
        for col in 0..num_cols {
            work.rxz[col] = centring - vars.x[col] * vars.z[col];
        }
        for row in 0..num_rows {
            work.rv[row] = rows.has_upper[row] * (centring - vars.w[row] * vars.v[row]);
            work.rq[row] = rows.has_lower[row] * (centring - vars.t[row] * vars.q[row]);
        }
        // The affine direction is no longer needed, so its buffers hold the new direction.
        let (primal_limit, dual_limit) = solve_direction(a, at, factor, l_data, &rows, &vars, work, &mut affine);
        let safe_p = step_length(primal_limit, eta);
        let safe_d = step_length(dual_limit, eta);
        // One where the lane's own step was short and the centred direction goes further, so
        // that each lane takes the same step as it would if solved on its own.
        let use_safe = T::from_fn(level, |lane| {
            let shortest = shortest.lane(lane);
            let safe = safe_p.lane(lane).min(safe_d.lane(lane));
            if shortest < SHORT_STEP && safe > shortest {
                1.0
            } else {
                0.0
            }
        });
        let pick = |corrected: &mut [T], safe: &[T]| {
            for (corrected, &safe) in corrected.iter_mut().zip(safe) {
                *corrected = use_safe.select_le(zero, *corrected, safe);
            }
        };
        pick(delta.x, affine.x);
        pick(delta.z, affine.z);
        pick(delta.y, affine.y);
        pick(delta.w, affine.w);
        pick(delta.t, affine.t);
        pick(delta.v, affine.v);
        pick(delta.q, affine.q);
        alpha_p = use_safe.select_le(zero, alpha_p, safe_p);
        alpha_d = use_safe.select_le(zero, alpha_d, safe_d);
    }

    // Separate primal and dual steps usually go further, but they move off the linearisation the
    // direction was found from, and can increase the gap. That happens when the duals are not
    // unique, as with two rows on the same flow: one dual step then moves the duals a long way
    // along the directions that leave the dual residual unchanged. Where separate steps would
    // increase the gap, both take the shorter step instead.
    let gap_after = complementarity_after(&rows, &vars, &delta, alpha_p, alpha_d);
    let common = alpha_p.min(alpha_d);
    let increases = T::from_fn(level, |lane| {
        if gap_after.lane(lane) > gap.lane(lane) {
            1.0
        } else {
            0.0
        }
    });
    let alpha_p = increases.select_le(zero, alpha_p, common);
    let alpha_d = increases.select_le(zero, alpha_d, common);

    if stopped != 0 {
        // A lane that has stopped takes no step. Its direction may not be finite, so a step of
        // zero length is not enough on its own: zero times infinity is NaN.
        let alpha_p = active.select_le(zero, zero, alpha_p);
        let alpha_d = active.select_le(zero, zero, alpha_d);
        for values in [
            &mut *delta.x,
            &mut *delta.z,
            &mut *delta.y,
            &mut *delta.w,
            &mut *delta.t,
            &mut *delta.v,
            &mut *delta.q,
        ] {
            for value in values.iter_mut() {
                *value = active.select_le(zero, zero, *value);
            }
        }
        take_step(&rows, &mut vars, &delta, alpha_p, alpha_d);
    } else {
        take_step(&rows, &mut vars, &delta, alpha_p, alpha_d);
    }

    outcomes
}

/// The sum of the complementarity products after a primal step of `alpha_p` and a dual step of
/// `alpha_d` along `dir`.
#[inline(always)]
fn complementarity_after<T: Lanes>(rows: &Rows<T>, vars: &Vars<T>, dir: &Vars<T>, alpha_p: T, alpha_d: T) -> T {
    let level = rows.level;
    let mut gap = T::splat(level, 0.0);
    for col in 0..vars.x.len() {
        gap += (vars.x[col] + alpha_p * dir.x[col]) * (vars.z[col] + alpha_d * dir.z[col]);
    }
    for row in 0..vars.w.len() {
        let s_u = vars.w[row] + alpha_p * dir.w[row];
        let s_l = vars.t[row] + alpha_p * dir.t[row];
        gap += rows.has_upper[row] * s_u * (vars.v[row] + alpha_d * dir.v[row])
            + rows.has_lower[row] * s_l * (vars.q[row] + alpha_d * dir.q[row]);
    }
    gap
}

/// The length of a step that goes `fraction` of the way to the boundary, or the whole step if
/// that is shorter, given the reciprocal `limit` of the step that reaches the boundary.
///
/// This is `min(1, fraction / limit)`, written so that a limit of zero, or of negative zero,
/// gives one rather than dividing by zero.
#[inline(always)]
fn step_length<T: Lanes>(limit: T, fraction: T) -> T {
    fraction / limit.max(fraction)
}

/// Move the primal variables `alpha_p` and the dual variables `alpha_d` along `delta`.
#[inline(always)]
fn take_step<T: Lanes>(rows: &Rows<T>, vars: &mut Vars<T>, delta: &Vars<T>, alpha_p: T, alpha_d: T) {
    let level = rows.level;
    let one = T::splat(level, 1.0);
    for col in 0..vars.x.len() {
        vars.x[col] += alpha_p * delta.x[col];
        vars.z[col] += alpha_d * delta.z[col];
    }
    for row in 0..vars.w.len() {
        vars.w[row] += alpha_p * delta.w[row];
        vars.t[row] += alpha_p * delta.t[row];
        vars.v[row] += alpha_d * delta.v[row];
        vars.q[row] += alpha_d * delta.q[row];
        // The dual of a row with a slack is `v - q`; an equality row's dual is free.
        let has_slack = rows.has_slack[row];
        vars.y[row] =
            has_slack * (vars.v[row] - vars.q[row]) + (one - has_slack) * (vars.y[row] + alpha_d * delta.y[row]);
    }
}

/// Set the starting point of the path for the given rows and objective.
///
/// Every variable that must be positive starts at the same value in each lane: the geometric
/// mean of `1 + || b ||` and `1 + || c ||`, in the infinity norm. This puts the start near the
/// scale of both the primal and the dual solutions, and keeps the complementarity products
/// balanced.
#[inline(always)]
pub fn normal_eqn_init<T: Lanes>(rows: &RowData<T>, c: &[T], path: &mut PathData<T>) {
    let level = rows.level;
    let zero = T::splat(level, 0.0);
    let one = T::splat(level, 1.0);

    let norm_b = rows.b.iter().fold(zero, |norm, b| norm.max(b.abs()));
    let norm_c = c.iter().fold(zero, |norm, c| norm.max(c.abs()));
    let initial = ((one + norm_b) * (one + norm_c)).sqrt();

    path.x.fill(initial);
    path.z.fill(initial);

    for row in 0..rows.b.len() {
        let has_upper = rows.has_upper[row];
        let has_lower = rows.has_lower[row];
        let ranged = has_upper * has_lower;
        let has_slack = rows.has_slack[row];

        // The slack starts inside its bounds: at the initial value from the bound it has, or
        // midway where a row with both bounds is narrower than that.
        let from_upper = ranged * initial.min(rows.range[row] * T::splat(level, 0.5)) + (one - ranged) * initial;
        path.w[row] = has_upper * from_upper - (one - has_upper) * has_lower * initial;
        path.t[row] = has_lower * (rows.range[row] - path.w[row]);

        path.v[row] = has_upper * initial;
        path.q[row] = has_lower * initial;
        // The dual of an equality row starts at the initial value, and of a free row at zero.
        path.y[row] = has_slack * (path.v[row] - path.q[row]) + (one - has_slack) * (one - rows.free[row]) * initial;
    }
}
