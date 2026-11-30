//! The programs of the interior point solvers, built by the shared LP builder.
use crate::network::Network;
use crate::solvers::builder::{BuiltSolver, ColType, SolverBuilder};
use crate::solvers::{SolverSetupError, SolverSolveError, SolverTimings};
use crate::state::{ConstParameterValues, State};
use crate::timestep::Timestep;

/// A bound at least this large in magnitude is no bound to the interior point kernels.
pub(crate) const INFINITE_BOUND: f64 = 1e20;

/// The rows and entries of the shared builder's program that are given to the kernel.
///
/// Rows that cannot constrain the program in any scenario are left out. These are fixed rows
/// with no upper bound, and either no lower bound or a lower bound of at most zero on a sum of
/// columns with non-negative coefficients; every node without flow constraints gives one. The
/// simplex solvers lose little by them, but each costs the interior point method a slack and a
/// row of the factorisation.
///
/// Rows with the same coefficients are merged into one with the tightest of their bounds, as the
/// rows of an input and an output on the same column are. Two rows on the same flow make the
/// duals of the program not unique, which slows the interior point method and can stop it
/// converging. Rows whose coefficients change with the state are not merged.
///
/// For the same reason a lower bound of at most zero on a row whose coefficients are all
/// non-negative is dropped when the bounds are copied (see [`Selection::bounds`]). Every node row has
/// such a bound unless the node has a minimum flow. It is also degenerate: where the flow is
/// zero, the row's bound and the columns' bounds hold it there together.
pub(crate) struct Selection {
    /// For each row of the kernel's program, the rows of the built program it takes its bounds
    /// from.
    pub rows: Vec<Vec<usize>>,
    /// Whether every coefficient of each of the kernel's rows is non-negative in every scenario.
    pub non_negative: Vec<bool>,
    /// The index in the built program's elements of each entry of the kernel's matrix.
    pub entries: Vec<usize>,
    /// The kernel's matrix in compressed sparse row form, without its values.
    pub row_offsets: Vec<usize>,
    pub col_indices: Vec<usize>,
}

impl Selection {
    fn new(built: &[&BuiltSolver<usize>]) -> Self {
        use std::collections::HashMap;

        let first = built[0];
        let row_starts = first.row_starts();
        let variable_coefficients = first.rows_with_variable_coefficients();

        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut non_negative = Vec::new();
        let mut entries = Vec::new();
        let mut row_offsets = vec![0];
        let mut col_indices = Vec::new();
        // The kernel row of each set of coefficients seen so far: the columns, and the bits of
        // the values in every scenario.
        let mut merged: HashMap<(&[usize], Vec<u64>), usize> = HashMap::new();

        for row in 0..first.num_rows() {
            let (start, end) = (row_starts[row], row_starts[row + 1]);
            let row_non_negative = built.iter().all(|b| b.elements()[start..end].iter().all(|&v| v >= 0.0));
            let redundant = built.iter().all(|b| {
                let fixed = b.row_mask()[row] == 0;
                let (lower, upper) = (b.row_lower()[row], b.row_upper()[row]);
                fixed && upper >= INFINITE_BOUND && (lower <= -INFINITE_BOUND || (lower <= 0.0 && row_non_negative))
            });
            if redundant {
                continue;
            }

            if variable_coefficients.binary_search(&row).is_err() {
                let values = built
                    .iter()
                    .flat_map(|b| b.elements()[start..end].iter().map(|v| v.to_bits()))
                    .collect();
                let key = (&first.columns()[start..end], values);
                if let Some(&kernel_row) = merged.get(&key) {
                    rows[kernel_row].push(row);
                    continue;
                }
                merged.insert(key, rows.len());
            }

            rows.push(vec![row]);
            non_negative.push(row_non_negative);
            for index in start..end {
                entries.push(index);
                col_indices.push(first.columns()[index]);
            }
            row_offsets.push(col_indices.len());
        }

        Self {
            rows,
            non_negative,
            entries,
            row_offsets,
            col_indices,
        }
    }

    /// The number of rows of the kernel's program.
    pub fn num_rows(&self) -> usize {
        self.rows.len()
    }

    /// The bounds of the kernel's row `k` in the program `built`.
    ///
    /// These are the tightest of the bounds of the rows merged into it. A lower bound that cannot
    /// be active is dropped. An equality is kept: the coefficients of the rows that change with
    /// the state, the rows of aggregated node factors, are only known to keep their signs because
    /// they are equalities.
    pub fn bounds(&self, k: usize, built: &BuiltSolver<usize>) -> (f64, f64) {
        let (lower, upper) = self.rows[k]
            .iter()
            .fold((f64::NEG_INFINITY, f64::INFINITY), |(lower, upper), &row| {
                (lower.max(built.row_lower()[row]), upper.min(built.row_upper()[row]))
            });
        if self.non_negative[k] && lower <= 0.0 && lower < upper {
            (f64::NEG_INFINITY, upper)
        } else {
            (lower, upper)
        }
    }
}

/// Check that a program from the shared builder can be solved by the kernel, and has the same
/// structure as the first.
fn check_program(built: &BuiltSolver<usize>, first: &BuiltSolver<usize>) -> Result<(), SolverSetupError> {
    let unsupported = |msg: &str| Err(SolverSetupError::IpmUnsupported(msg.to_string()));

    if built.col_type().iter().any(|t| matches!(t, ColType::Integer)) {
        return unsupported("it has integer variables, as mutual exclusivity needs");
    }
    if built.col_lower().iter().any(|&lb| lb != 0.0) || built.col_upper().iter().any(|&ub| ub < INFINITE_BOUND) {
        return unsupported("its columns are not all non-negative without an upper bound");
    }
    if built.row_starts() != first.row_starts() || built.columns() != first.columns() {
        return unsupported("the structure of its program differs between scenarios");
    }
    Ok(())
}

/// Build one program per scenario with the shared builder, and select the rows of them that are
/// given to the kernel.
///
/// Each scenario's program is built with its own constant parameter values, so that the constant
/// bounds and factors it fixes are its own. Their structure is the same.
pub(crate) fn build_programs(
    network: &Network,
    values: &[ConstParameterValues],
) -> Result<(Vec<BuiltSolver<usize>>, Selection), SolverSetupError> {
    let built = values
        .iter()
        .map(|values| SolverBuilder::new(f64::INFINITY, f64::NEG_INFINITY).create(network, values))
        .collect::<Result<Vec<_>, _>>()?;

    let first = built
        .first()
        .ok_or(SolverSetupError::IpmUnsupported("there are no scenarios".to_string()))?;
    for b in &built {
        check_program(b, first)?;
    }

    let selection = Selection::new(&built.iter().collect::<Vec<_>>());
    Ok((built, selection))
}

/// Update the program of each scenario for the time-step. Returns whether the coefficients of any
/// of them changed.
pub(crate) fn update_programs(
    built: &mut [BuiltSolver<usize>],
    network: &Network,
    timestep: &Timestep,
    states: &[State],
    timings: &mut SolverTimings,
) -> Result<bool, SolverSolveError> {
    let mut coefficients_changed = false;
    for (built, state) in built.iter_mut().zip(states) {
        built.update(network, timestep, state, timings)?;
        if !built.coefficients_to_update().is_empty() {
            built.apply_updated_coefficients();
            coefficients_changed = true;
        }
    }
    Ok(coefficients_changed)
}

/// The objective coefficient of a column in the kernels' form, which is maximised. The builder's
/// objective is a cost to minimise.
pub(crate) fn objective(built: &BuiltSolver<usize>, col: usize) -> f64 {
    0.0 - built.col_obj_coef()[col]
}
