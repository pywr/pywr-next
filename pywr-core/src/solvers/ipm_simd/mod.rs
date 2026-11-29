mod settings;

use crate::clock::Instant;
use crate::network::Network;
use crate::solvers::builder::{BuiltSolver, ColType, SolverBuilder};
use crate::solvers::ipm_status::record_lp_status;
use crate::solvers::{
    MultiStateSolver, MultiStateSolverConfig, SolverFeatures, SolverSetupError, SolverSolveError, SolverTimings,
};
use crate::state::{ConstParameterValues, State};
use crate::timestep::Timestep;
use ipm_common::minimum_degree_order;
use ipm_simd::{INFINITE_BOUND, PathFollowingDirectSimdSolver, Tolerances};
use rayon::iter::{IndexedParallelIterator, ParallelIterator};
use rayon::prelude::ParallelSliceMut;
pub use settings::{SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder};
use std::num::NonZeroUsize;
use wide::f64x4;

/// The number of scenarios solved together.
const LANES: usize = 4;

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
/// non-negative is dropped when the bounds are copied (see [`Chunk::update`]). Every node row has
/// such a bound unless the node has a minimum flow. It is also degenerate: where the flow is
/// zero, the row's bound and the columns' bounds hold it there together.
///
/// The kernel's rows are in the minimum degree order, which keeps the Cholesky factor of the
/// normal matrix sparse. The kernel factorises the rows in the order it is given them, and the
/// order of the builder's rows can give several times the fill.
struct Selection {
    /// For each row of the kernel's program, the rows of the built program it takes its bounds
    /// from.
    rows: Vec<Vec<usize>>,
    /// Whether every coefficient of each of the kernel's rows is non-negative in every scenario.
    non_negative: Vec<bool>,
    /// The index in the built program's elements of each entry of the kernel's matrix.
    entries: Vec<usize>,
    /// The kernel's matrix in compressed sparse row form, without its values.
    row_offsets: Vec<usize>,
    col_indices: Vec<usize>,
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

        // Put the rows in the minimum degree order.
        let order = minimum_degree_order(rows.len(), &row_offsets, &col_indices);
        let mut ordered = Self {
            rows: Vec::with_capacity(rows.len()),
            non_negative: Vec::with_capacity(rows.len()),
            entries: Vec::with_capacity(entries.len()),
            row_offsets: vec![0],
            col_indices: Vec::with_capacity(col_indices.len()),
        };
        for k in order {
            ordered.rows.push(std::mem::take(&mut rows[k]));
            ordered.non_negative.push(non_negative[k]);
            for index in row_offsets[k]..row_offsets[k + 1] {
                ordered.entries.push(entries[index]);
                ordered.col_indices.push(col_indices[index]);
            }
            ordered.row_offsets.push(ordered.col_indices.len());
        }
        ordered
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

/// Up to four scenarios solved together, one in each lane.
struct Chunk {
    /// The program of each scenario, from the shared builder.
    built: Vec<BuiltSolver<usize>>,
    ipm: PathFollowingDirectSimdSolver,
    row_lower: Vec<f64x4>,
    row_upper: Vec<f64x4>,
    /// The objective in the kernel's form, which is maximised.
    c: Vec<f64x4>,
    values: Vec<f64x4>,
}

impl Chunk {
    /// A vector with `f(built)` in each lane, from the program of that lane's scenario. Lanes
    /// without a scenario repeat the last one.
    fn lanes(built: &[BuiltSolver<usize>], f: impl Fn(&BuiltSolver<usize>) -> f64) -> f64x4 {
        f64x4::from(std::array::from_fn::<f64, LANES, _>(|lane| {
            f(&built[lane.min(built.len() - 1)])
        }))
    }

    /// Copy the matrix values of every scenario's program into the kernel.
    fn update_matrix_values(&mut self, selection: &Selection) {
        for (value, &entry) in self.values.iter_mut().zip(&selection.entries) {
            *value = Self::lanes(&self.built, |b| b.elements()[entry]);
        }
        self.ipm.set_matrix_values(&self.values);
    }

    /// Update the program of each scenario for the time-step, and copy them into the lanes.
    fn update(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &[State],
        selection: &Selection,
        timings: &mut SolverTimings,
    ) -> Result<(), SolverSolveError> {
        let mut coefficients_changed = false;
        for (built, state) in self.built.iter_mut().zip(states) {
            built.update(network, timestep, state, timings)?;
            if !built.coefficients_to_update().is_empty() {
                built.apply_updated_coefficients();
                coefficients_changed = true;
            }
        }

        let start = Instant::now();
        for (k, rows) in selection.rows.iter().enumerate() {
            // The tightest of the bounds of the merged rows. A lower bound that cannot be active is
            // dropped (see `Selection`). An equality is kept: the coefficients of the rows that
            // change with the state, the rows of aggregated node factors, are only known to keep
            // their signs because they are equalities.
            let non_negative = selection.non_negative[k];
            let bounds = |b: &BuiltSolver<usize>| {
                rows.iter()
                    .fold((f64::NEG_INFINITY, f64::INFINITY), |(lower, upper), &row| {
                        (lower.max(b.row_lower()[row]), upper.min(b.row_upper()[row]))
                    })
            };
            self.row_lower[k] = Self::lanes(&self.built, |b| {
                let (lower, upper) = bounds(b);
                if non_negative && lower <= 0.0 && lower < upper {
                    f64::NEG_INFINITY
                } else {
                    lower
                }
            });
            self.row_upper[k] = Self::lanes(&self.built, |b| bounds(b).1);
        }
        timings.update_constraints += start.elapsed();

        let start = Instant::now();
        for (col, c) in self.c.iter_mut().enumerate() {
            // The builder's objective is a cost to minimise.
            *c = Self::lanes(&self.built, |b| 0.0 - b.col_obj_coef()[col]);
        }
        timings.update_objective += start.elapsed();

        if coefficients_changed {
            let start = Instant::now();
            self.update_matrix_values(selection);
            timings.update_constraints += start.elapsed();
        }

        Ok(())
    }
}

pub struct SimdIpmF64Solver {
    chunks: Vec<Chunk>,
    selection: Selection,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    num_scenarios: usize,
}

impl MultiStateSolverConfig for SimdIpmSolverSettings {
    type Solver = SimdIpmF64Solver;

    fn name(&self) -> &'static str {
        "ipm-simd"
    }

    fn features(&self) -> &'static [SolverFeatures] {
        &[
            SolverFeatures::NodeMinFlow,
            SolverFeatures::AggregatedNode,
            SolverFeatures::AggregatedNodeFactors,
            SolverFeatures::AggregatedNodeDynamicFactors,
            SolverFeatures::VirtualStorage,
        ]
    }

    fn setup(&self, network: &Network, values: &[ConstParameterValues]) -> Result<Box<Self::Solver>, SolverSetupError> {
        // Each scenario's program is built with its own constant parameter values, so that the
        // constant bounds and factors it fixes are its own.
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
        let num_rows = selection.rows.len();
        let num_cols = first.num_cols();

        let mut chunks = Vec::with_capacity(values.len().div_ceil(LANES));
        let mut built = built.into_iter().peekable();
        while built.peek().is_some() {
            let chunk_built: Vec<_> = built.by_ref().take(LANES).collect();
            let ipm = PathFollowingDirectSimdSolver::from_data(
                num_rows,
                num_cols,
                selection.row_offsets.clone(),
                selection.col_indices.clone(),
                vec![0.0; selection.entries.len()],
            );

            let mut chunk = Chunk {
                built: chunk_built,
                ipm,
                row_lower: vec![f64x4::splat(0.0); num_rows],
                row_upper: vec![f64x4::splat(0.0); num_rows],
                c: vec![f64x4::splat(0.0); num_cols],
                values: vec![f64x4::splat(0.0); selection.entries.len()],
            };
            chunk.update_matrix_values(&selection);
            chunks.push(chunk);
        }

        Ok(Box::new(Self::Solver {
            chunks,
            selection,
            tolerances: self.tolerances(),
            max_iterations: self.max_iterations(),
            num_scenarios: values.len(),
        }))
    }
}

impl SimdIpmF64Solver {
    /// The linear programs most recently given to the interior point method.
    ///
    /// There is one program per scenario, holding the row bounds and objective from the last call
    /// to [`MultiStateSolver::solve`]. This is used to capture programs for the benchmarks and
    /// tests of the interior point method.
    ///
    /// # Panics
    ///
    /// If the matrix differs between scenarios, as it does with factors that depend on the
    /// scenario, since a batch holds one matrix.
    pub fn lp_batch(&self, name: &str) -> ipm_simd::LpBatch {
        let first = &self.chunks[0];
        let values: Vec<f64> = first.values.iter().map(|v| v.as_array()[0]).collect();

        // A bound the solver treats as infinite is recorded as no bound.
        let bound = |value: f64| (value.abs() < INFINITE_BOUND).then_some(value);

        let mut row_lower = Vec::with_capacity(self.num_scenarios);
        let mut row_upper = Vec::with_capacity(self.num_scenarios);
        let mut c = Vec::with_capacity(self.num_scenarios);

        for chunk in &self.chunks {
            for lane in 0..chunk.built.len() {
                let same_matrix = chunk
                    .values
                    .iter()
                    .zip(&values)
                    .all(|(v, &first)| v.as_array()[lane] == first);
                assert!(
                    same_matrix,
                    "The matrix differs between scenarios, so the programs cannot be one batch."
                );
                row_lower.push(chunk.row_lower.iter().map(|v| bound(v.as_array()[lane])).collect());
                row_upper.push(chunk.row_upper.iter().map(|v| bound(v.as_array()[lane])).collect());
                c.push(chunk.c.iter().map(|v| v.as_array()[lane]).collect());
            }
        }

        ipm_simd::LpBatch {
            name: name.to_string(),
            num_rows: self.selection.rows.len(),
            num_cols: first.c.len(),
            row_offsets: self.selection.row_offsets.clone(),
            col_indices: self.selection.col_indices.clone(),
            values,
            row_lower,
            row_upper,
            c,
            reference_objective: Vec::new(),
        }
    }
}

impl MultiStateSolver for SimdIpmF64Solver {
    fn solve(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &mut [State],
    ) -> Result<SolverTimings, SolverSolveError> {
        let selection = &self.selection;
        let tolerances = &self.tolerances;
        let max_iterations = self.max_iterations;

        // The timings are summed over the chunks; when the chunks are solved in parallel this
        // is the total time across all threads, not the elapsed time.
        states
            .par_chunks_mut(LANES)
            .zip(&mut self.chunks)
            .enumerate()
            .map(|(chunk_index, (chunk_states, chunk))| {
                let mut timings = SolverTimings::default();

                chunk.update(network, timestep, chunk_states, selection, &mut timings)?;

                let now = Instant::now();
                let solution =
                    chunk
                        .ipm
                        .solve(&chunk.row_lower, &chunk.row_upper, &chunk.c, tolerances, max_iterations);
                timings.solve += now.elapsed();

                // Lanes beyond the number of states are padding, and are not counted.
                record_lp_status(
                    &solution.status[..chunk_states.len()],
                    chunk_index * LANES,
                    &mut timings,
                )?;

                let start_save_solution = Instant::now();
                for state in chunk_states.iter_mut() {
                    state.get_mut_network_state().reset();
                }
                for edge in network.edges() {
                    let col = chunk.built[0].col_for_edge(&edge.index());
                    let flows = solution.x[col];
                    for (state, flow) in chunk_states.iter_mut().zip(flows.as_array()) {
                        state.get_mut_network_state().add_flow(edge, timestep, *flow)?;
                    }
                }
                for state in chunk_states.iter_mut() {
                    state.complete(network, timestep)?;
                }
                timings.save_solution += start_save_solution.elapsed();

                Ok(timings)
            })
            .try_reduce(SolverTimings::default, |a, b| Ok(a + b))
    }
}
