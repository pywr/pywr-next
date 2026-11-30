mod settings;

use crate::clock::Instant;
use crate::network::Network;
use crate::solvers::builder::BuiltSolver;
use crate::solvers::ipm_program::{INFINITE_BOUND, Selection, build_programs, objective, update_programs};
use crate::solvers::ipm_status::record_lp_status;
use crate::solvers::{
    MultiStateSolver, MultiStateSolverConfig, SolverFeatures, SolverSetupError, SolverSolveError, SolverTimings,
};
use crate::state::{ConstParameterValues, State};
use crate::timestep::Timestep;
use ipm_simd::{LANES, MatrixStructure, PathFollowingDirectSolver, Real, Tolerances};
use rayon::iter::{IndexedParallelIterator, ParallelIterator};
use rayon::prelude::ParallelSliceMut;
pub use settings::{
    SimdIpmF32SolverSettings, SimdIpmF32SolverSettingsBuilder, SimdIpmSettings, SimdIpmSettingsBuilder,
    SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder, SimdPrecision,
};
use std::num::NonZeroUsize;
use std::sync::Arc;

/// Up to [`LANES`] scenarios solved together, one in each lane.
struct Chunk<R: Real> {
    /// The program of each scenario, from the shared builder.
    built: Vec<BuiltSolver<usize>>,
    ipm: PathFollowingDirectSolver<R>,
    row_lower: Vec<[R; LANES]>,
    row_upper: Vec<[R; LANES]>,
    /// The objective in the kernel's form, which is maximised.
    c: Vec<[R; LANES]>,
    values: Vec<[R; LANES]>,
}

impl<R: Real> Chunk<R> {
    /// A vector with `f(built)` in each lane, from the program of that lane's scenario. Lanes
    /// without a scenario repeat the last one.
    fn lanes(built: &[BuiltSolver<usize>], f: impl Fn(&BuiltSolver<usize>) -> f64) -> [R; LANES] {
        std::array::from_fn(|lane| R::from_f64(f(&built[lane.min(built.len() - 1)])))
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
        let coefficients_changed = update_programs(&mut self.built, network, timestep, states, timings)?;

        let start = Instant::now();
        for k in 0..selection.num_rows() {
            self.row_lower[k] = Self::lanes(&self.built, |b| selection.bounds(k, b).0);
            self.row_upper[k] = Self::lanes(&self.built, |b| selection.bounds(k, b).1);
        }
        timings.update_constraints += start.elapsed();

        let start = Instant::now();
        for (col, c) in self.c.iter_mut().enumerate() {
            *c = Self::lanes(&self.built, |b| objective(b, col));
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

/// The SIMD interior point solver, in the precision `R`.
pub struct SimdIpmSolver<R: Real> {
    chunks: Vec<Chunk<R>>,
    selection: Selection,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    best_effort: bool,
    volume_tolerance: f64,
    num_scenarios: usize,
}

pub type SimdIpmF64Solver = SimdIpmSolver<f64>;
pub type SimdIpmF32Solver = SimdIpmSolver<f32>;

impl<P: SimdPrecision> MultiStateSolverConfig for SimdIpmSettings<P> {
    type Solver = SimdIpmSolver<P::Real>;

    fn name(&self) -> &'static str {
        P::NAME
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
        let (built, selection) = build_programs(network, values)?;
        let num_rows = selection.num_rows();
        let num_cols = built[0].num_cols();
        // The structure is the same for every chunk, so it is found once and shared.
        let structure = Arc::new(MatrixStructure::new(
            num_rows,
            num_cols,
            &selection.row_offsets,
            &selection.col_indices,
        ));

        let mut chunks = Vec::with_capacity(values.len().div_ceil(LANES));
        let mut built = built.into_iter().peekable();
        while built.peek().is_some() {
            let chunk_built: Vec<_> = built.by_ref().take(LANES).collect();
            let ipm = PathFollowingDirectSolver::new(structure.clone());
            let zero = [P::Real::default(); LANES];

            let mut chunk = Chunk {
                built: chunk_built,
                ipm,
                row_lower: vec![zero; num_rows],
                row_upper: vec![zero; num_rows],
                c: vec![zero; num_cols],
                values: vec![zero; selection.entries.len()],
            };
            chunk.update_matrix_values(&selection);
            chunks.push(chunk);
        }

        Ok(Box::new(Self::Solver {
            chunks,
            selection,
            tolerances: self.tolerances(),
            max_iterations: self.max_iterations(),
            best_effort: self.best_effort(),
            volume_tolerance: self.volume_tolerance(),
            num_scenarios: values.len(),
        }))
    }
}

impl<R: Real> SimdIpmSolver<R> {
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
        let values: Vec<f64> = first.values.iter().map(|v| v[0].into()).collect();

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
                    .all(|(v, &first)| v[lane].into() == first);
                assert!(
                    same_matrix,
                    "The matrix differs between scenarios, so the programs cannot be one batch."
                );
                row_lower.push(chunk.row_lower.iter().map(|v| bound(v[lane].into())).collect());
                row_upper.push(chunk.row_upper.iter().map(|v| bound(v[lane].into())).collect());
                c.push(chunk.c.iter().map(|v| v[lane].into()).collect());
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

impl<R: Real> MultiStateSolver for SimdIpmSolver<R> {
    fn solve(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &mut [State],
    ) -> Result<SolverTimings, SolverSolveError> {
        let selection = &self.selection;
        let tolerances = &self.tolerances;
        let max_iterations = self.max_iterations;
        let best_effort = self.best_effort;
        let volume_tolerance = self.volume_tolerance;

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
                    best_effort,
                    &mut timings,
                )?;

                let start_save_solution = Instant::now();
                for state in chunk_states.iter_mut() {
                    state.get_mut_network_state().reset();
                }
                for edge in network.edges() {
                    let col = chunk.built[0].col_for_edge(&edge.index());
                    let flows = solution.x[col];
                    for (state, &flow) in chunk_states.iter_mut().zip(&flows) {
                        state.get_mut_network_state().add_flow(edge, timestep, flow.into())?;
                    }
                }
                for state in chunk_states.iter_mut() {
                    state.complete_with_volume_tolerance(network, timestep, volume_tolerance)?;
                }
                timings.save_solution += start_save_solution.elapsed();

                Ok(timings)
            })
            .try_reduce(SolverTimings::default, |a, b| Ok(a + b))
    }
}

#[cfg(test)]
mod tests {
    use super::SimdIpmSolverSettingsBuilder;
    use crate::test_utils::simple_model;
    use std::num::NonZeroUsize;

    /// With too few iterations to solve, a run fails, unless the solver makes its best effort.
    #[test]
    fn best_effort_completes_the_run() {
        let model = simple_model(5, None).build().expect("Failed to build the model.");
        let one = NonZeroUsize::new(1).unwrap();

        let settings = SimdIpmSolverSettingsBuilder::default().max_iterations(one).build();
        assert!(model.run_multi_scenario(&settings).is_err());

        let settings = SimdIpmSolverSettingsBuilder::default()
            .max_iterations(one)
            .best_effort()
            .build();
        model
            .run_multi_scenario(&settings)
            .expect("A best effort run should complete.");
    }
}
