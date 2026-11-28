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
//! - from the lower bound of the row, `s_l = k - w`, with dual `q >= 0`, where `k = u - l` if
//!   the row has both bounds and `k = 0` if it has only a lower bound.
//!
//! The dual of the row itself is `y = v - q`. A row with `l = u` has no slack and a free `y`.
//! A row with neither bound is left out of the program: its `y` is held at zero.
//!
//! Every row can be of a different kind in each lane. The kinds are told apart by indicator
//! values of zero or one (see [`RowData`]) so that the arithmetic is the same for every lane.
//!
//! Each step solves the normal equations `(A (X/Z) A^T + E) dy = rhs` by sparse Cholesky
//! factorisation, where `E` is diagonal with `1 / (v/s_u + q/s_l)` for a row with a slack and
//! zero for an equality row. The other directions follow from `dy`.
use crate::Tolerances;
use crate::common::{Matrix, dot_product, matrix_vector_product, vector_norm};
use crate::lanes::Lanes;
use ipm_common::SparseNormalCholeskyIndices;

/// A bound at least this large in magnitude is treated as no bound at all.
pub const INFINITE_BOUND: f64 = 1e20;

/// The value every positive variable starts from.
const INITIAL_VALUE: f64 = 1000.0;

/// The value given to a pivot of the Cholesky factorisation that is exactly zero. It is large
/// enough to hold that row's `dy` at zero for the step and to leave the other rows undisturbed.
const SKIPPED_PIVOT: f64 = 1e128;

/// The diagonal of the normal matrix for a row with neither bound. It is large enough to hold
/// the row's `dy` at zero and to leave the other rows undisturbed.
const FREE_ROW_DIAGONAL: f64 = 1e100;

pub struct ANormIndices {
    indptr: Vec<usize>,
    indptr_i: Vec<usize>,
    indptr_j: Vec<usize>,
    indices: Vec<usize>,
}

impl ANormIndices {
    pub fn from_indices(indices: &SparseNormalCholeskyIndices) -> Self {
        Self {
            indptr: indices.anorm_indptr.iter().map(|&i| i as usize).collect(),
            indptr_i: indices.anorm_indptr_i.iter().map(|&i| i as usize).collect(),
            indptr_j: indices.anorm_indptr_j.iter().map(|&i| i as usize).collect(),
            indices: indices.anorm_indices.iter().map(|&i| i as usize).collect(),
        }
    }
}

pub struct LDecompositionIndices {
    indptr: Vec<usize>,
    indptr_i: Vec<usize>,
    indptr_j: Vec<usize>,
}

impl LDecompositionIndices {
    pub fn from_indices(indices: &SparseNormalCholeskyIndices) -> Self {
        Self {
            indptr: indices.ldecomp_indptr.iter().map(|&i| i as usize).collect(),
            indptr_i: indices.ldecomp_indptr_i.iter().map(|&i| i as usize).collect(),
            indptr_j: indices.ldecomp_indptr_j.iter().map(|&i| i as usize).collect(),
        }
    }
}

pub struct LIndices {
    indptr: Vec<usize>,
    diag_indptr: Vec<usize>,
    indices: Vec<usize>,
}

impl LIndices {
    pub fn from_indices(indices: &SparseNormalCholeskyIndices) -> Self {
        Self {
            indptr: indices.lindptr.iter().map(|&i| i as usize).collect(),
            diag_indptr: indices.ldiag_indptr.iter().map(|&i| i as usize).collect(),
            indices: indices.lindices.iter().map(|&i| i as usize).collect(),
        }
    }
}

pub struct LTIndices {
    indptr: Vec<usize>,
    indices: Vec<usize>,
    map: Vec<usize>,
}

impl LTIndices {
    pub fn from_indices(indices: &SparseNormalCholeskyIndices) -> Self {
        Self {
            indptr: indices.ltindptr.iter().map(|&i| i as usize).collect(),
            indices: indices.ltindices.iter().map(|&i| i as usize).collect(),
            map: indices.ltmap.iter().map(|&i| i as usize).collect(),
        }
    }
}

/// The kind of each row in each lane, for one solve.
///
/// The indicators are one where they apply and zero where they do not.
pub struct RowData<T> {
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
    pub fn new(num_rows: usize) -> Self {
        Self {
            b: vec![T::splat(0.0); num_rows],
            has_upper: vec![T::splat(0.0); num_rows],
            has_lower: vec![T::splat(0.0); num_rows],
            has_slack: vec![T::splat(0.0); num_rows],
            range: vec![T::splat(0.0); num_rows],
            free: vec![T::splat(0.0); num_rows],
            num_pairs: T::splat(0.0),
        }
    }

    /// Classify every row from its bounds.
    ///
    /// A row whose lower bound is not below its upper bound is an equality at the upper bound.
    pub fn set_bounds(&mut self, lower: &[T], upper: &[T], num_cols: usize) {
        const MAX_LANES: usize = 8;
        assert!(T::LANES <= MAX_LANES);
        let mut num_pairs = [num_cols as f64; MAX_LANES];

        for row in 0..self.b.len() {
            let (lower, upper) = (lower[row], upper[row]);

            let mut kinds = [RowKind::Free; MAX_LANES];
            for (lane, kind) in kinds.iter_mut().enumerate().take(T::LANES) {
                *kind = RowKind::from_bounds(lower.lane(lane), upper.lane(lane));
                num_pairs[lane] += kind.num_bounds();
            }
            let indicator = |is: fn(RowKind) -> bool| T::from_fn(|lane| if is(kinds[lane]) { 1.0 } else { 0.0 });

            self.b[row] = T::from_fn(|lane| match kinds[lane] {
                RowKind::Free => 0.0,
                RowKind::Lower => lower.lane(lane),
                RowKind::Upper | RowKind::Ranged | RowKind::Equality => upper.lane(lane),
            });
            self.range[row] = T::from_fn(|lane| match kinds[lane] {
                RowKind::Ranged => upper.lane(lane) - lower.lane(lane),
                _ => 0.0,
            });
            self.has_upper[row] = indicator(|kind| matches!(kind, RowKind::Upper | RowKind::Ranged));
            self.has_lower[row] = indicator(|kind| matches!(kind, RowKind::Lower | RowKind::Ranged));
            self.has_slack[row] = indicator(|kind| !matches!(kind, RowKind::Equality | RowKind::Free));
            self.free[row] = indicator(|kind| matches!(kind, RowKind::Free));
        }

        self.num_pairs = T::from_fn(|lane| num_pairs[lane]);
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
    /// The duals of the rows' upper bounds.
    pub v: Vec<T>,
    /// The duals of the rows' lower bounds.
    pub q: Vec<T>,
}

impl<T: Lanes> PathData<T> {
    pub fn new(num_rows: usize, num_cols: usize) -> Self {
        Self {
            x: vec![T::splat(0.0); num_cols],
            z: vec![T::splat(0.0); num_cols],
            y: vec![T::splat(0.0); num_rows],
            w: vec![T::splat(0.0); num_rows],
            v: vec![T::splat(0.0); num_rows],
            q: vec![T::splat(0.0); num_rows],
        }
    }
}

/// Buffers used within a step.
pub struct WorkData<T> {
    /// A work array the size of `x`.
    tmp: Vec<T>,
    /// The right-hand side of the normal equations.
    pub rhs: Vec<T>,
    /// The diagonal term `E` of the normal matrix, without the term for free rows.
    e: Vec<T>,
    /// The diagonal added to the normal matrix: `E`, or a large value for a free row.
    pub diag: Vec<T>,
    /// `mu (1/s_u - 1/s_l) - y` for each row.
    beta: Vec<T>,
    /// `1/s_u` where the row has an upper bound, otherwise zero.
    inv_su: Vec<T>,
    /// `1/s_l` where the row has a lower bound, otherwise zero.
    inv_sl: Vec<T>,
}

impl<T: Lanes> WorkData<T> {
    pub fn new(num_rows: usize, num_cols: usize) -> Self {
        Self {
            tmp: vec![T::splat(0.0); num_cols],
            rhs: vec![T::splat(0.0); num_rows],
            e: vec![T::splat(0.0); num_rows],
            diag: vec![T::splat(0.0); num_rows],
            beta: vec![T::splat(0.0); num_rows],
            inv_su: vec![T::splat(0.0); num_rows],
            inv_sl: vec![T::splat(0.0); num_rows],
        }
    }
}

/// Compute the Cholesky decomposition of the normal matrix `A (X/Z) A^T + diag`.
///
/// The normal matrix becomes singular to working precision when a row comes to depend on the
/// rows before it. This is usual near a solution where two rows limit the same flow. The pivot
/// of such a row is all rounding error, and can be exactly zero. A zero pivot is replaced by a
/// very large value, which leaves that row's `dy` at zero for this step; without this the
/// division by the pivot would fill the step with infinities.
///
/// A pivot that is small or negative for the same reason is still used, by its magnitude.
/// Skipping those rows as well was tried and stops some programs converging.
#[allow(clippy::too_many_arguments)]
pub fn normal_matrix_cholesky_decomposition<T: Lanes>(
    a: &Matrix<T>,
    a_norm_ptr: &ANormIndices,
    l_decomp_ptr: &LDecompositionIndices,
    x: &[T],
    z: &[T],
    diag: &[T],
    l_ptr: &LIndices,
    l_data: &mut [T],
) {
    let mut l_entry = 0;
    for row in 0..a.size {
        let row_ind_start = l_ptr.indptr[row];
        let row_ind_end = l_ptr.indptr[row + 1];

        // Iterate the columns of L
        for row_ind in row_ind_start..row_ind_end {
            let col = l_ptr.indices[row_ind];

            // Compute the normal equation element AAT[i, j]
            let mut val = if row == col { diag[row] } else { T::splat(0.0) };

            let ind_start = a_norm_ptr.indptr[l_entry];
            let ind_end = a_norm_ptr.indptr[l_entry + 1];

            for ind in ind_start..ind_end {
                let xind = a_norm_ptr.indices[ind];
                val += a.data[a_norm_ptr.indptr_i[ind]] * a.data[a_norm_ptr.indptr_j[ind]] * x[xind] / z[xind];
            }
            // Now remove the previous L entries
            let ind_start = l_decomp_ptr.indptr[l_entry];
            let ind_end = l_decomp_ptr.indptr[l_entry + 1];

            for ind in ind_start..ind_end {
                val -= l_data[l_decomp_ptr.indptr_i[ind]] * l_data[l_decomp_ptr.indptr_j[ind]];
            }

            if row == col {
                let magnitude = val.abs();
                val = magnitude
                    .select_le(T::splat(0.0), T::splat(SKIPPED_PIVOT), magnitude)
                    .sqrt();
            } else {
                val = val / l_data[l_ptr.diag_indptr[col]];
            }
            l_data[l_entry] = val;
            l_entry += 1;
        }
    }
}

///  Solve a system Ax = b for x given the decomposition of A as L.
///
/// L is a lower triangular matrix. Entries are stored such that the lth
/// entry of L is the i(i + 1)/2 + j entry in dense i, j  coordinates.
///
pub fn cholesky_solve<T: Lanes>(
    a_size: usize,
    l_ptr: &LIndices,
    lt_ptr: &LTIndices,
    l_data: &[T],
    b: &[T],
    x: &mut [T],
) {
    // Forward substitution
    for i in 0..a_size {
        x[i] = b[i];

        let mut jk = l_ptr.indptr[i];
        let mut j = l_ptr.indices[jk];

        while j < i {
            let xj = x[j];
            x[i] -= xj * l_data[jk];
            jk += 1;
            j = l_ptr.indices[jk];
        }
        // jk should now point to the (i, i) entry.
        x[i] = x[i] / l_data[jk];
    }

    // Backward substitution
    for i in (0..a_size).rev() {
        let mut jk = lt_ptr.indptr[i] + 1;
        let jkk = lt_ptr.indptr[i + 1];

        while jk < jkk {
            let j = lt_ptr.indices[jk];
            let xj = x[j];
            x[i] -= xj * l_data[lt_ptr.map[jk]];
            jk += 1;
        }

        jk = l_ptr.indptr[i + 1] - 1;
        x[i] = x[i] / l_data[jk];
    }
}

/// The indices of the sparse Cholesky factor of the normal matrix.
pub struct FactorIndices {
    pub a_norm: ANormIndices,
    pub l_decomp: LDecompositionIndices,
    pub l: LIndices,
    pub lt: LTIndices,
}

impl FactorIndices {
    pub fn from_indices(indices: &SparseNormalCholeskyIndices) -> Self {
        Self {
            a_norm: ANormIndices::from_indices(indices),
            l_decomp: LDecompositionIndices::from_indices(indices),
            l: LIndices::from_indices(indices),
            lt: LTIndices::from_indices(indices),
        }
    }
}

/// Perform a single step of the path-following algorithm.
///
/// Returns a bit for each lane, set where that lane's program has converged. A converged lane
/// takes no step.
#[allow(clippy::too_many_arguments)]
pub fn normal_eqn_step<T: Lanes>(
    a: &Matrix<T>,  // Sparse A matrix
    at: &Matrix<T>, // Sparse transpose of A matrix
    factor: &FactorIndices,
    l_data: &mut [T],
    rows: &RowData<T>,
    path: &mut PathData<T>,
    delta_path: &mut PathData<T>,
    work: &mut WorkData<T>,
    c: &[T],
    delta: T,
    tolerances: &Tolerances,
) -> u32 {
    let zero = T::splat(0.0);
    let one = T::splat(1.0);
    let num_rows = a.size;
    let num_cols = at.size;

    // Everything is borrowed as a slice of exactly the length it is indexed over. A slice's
    // length is then known not to change, which lets the bounds checks be removed from the
    // loops below; through the `Vec`s it would be read again after every write.
    let x = &mut path.x[..num_cols];
    let z = &mut path.z[..num_cols];
    let y = &mut path.y[..num_rows];
    let w = &mut path.w[..num_rows];
    let v = &mut path.v[..num_rows];
    let q = &mut path.q[..num_rows];
    let dx = &mut delta_path.x[..num_cols];
    let dz = &mut delta_path.z[..num_cols];
    let dy = &mut delta_path.y[..num_rows];
    let dw = &mut delta_path.w[..num_rows];
    let dv = &mut delta_path.v[..num_rows];
    let dq = &mut delta_path.q[..num_rows];
    let c = &c[..num_cols];

    let b = &rows.b[..num_rows];
    let row_has_upper = &rows.has_upper[..num_rows];
    let row_has_lower = &rows.has_lower[..num_rows];
    let row_has_slack = &rows.has_slack[..num_rows];
    let row_range = &rows.range[..num_rows];
    let row_free = &rows.free[..num_rows];

    let tmp = &mut work.tmp[..num_cols];
    let rhs = &mut work.rhs[..num_rows];
    let work_e = &mut work.e[..num_rows];
    let work_diag = &mut work.diag[..num_rows];
    let work_beta = &mut work.beta[..num_rows];
    let work_inv_su = &mut work.inv_su[..num_rows];
    let work_inv_sl = &mut work.inv_sl[..num_rows];

    // Primal feasibility: || b - Ax - w || / (1 + || x ||), over the rows that are not free.
    // The residual of each row is kept in `rhs` for use below.
    let mut normr = zero;
    for row in 0..num_rows {
        let residual = (b[row] - a.row_dot(row, x) - w[row]) * (one - row_free[row]);
        rhs[row] = residual;
        normr += residual * residual;
    }
    let normx = vector_norm(x);
    let normr = normr.sqrt() / (one + normx);

    // Dual feasibility: || c - A^T y + z || / (1 + || y ||). `tmp` is left holding `A^T y`.
    matrix_vector_product(at, y, tmp);
    let mut norms = zero;
    for col in 0..num_cols {
        let residual = z[col] + c[col] - tmp[col];
        norms += residual * residual;
    }
    let normy = vector_norm(y);
    let norms = norms.sqrt() / (one + normy);

    // Optimality: the sum of the complementarity products.
    let mut gamma = dot_product(z, x);
    for row in 0..num_rows {
        gamma += row_has_upper[row] * w[row] * v[row] + row_has_lower[row] * (row_range[row] - w[row]) * q[row];
    }

    let mu = delta * gamma / rows.num_pairs;
    // update relative tolerance
    let gamma = gamma / (one + normx + normy);

    let mut converged = 0u32;
    for lane in 0..T::LANES {
        let g = gamma.lane(lane);
        if g.is_nan() {
            panic!("NaN encountered during IPM solve!")
        }
        if normr.lane(lane) < tolerances.primal_feasibility
            && norms.lane(lane) < tolerances.dual_feasibility
            && g < tolerances.optimality
        {
            converged |= 1 << lane;
        }
    }

    if converged.count_ones() as usize == T::LANES {
        // Feasible and optimal; no further work!
        return converged;
    }

    // Solve the normal equations
    //   1. Calculate the right-hand side:
    //        A (X/Z) (c - A^T y + mu/x) + E (mu (1/s_u - 1/s_l) - y) - (b - Ax - w)
    for col in 0..num_cols {
        tmp[col] = x[col] * (c[col] - tmp[col] + mu / x[col]) / z[col];
    }
    for row in 0..num_rows {
        let has_upper = row_has_upper[row];
        let has_lower = row_has_lower[row];
        let free = row_free[row];

        // Where a bound is absent its distance is replaced by one, so the division is safe.
        let inv_su = has_upper / (has_upper * w[row] + (one - has_upper));
        let inv_sl = has_lower / (has_lower * (row_range[row] - w[row]) + (one - has_lower));

        // `E` is zero for an equality row and for a free row.
        let has_slack = row_has_slack[row];
        let e = has_slack / (v[row] * inv_su + q[row] * inv_sl + (one - has_slack));
        let beta = mu * (inv_su - inv_sl) - y[row];

        work_inv_su[row] = inv_su;
        work_inv_sl[row] = inv_sl;
        work_e[row] = e;
        work_beta[row] = beta;
        work_diag[row] = e + free * T::splat(FREE_ROW_DIAGONAL);
        rhs[row] = (a.row_dot(row, tmp) + e * beta - rhs[row]) * (one - free);
    }

    //   2. Compute decomposition of normal matrix
    normal_matrix_cholesky_decomposition(a, &factor.a_norm, &factor.l_decomp, x, z, work_diag, &factor.l, l_data);

    //   3. Solve system directly
    cholesky_solve(num_rows, &factor.l, &factor.lt, l_data, rhs, dy);

    // The largest step is limited by the variable that would first reach zero.
    let mut theta = zero;

    // Calculate dx and dz
    //     dx = (c - AT.dot(y) - AT.dot(dy) + mu/x)*x/z
    //     dz = (mu - z*dx)/x - z
    for row in 0..num_rows {
        dy[row] = dy[row] * (one - row_free[row]);
    }
    for col in 0..num_cols {
        let mut aty = zero;
        let mut atdy = zero;
        for index in at.indptr[col]..at.indptr[col + 1] {
            let row = at.indices[index];
            aty += at.data[index] * y[row];
            atdy += at.data[index] * dy[row];
        }

        dx[col] = (c[col] - aty - atdy + mu / x[col]) * x[col] / z[col];
        dz[col] = (mu - z[col] * dx[col]) / x[col] - z[col];

        theta = theta.max(-dx[col] / x[col]).max(-dz[col] / z[col]);
    }

    // Calculate dw, dv and dq
    //     dw = E (beta - dy)
    //     dv = mu/s_u - v - v dw/s_u
    //     dq = mu/s_l - q + q dw/s_l
    for row in 0..num_rows {
        let has_upper = row_has_upper[row];
        let has_lower = row_has_lower[row];
        let inv_su = work_inv_su[row];
        let inv_sl = work_inv_sl[row];

        dw[row] = work_e[row] * (work_beta[row] - dy[row]);
        dv[row] = mu * inv_su - v[row] - v[row] * dw[row] * inv_su;
        dq[row] = mu * inv_sl - q[row] + q[row] * dw[row] * inv_sl;

        theta = theta
            .max(-dw[row] * inv_su)
            .max(dw[row] * inv_sl)
            .max(-dv[row] * has_upper / (v[row] + (one - has_upper)))
            .max(-dq[row] * has_lower / (q[row] + (one - has_lower)));
    }

    let theta = (T::splat(0.9995) / theta).min(one);
    // Take no step in lanes that have converged.
    let theta = T::from_fn(|lane| {
        if converged & (1 << lane) != 0 {
            0.0
        } else {
            theta.lane(lane)
        }
    });

    for col in 0..num_cols {
        x[col] += theta * dx[col];
        z[col] += theta * dz[col];
    }
    for row in 0..num_rows {
        w[row] += theta * dw[row];
        v[row] += theta * dv[row];
        q[row] += theta * dq[row];
        // The dual of a row with a slack is `v - q`; an equality row's dual is free.
        let has_slack = row_has_slack[row];
        y[row] = has_slack * (v[row] - q[row]) + (one - has_slack) * (y[row] + theta * dy[row]);
    }

    converged
}

/// Set the starting point of the path for the given rows.
pub fn normal_eqn_init<T: Lanes>(rows: &RowData<T>, path: &mut PathData<T>) {
    let one = T::splat(1.0);
    let initial = T::splat(INITIAL_VALUE);

    path.x.fill(initial);
    path.z.fill(initial);

    for row in 0..rows.b.len() {
        let has_upper = rows.has_upper[row];
        let has_lower = rows.has_lower[row];
        let ranged = has_upper * has_lower;
        let has_slack = rows.has_slack[row];

        // The slack starts inside its bounds: at the initial value from the bound it has, or
        // midway where a row with both bounds is narrower than that.
        let from_upper = ranged * initial.min(rows.range[row] * T::splat(0.5)) + (one - ranged) * initial;
        path.w[row] = has_upper * from_upper - (one - has_upper) * has_lower * initial;

        path.v[row] = has_upper * initial;
        path.q[row] = has_lower * initial;
        // The dual of an equality row starts at the initial value, and of a free row at zero.
        path.y[row] = has_slack * (path.v[row] - path.q[row]) + (one - has_slack) * (one - rows.free[row]) * initial;
    }
}
