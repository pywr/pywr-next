/* A primal-dual predictor-corrector interior point method for linear programs with ranged rows.
 *
 * This is a port of the SIMD kernel in the `ipm-simd` crate, where the method is described; the
 * functions here follow those in `path_following_direct.rs` one for one. Each work item solves
 * one program:
 *
 *     maximise c.x  subject to  l <= Ax <= u,  x >= 0
 *
 * Every vector of a program is interleaved with the same vector of the other programs: entry `i`
 * of program `gid` is at `i * G + gid`, where `G` is the number of programs. The vectors of each
 * size are packed together into one buffer, `cols` or `rows`, and named by the indices below.
 *
 * The source is preceded by definitions of `REAL` and its limits; see `lib.rs`.
 */

// The vectors with one entry for each column.
#define X 0
#define Z 1
#define AFFINE_COLS 2   // dx and dz of the affine direction
#define DELTA_COLS 4    // dx and dz of the corrected direction
#define D 6
#define INV_X 7
#define INV_Z 8
#define GV 9
#define RXZ 10
#define RD 11
#define TMP 12
#define BEST_X 13
#define NUM_COL_VECTORS 14

// The vectors with one entry for each row.
#define Y 0
#define W 1
#define T 2
#define V 3
#define Q 4
#define AFFINE_ROWS 5   // dy, dw, dt, dv and dq of the affine direction
#define DELTA_ROWS 10   // dy, dw, dt, dv and dq of the corrected direction
#define RP 15
#define RT 16
#define RHS 17
#define E 18
#define DIAG 19
#define H 20
#define INV_SU 21
#define INV_SL 22
#define INV_V 23
#define INV_Q 24
#define RV 25
#define RQ 26
#define GATHER 27
#define B 28
#define HAS_UPPER 29
#define HAS_LOWER 30
#define HAS_SLACK 31
#define RANGE 32
#define FREE 33
#define NUM_ROW_VECTORS 34

// The scalars of each program.
#define NUM_PAIRS 0
#define BEST_MERIT 1
#define BEST_GAP 2
#define NUM_LP_REALS 3

#define STATUS 0
#define STALLED 1
#define ITERATIONS 2
#define NUM_LP_UINTS 3

// How the solve of a program ended; zero while it is running.
#define RUNNING 0
#define OPTIMAL 1
#define ITERATION_LIMIT 2
#define PRIMAL_INFEASIBLE 3
#define DUAL_INFEASIBLE 4
#define NUMERICAL_ERROR 5

// The settings of the method; see `path_following_direct.rs`.
#define INFINITE_BOUND 1e20
#define STEP_FRACTION 0.995
#define PRIMAL_REGULARISATION 1e-10
#define DUAL_REGULARISATION 1e-8
#define RAY_TOLERANCE 1e-6
#define SHORT_STEP 0.1
#define SAFE_CENTRING 0.5
#define ACCEPTABLE_MULTIPLE 1e3
#define PROGRESS_FRACTION 0.9
#define STALL_LIMIT 5

#define COL(v, i) cols[((size_t)(v) * ncols + (i)) * G + gid]
#define ROW(v, i) rows[((size_t)(v) * nrows + (i)) * G + gid]
#define CV(i) c[(size_t)(i) * G + gid]
#define AD(index) adata[(size_t)(index) * G + gid]
#define ATD(position) adata[(size_t)at_source[position] * G + gid]
#define LD(position) ldata[(size_t)(position) * G + gid]
#define LP_REAL(v) lp_reals[(size_t)(v) * G + gid]
#define LP_UINT(v) lp_uints[(size_t)(v) * G + gid]

// What every function needs: the structure, shared by all programs, and the data of this one.
#define CONTEXT_PARAMS \
    __global const uint* restrict a_indptr, __global const uint* restrict a_indices, \
    __global const uint* restrict at_indptr, __global const uint* restrict at_indices, \
    __global const uint* restrict at_source, \
    __global const uint* restrict l_row_offsets, __global const uint* restrict l_row_cols, \
    __global const uint* restrict l_row_to_col, __global const uint* restrict l_col_offsets, \
    __global const uint* restrict l_col_rows, \
    __global const REAL* restrict adata, __global REAL* restrict ldata, \
    __global REAL* restrict cols, __global REAL* restrict rows, __global const REAL* restrict c, \
    uint nrows, uint ncols, uint G, uint gid
#define CONTEXT \
    a_indptr, a_indices, at_indptr, at_indices, at_source, l_row_offsets, l_row_cols, \
    l_row_to_col, l_col_offsets, l_col_rows, adata, ldata, cols, rows, c, nrows, ncols, G, gid
// The same as the kernels' first arguments, which find the program and their number themselves.
#define CONTEXT_PARAMS_KERNEL \
    __global const uint* restrict a_indptr, __global const uint* restrict a_indices, \
    __global const uint* restrict at_indptr, __global const uint* restrict at_indices, \
    __global const uint* restrict at_source, \
    __global const uint* restrict l_row_offsets, __global const uint* restrict l_row_cols, \
    __global const uint* restrict l_row_to_col, __global const uint* restrict l_col_offsets, \
    __global const uint* restrict l_col_rows, \
    __global const REAL* restrict adata, __global REAL* restrict ldata, \
    __global REAL* restrict cols, __global REAL* restrict rows, __global const REAL* restrict c, \
    uint nrows, uint ncols

/* The product of row `row` of `A` with the column vector `v`. */
REAL a_row_dot(CONTEXT_PARAMS, uint row, uint v) {
    REAL val = 0.0;
    for (uint index = a_indptr[row]; index < a_indptr[row + 1]; index++) {
        val += AD(index) * COL(v, a_indices[index]);
    }
    return val;
}

/* The product of column `col` of `A` with the row vector `v`. */
REAL at_row_dot(CONTEXT_PARAMS, uint col, uint v) {
    REAL val = 0.0;
    for (uint position = at_indptr[col]; position < at_indptr[col + 1]; position++) {
        val += ATD(position) * ROW(v, at_indices[position]);
    }
    return val;
}

/* The Cholesky factor `L` of `A D A^T + diag`, by columns, by the up-looking method. */
void factorise(CONTEXT_PARAMS) {
    for (uint k = 0; k < nrows; k++) {
        // Gather row `k` of `A D A^T`, up to the diagonal.
        for (uint index = a_indptr[k]; index < a_indptr[k + 1]; index++) {
            uint col = a_indices[index];
            REAL scaled = AD(index) * COL(D, col);
            for (uint position = at_indptr[col]; position < at_indptr[col + 1]; position++) {
                uint j = at_indices[position];
                if (j > k) {
                    break;
                }
                ROW(GATHER, j) += scaled * ATD(position);
            }
        }
        REAL pivot = ROW(GATHER, k) + ROW(DIAG, k);
        ROW(GATHER, k) = 0.0;

        for (uint entry = l_row_offsets[k]; entry < l_row_offsets[k + 1] - 1; entry++) {
            uint j = l_row_cols[entry];
            uint position = l_row_to_col[entry];
            uint column_start = l_col_offsets[j];

            REAL value = ROW(GATHER, j) / LD(column_start);
            ROW(GATHER, j) = 0.0;
            for (uint p = column_start + 1; p < position; p++) {
                ROW(GATHER, l_col_rows[p]) -= LD(p) * value;
            }
            LD(position) = value;
            pivot -= value * value;
        }

        // A pivot lost to rounding error is replaced by a very large one.
        REAL magnitude = fabs(pivot);
        LD(l_col_offsets[k]) = sqrt(magnitude <= 0.0 ? SKIPPED_PIVOT : magnitude);
    }
}

/* Solve `L L^T x = b` for the row vector `x`, given the row vector `b`. */
void cholesky_solve(CONTEXT_PARAMS, uint b, uint x) {
    for (uint j = 0; j < nrows; j++) {
        ROW(x, j) = ROW(b, j);
    }
    for (uint j = 0; j < nrows; j++) {
        uint start = l_col_offsets[j];
        REAL xj = ROW(x, j) / LD(start);
        ROW(x, j) = xj;
        for (uint p = start + 1; p < l_col_offsets[j + 1]; p++) {
            ROW(x, l_col_rows[p]) -= LD(p) * xj;
        }
    }
    for (uint jj = nrows; jj > 0; jj--) {
        uint j = jj - 1;
        uint start = l_col_offsets[j];
        REAL xj = ROW(x, j);
        for (uint p = start + 1; p < l_col_offsets[j + 1]; p++) {
            xj -= LD(p) * ROW(x, l_col_rows[p]);
        }
        ROW(x, j) = xj / LD(start);
    }
}

/* Solve for the direction whose column vectors start at `dc` and row vectors at `dr`, given the
 * targets of the complementarity products in RXZ, RV and RQ. Sets the reciprocals of the longest
 * safe primal and dual steps along it.
 */
void solve_direction(CONTEXT_PARAMS, uint dc, uint dr, REAL* primal_limit, REAL* dual_limit) {
    for (uint col = 0; col < ncols; col++) {
        REAL g = COL(RD, col) + COL(RXZ, col) * COL(INV_X, col);
        COL(GV, col) = g;
        COL(TMP, col) = COL(D, col) * g;
    }
    for (uint row = 0; row < nrows; row++) {
        REAL h = ROW(INV_SU, row) * ROW(RV, row) - ROW(INV_SL, row) * (ROW(RQ, row) - ROW(Q, row) * ROW(RT, row));
        ROW(H, row) = h;
        ROW(RHS, row) = (a_row_dot(CONTEXT, row, TMP) + ROW(E, row) * h - ROW(RP, row)) * (1.0 - ROW(FREE, row));
    }

    cholesky_solve(CONTEXT, RHS, dr);

    REAL primal = 0.0;
    REAL dual = 0.0;
    for (uint row = 0; row < nrows; row++) {
        ROW(dr, row) *= 1.0 - ROW(FREE, row);
    }
    for (uint col = 0; col < ncols; col++) {
        REAL dx = COL(D, col) * (COL(GV, col) - at_row_dot(CONTEXT, col, dr));
        REAL dz = (COL(RXZ, col) - COL(Z, col) * dx) * COL(INV_X, col);
        COL(dc, col) = dx;
        COL(dc + 1, col) = dz;
        primal = fmax(primal, -dx * COL(INV_X, col));
        dual = fmax(dual, -dz * COL(INV_Z, col));
    }
    for (uint row = 0; row < nrows; row++) {
        REAL dw = ROW(E, row) * (ROW(H, row) - ROW(dr, row));
        REAL dt = ROW(HAS_LOWER, row) * (ROW(RT, row) - dw);
        REAL dv = (ROW(RV, row) - ROW(V, row) * dw) * ROW(INV_SU, row);
        REAL dq = (ROW(RQ, row) - ROW(Q, row) * dt) * ROW(INV_SL, row);
        ROW(dr + 1, row) = dw;
        ROW(dr + 2, row) = dt;
        ROW(dr + 3, row) = dv;
        ROW(dr + 4, row) = dq;
        primal = fmax(fmax(primal, -dw * ROW(INV_SU, row)), -dt * ROW(INV_SL, row));
        dual = fmax(fmax(dual, -dv * ROW(INV_V, row)), -dq * ROW(INV_Q, row));
    }

    *primal_limit = primal;
    *dual_limit = dual;
}

/* `min(1, fraction / limit)`, without dividing by zero. */
REAL step_length(REAL limit, REAL fraction) {
    return fraction / fmax(limit, fraction);
}

/* The sum of the complementarity products after steps along the direction at `dc` and `dr`. */
REAL complementarity_after(CONTEXT_PARAMS, uint dc, uint dr, REAL alpha_p, REAL alpha_d) {
    REAL gap = 0.0;
    for (uint col = 0; col < ncols; col++) {
        gap += (COL(X, col) + alpha_p * COL(dc, col)) * (COL(Z, col) + alpha_d * COL(dc + 1, col));
    }
    for (uint row = 0; row < nrows; row++) {
        REAL s_u = ROW(W, row) + alpha_p * ROW(dr + 1, row);
        REAL s_l = ROW(T, row) + alpha_p * ROW(dr + 2, row);
        gap += ROW(HAS_UPPER, row) * s_u * (ROW(V, row) + alpha_d * ROW(dr + 3, row))
            + ROW(HAS_LOWER, row) * s_l * (ROW(Q, row) + alpha_d * ROW(dr + 4, row));
    }
    return gap;
}

/* Set the targets of the complementarity products to `target` less the current products, less
 * the products of the affine direction if `correct` is set.
 */
void set_targets(CONTEXT_PARAMS, REAL target, int correct) {
    for (uint col = 0; col < ncols; col++) {
        REAL r = target - COL(X, col) * COL(Z, col);
        if (correct) {
            r -= COL(AFFINE_COLS, col) * COL(AFFINE_COLS + 1, col);
        }
        COL(RXZ, col) = r;
    }
    for (uint row = 0; row < nrows; row++) {
        REAL rv = target - ROW(W, row) * ROW(V, row);
        REAL rq = target - ROW(T, row) * ROW(Q, row);
        if (correct) {
            rv -= ROW(AFFINE_ROWS + 1, row) * ROW(AFFINE_ROWS + 3, row);
            rq -= ROW(AFFINE_ROWS + 2, row) * ROW(AFFINE_ROWS + 4, row);
        }
        ROW(RV, row) = ROW(HAS_UPPER, row) * rv;
        ROW(RQ, row) = ROW(HAS_LOWER, row) * rq;
    }
}

/* One step of the predictor-corrector method. Returns how the solve ended, or RUNNING. */
uint step(
    CONTEXT_PARAMS,
    __global REAL* restrict lp_reals,
    __global uint* restrict lp_uints,
    REAL tol_primal, REAL tol_dual, REAL tol_optimality
) {
    // The residuals, objectives and sizes that the tests for stopping need.
    REAL rp_sq = 0.0, b_sq = 0.0, ax_w_sq = 0.0;
    for (uint row = 0; row < nrows; row++) {
        REAL r = ROW(HAS_LOWER, row) * (ROW(RANGE, row) - ROW(W, row) - ROW(T, row));
        ROW(RT, row) = r;
        rp_sq += r * r;

        REAL not_free = 1.0 - ROW(FREE, row);
        REAL ax_w = (a_row_dot(CONTEXT, row, X) + ROW(W, row)) * not_free;
        r = ROW(B, row) * not_free - ax_w;
        ROW(RP, row) = r;
        rp_sq += r * r;
        b_sq += ROW(B, row) * ROW(B, row);
        ax_w_sq += ax_w * ax_w;
    }

    REAL rd_sq = 0.0, c_sq = 0.0, aty_z_sq = 0.0, pobj = 0.0, gap = 0.0, x_sq = 0.0, z_sq = 0.0;
    for (uint col = 0; col < ncols; col++) {
        REAL aty_z = at_row_dot(CONTEXT, col, Y) - COL(Z, col);
        REAL r = CV(col) - aty_z;
        COL(RD, col) = r;
        rd_sq += r * r;
        c_sq += CV(col) * CV(col);
        aty_z_sq += aty_z * aty_z;
        pobj += CV(col) * COL(X, col);
        gap += COL(X, col) * COL(Z, col);
        x_sq += COL(X, col) * COL(X, col);
        z_sq += COL(Z, col) * COL(Z, col);
    }

    REAL dobj = 0.0, w_sq = 0.0, y_sq = 0.0;
    for (uint row = 0; row < nrows; row++) {
        gap += ROW(HAS_UPPER, row) * ROW(W, row) * ROW(V, row) + ROW(HAS_LOWER, row) * ROW(T, row) * ROW(Q, row);
        dobj += ROW(B, row) * ROW(Y, row) + ROW(RANGE, row) * ROW(Q, row);
        w_sq += ROW(W, row) * ROW(W, row);
        y_sq += ROW(Y, row) * ROW(Y, row);
    }
    REAL mu = gap / LP_REAL(NUM_PAIRS);

    REAL norm_b = sqrt(b_sq);
    REAL norm_c = sqrt(c_sq);
    REAL rel_primal = sqrt(rp_sq) / (1.0 + norm_b);
    REAL rel_dual = sqrt(rd_sq) / (1.0 + norm_c);
    REAL rel_gap = gap / (1.0 + fabs(pobj));
    REAL primal_size = sqrt(x_sq + w_sq);
    REAL dual_size = sqrt(y_sq + z_sq);

    REAL merit = fmax(fmax(rel_primal / tol_primal, rel_dual / tol_dual), rel_gap / tol_optimality);
    int finite = isfinite(merit) && isfinite(pobj) && isfinite(dobj) && isfinite(primal_size) && isfinite(dual_size);

    int feasible = rel_primal <= ACCEPTABLE_MULTIPLE * tol_primal && rel_dual <= ACCEPTABLE_MULTIPLE * tol_dual;
    REAL best_merit = LP_REAL(BEST_MERIT);
    int had_acceptable = best_merit <= ACCEPTABLE_MULTIPLE;
    // While the gap is what keeps the iterate from being optimal, a fall in the gap itself is
    // progress; the merit measures the gap relative to the objective, which may be near zero.
    int gap_bound = rel_gap / tol_optimality >= fmax(rel_primal / tol_primal, rel_dual / tol_dual);
    int gap_progress = gap_bound && gap < PROGRESS_FRACTION * LP_REAL(BEST_GAP);
    if (finite && gap < LP_REAL(BEST_GAP)) {
        LP_REAL(BEST_GAP) = gap;
    }
    if (!finite || ((feasible || had_acceptable) && merit >= PROGRESS_FRACTION * best_merit && !gap_progress)) {
        LP_UINT(STALLED) += 1;
    } else {
        LP_UINT(STALLED) = 0;
    }
    if (finite && merit < best_merit) {
        LP_REAL(BEST_MERIT) = merit;
        for (uint col = 0; col < ncols; col++) {
            COL(BEST_X, col) = COL(X, col);
        }
    }

    if (finite && merit <= 1.0) {
        return OPTIMAL;
    }
    // A ray found after an acceptable iterate is rounding error, not a proof.
    int acceptable = LP_REAL(BEST_MERIT) <= ACCEPTABLE_MULTIPLE;
    if (finite && !acceptable && rel_primal > tol_primal && dual_size * RAY_TOLERANCE > 1.0 + norm_c
        && dobj < -RAY_TOLERANCE * dual_size && sqrt(aty_z_sq) < RAY_TOLERANCE * dual_size) {
        return PRIMAL_INFEASIBLE;
    }
    if (finite && !acceptable && rel_dual > tol_dual && primal_size * RAY_TOLERANCE > 1.0 + norm_b
        && pobj > RAY_TOLERANCE * primal_size && sqrt(ax_w_sq) < RAY_TOLERANCE * primal_size) {
        return DUAL_INFEASIBLE;
    }
    if (!finite || LP_UINT(STALLED) >= STALL_LIMIT) {
        if (LP_REAL(BEST_MERIT) <= ACCEPTABLE_MULTIPLE) {
            for (uint col = 0; col < ncols; col++) {
                COL(X, col) = COL(BEST_X, col);
            }
            return OPTIMAL;
        }
        return NUMERICAL_ERROR;
    }

    // Factorise the normal matrix.
    for (uint col = 0; col < ncols; col++) {
        REAL inv_x = 1.0 / COL(X, col);
        COL(INV_X, col) = inv_x;
        COL(INV_Z, col) = 1.0 / COL(Z, col);
        COL(D, col) = 1.0 / (COL(Z, col) * inv_x + PRIMAL_REGULARISATION);
    }
    for (uint row = 0; row < nrows; row++) {
        REAL has_upper = ROW(HAS_UPPER, row);
        REAL has_lower = ROW(HAS_LOWER, row);
        REAL has_slack = ROW(HAS_SLACK, row);
        REAL inv_su = has_upper / (has_upper * ROW(W, row) + (1.0 - has_upper));
        REAL inv_sl = has_lower / (has_lower * ROW(T, row) + (1.0 - has_lower));
        ROW(INV_SU, row) = inv_su;
        ROW(INV_SL, row) = inv_sl;
        ROW(INV_V, row) = has_upper / (has_upper * ROW(V, row) + (1.0 - has_upper));
        ROW(INV_Q, row) = has_lower / (has_lower * ROW(Q, row) + (1.0 - has_lower));
        REAL e = has_slack / (ROW(V, row) * inv_su + ROW(Q, row) * inv_sl + (1.0 - has_slack));
        ROW(E, row) = e;
        REAL equality = (1.0 - has_slack) * (1.0 - ROW(FREE, row));
        ROW(DIAG, row) = e + ROW(FREE, row) * HUGE_DIAGONAL + equality * DUAL_REGULARISATION;
    }
    factorise(CONTEXT);

    // The predictor.
    REAL primal_limit, dual_limit;
    set_targets(CONTEXT, 0.0, 0);
    solve_direction(CONTEXT, AFFINE_COLS, AFFINE_ROWS, &primal_limit, &dual_limit);
    REAL alpha_p = step_length(primal_limit, 1.0);
    REAL alpha_d = step_length(dual_limit, 1.0);

    REAL gap_affine = complementarity_after(CONTEXT, AFFINE_COLS, AFFINE_ROWS, alpha_p, alpha_d);
    REAL ratio = gap_affine / fmax(gap, REAL_MIN_POSITIVE);
    REAL sigma_mu = fmin(ratio * ratio * ratio, 1.0) * mu;

    // The corrector.
    set_targets(CONTEXT, sigma_mu, 1);
    solve_direction(CONTEXT, DELTA_COLS, DELTA_ROWS, &primal_limit, &dual_limit);
    alpha_p = step_length(primal_limit, STEP_FRACTION);
    alpha_d = step_length(dual_limit, STEP_FRACTION);

    // A short corrected step is replaced by a more centred one if that goes further.
    REAL shortest = fmin(alpha_p, alpha_d);
    if (shortest < SHORT_STEP) {
        set_targets(CONTEXT, fmax(sigma_mu / mu, SAFE_CENTRING) * mu, 0);
        solve_direction(CONTEXT, AFFINE_COLS, AFFINE_ROWS, &primal_limit, &dual_limit);
        REAL safe_p = step_length(primal_limit, STEP_FRACTION);
        REAL safe_d = step_length(dual_limit, STEP_FRACTION);
        if (fmin(safe_p, safe_d) > shortest) {
            for (uint col = 0; col < ncols; col++) {
                COL(DELTA_COLS, col) = COL(AFFINE_COLS, col);
                COL(DELTA_COLS + 1, col) = COL(AFFINE_COLS + 1, col);
            }
            for (uint row = 0; row < nrows; row++) {
                for (uint k = 0; k < 5; k++) {
                    ROW(DELTA_ROWS + k, row) = ROW(AFFINE_ROWS + k, row);
                }
            }
            alpha_p = safe_p;
            alpha_d = safe_d;
        }
    }

    // Separate steps that would increase the gap are replaced by the shorter step for both.
    REAL gap_after = complementarity_after(CONTEXT, DELTA_COLS, DELTA_ROWS, alpha_p, alpha_d);
    if (gap_after > gap) {
        REAL common = fmin(alpha_p, alpha_d);
        alpha_p = common;
        alpha_d = common;
    }

    for (uint col = 0; col < ncols; col++) {
        COL(X, col) += alpha_p * COL(DELTA_COLS, col);
        COL(Z, col) += alpha_d * COL(DELTA_COLS + 1, col);
    }
    for (uint row = 0; row < nrows; row++) {
        ROW(W, row) += alpha_p * ROW(DELTA_ROWS + 1, row);
        ROW(T, row) += alpha_p * ROW(DELTA_ROWS + 2, row);
        ROW(V, row) += alpha_d * ROW(DELTA_ROWS + 3, row);
        ROW(Q, row) += alpha_d * ROW(DELTA_ROWS + 4, row);
        REAL has_slack = ROW(HAS_SLACK, row);
        ROW(Y, row) = has_slack * (ROW(V, row) - ROW(Q, row))
            + (1.0 - has_slack) * (ROW(Y, row) + alpha_d * ROW(DELTA_ROWS, row));
    }

    return RUNNING;
}

/* Classify the rows of each program from its bounds, and set its starting point. */
__kernel void ipm_init(
    CONTEXT_PARAMS_KERNEL,
    __global const REAL* restrict lower,
    __global const REAL* restrict upper,
    __global REAL* restrict lp_reals,
    __global uint* restrict lp_uints
) {
    uint gid = get_global_id(0);
    uint G = get_global_size(0);

    REAL num_pairs = ncols;
    REAL norm_b = 0.0;
    for (uint row = 0; row < nrows; row++) {
        REAL l = lower[(size_t)row * G + gid];
        REAL u = upper[(size_t)row * G + gid];
        int has_l = l > -INFINITE_BOUND;
        int has_u = u < INFINITE_BOUND;
        int ranged = has_l && has_u && l < u;
        int equality = has_l && has_u && !(l < u);
        int is_free = !has_l && !has_u;

        REAL b = is_free ? 0.0 : (has_l && !has_u ? l : u);
        ROW(B, row) = b;
        ROW(RANGE, row) = ranged ? u - l : 0.0;
        ROW(HAS_UPPER, row) = (has_u && !equality) ? 1.0 : 0.0;
        ROW(HAS_LOWER, row) = (has_l && !equality) ? 1.0 : 0.0;
        ROW(HAS_SLACK, row) = (!equality && !is_free) ? 1.0 : 0.0;
        ROW(FREE, row) = is_free ? 1.0 : 0.0;
        num_pairs += ROW(HAS_UPPER, row) + ROW(HAS_LOWER, row);
        norm_b = fmax(norm_b, fabs(b));
    }
    LP_REAL(NUM_PAIRS) = num_pairs;

    REAL norm_c = 0.0;
    for (uint col = 0; col < ncols; col++) {
        norm_c = fmax(norm_c, fabs(CV(col)));
    }
    REAL initial = sqrt((1.0 + norm_b) * (1.0 + norm_c));

    for (uint col = 0; col < ncols; col++) {
        COL(X, col) = initial;
        COL(Z, col) = initial;
        COL(BEST_X, col) = initial;
    }
    for (uint row = 0; row < nrows; row++) {
        REAL has_upper = ROW(HAS_UPPER, row);
        REAL has_lower = ROW(HAS_LOWER, row);
        REAL has_slack = ROW(HAS_SLACK, row);
        REAL ranged = has_upper * has_lower;
        REAL from_upper = ranged * fmin(initial, ROW(RANGE, row) * 0.5) + (1.0 - ranged) * initial;
        REAL w = has_upper * from_upper - (1.0 - has_upper) * has_lower * initial;
        ROW(W, row) = w;
        ROW(T, row) = has_lower * (ROW(RANGE, row) - w);
        ROW(V, row) = has_upper * initial;
        ROW(Q, row) = has_lower * initial;
        ROW(Y, row) = has_slack * (ROW(V, row) - ROW(Q, row)) + (1.0 - has_slack) * (1.0 - ROW(FREE, row)) * initial;
        ROW(GATHER, row) = 0.0;
    }

    LP_REAL(BEST_MERIT) = INFINITY;
    LP_REAL(BEST_GAP) = INFINITY;
    LP_UINT(STATUS) = RUNNING;
    LP_UINT(STALLED) = 0;
    LP_UINT(ITERATIONS) = 0;
}

/* Take up to `num_steps` steps of each program that is still running. */
__kernel void ipm_steps(
    CONTEXT_PARAMS_KERNEL,
    __global REAL* restrict lp_reals,
    __global uint* restrict lp_uints,
    uint num_steps,
    uint max_iterations,
    REAL tol_primal,
    REAL tol_dual,
    REAL tol_optimality
) {
    uint gid = get_global_id(0);
    uint G = get_global_size(0);

    if (LP_UINT(STATUS) != RUNNING) {
        return;
    }
    for (uint s = 0; s < num_steps; s++) {
        uint outcome = step(CONTEXT, lp_reals, lp_uints, tol_primal, tol_dual, tol_optimality);
        if (outcome == RUNNING) {
            LP_UINT(ITERATIONS) += 1;
            if (LP_UINT(ITERATIONS) >= max_iterations) {
                outcome = ITERATION_LIMIT;
            }
        }
        if (outcome != RUNNING) {
            // A program that is not optimal is returned to its best iterate, where it has one.
            if (outcome != OPTIMAL && isfinite(LP_REAL(BEST_MERIT))) {
                for (uint col = 0; col < ncols; col++) {
                    COL(X, col) = COL(BEST_X, col);
                }
            }
            LP_UINT(STATUS) = outcome;
            return;
        }
    }
}
