mod settings;

use crate::clock::Instant;
use crate::network::Network;
use crate::solvers::builder::BuiltSolver;
use crate::solvers::ipm_program::{Selection, build_programs, objective, update_programs};
use crate::solvers::ipm_status::record_lp_status;
use crate::solvers::{
    MultiStateSolver, MultiStateSolverConfig, SolverFeatures, SolverSetupError, SolverSolveError, SolverTimings,
};
use crate::state::{ConstParameterValues, State};
use crate::timestep::Timestep;
use ipm_ocl::{
    ClReal, MatrixStructure, PredictorCorrectorClSolver, ProgramOptions, Tolerances, build_program_with_options,
};
use rayon::iter::{IndexedParallelIterator, IntoParallelRefMutIterator, ParallelIterator};
pub use settings::{
    ClIpmF32Settings, ClIpmF32SettingsBuilder, ClIpmF64Settings, ClIpmF64SettingsBuilder, ClIpmSolverSettings,
    ClIpmSolverSettingsBuilder, Precision,
};
use std::num::NonZeroUsize;
use std::sync::Arc;

/// A group of scenarios solved together on the device, one program each.
struct Chunk<T: ClReal> {
    /// The index of the chunk's first scenario.
    first_scenario: usize,
    /// The program of each scenario, from the shared builder.
    built: Vec<BuiltSolver<usize>>,
    ipm: PredictorCorrectorClSolver<T>,
    queue: ocl::Queue,
    // The programs' vectors, interleaved: entry `i` of scenario `s` is at `i * n + s`.
    row_lower: Vec<T>,
    row_upper: Vec<T>,
    c: Vec<T>,
    values: Vec<T>,
}

impl<T: ClReal> Chunk<T> {
    /// Copy the matrix values of every scenario's program into the solver.
    fn update_matrix_values(&mut self, selection: &Selection) -> ocl::Result<()> {
        let n = self.built.len();
        for (e, &entry) in selection.entries.iter().enumerate() {
            for (s, built) in self.built.iter().enumerate() {
                self.values[e * n + s] = T::from_f64(built.elements()[entry]);
            }
        }
        self.ipm.set_matrix_values(&self.values)
    }

    /// Update the program of each scenario for the time-step, and copy them into the vectors.
    fn update(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &[State],
        selection: &Selection,
        timings: &mut SolverTimings,
    ) -> Result<(), SolverSolveError> {
        let coefficients_changed = update_programs(&mut self.built, network, timestep, states, timings)?;
        let n = self.built.len();

        let start = Instant::now();
        for k in 0..selection.num_rows() {
            for (s, built) in self.built.iter().enumerate() {
                let (lower, upper) = selection.bounds(k, built);
                self.row_lower[k * n + s] = T::from_f64(lower);
                self.row_upper[k * n + s] = T::from_f64(upper);
            }
        }
        if coefficients_changed {
            self.update_matrix_values(selection).map_err(ocl_solve_error)?;
        }
        timings.update_constraints += start.elapsed();

        let start = Instant::now();
        for col in 0..self.c.len() / n {
            for (s, built) in self.built.iter().enumerate() {
                self.c[col * n + s] = T::from_f64(objective(built, col));
            }
        }
        timings.update_objective += start.elapsed();

        Ok(())
    }
}

fn ocl_setup_error(error: ocl::Error) -> SolverSetupError {
    SolverSetupError::IpmUnsupported(format!("the OpenCL device failed: {error}"))
}

fn ocl_solve_error(error: ocl::Error) -> SolverSolveError {
    SolverSolveError::OpenCl(error.to_string())
}

/// The OpenCL interior point solver in the precision `T`.
pub struct ClIpmSolver<T: ClReal> {
    chunks: Vec<Chunk<T>>,
    selection: Selection,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    best_effort: bool,
    volume_tolerance: f64,
}

pub type ClIpmF32Solver = ClIpmSolver<f32>;
pub type ClIpmF64Solver = ClIpmSolver<f64>;

impl<P: Precision> MultiStateSolverConfig for ClIpmSolverSettings<P> {
    type Solver = ClIpmSolver<P::Real>;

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
        let platform = ocl::Platform::default();
        let device = ocl::Device::first(platform).map_err(ocl_setup_error)?;
        let context = ocl::Context::builder()
            .platform(platform)
            .devices(device)
            .build()
            .map_err(ocl_setup_error)?;
        let options = ProgramOptions {
            exact_divide_sqrt: self.exact_divide_sqrt(),
        };
        let program = build_program_with_options::<P::Real>(&context, &device, &options).map_err(ocl_setup_error)?;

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

        // The scenarios are divided as evenly as they can be between the chunks; there are no more
        // chunks than scenarios.
        let chunk_size = values.len().div_ceil(self.num_chunks().get()).max(1);
        let mut chunks = Vec::with_capacity(self.num_chunks().get());
        let mut built = built.into_iter().peekable();
        let mut first_scenario = 0;
        while built.peek().is_some() {
            let chunk_built: Vec<_> = built.by_ref().take(chunk_size).collect();
            let n = chunk_built.len();
            // Each chunk has its own queue, so the chunks can be solved in parallel.
            let queue = ocl::Queue::new(&context, device, None).map_err(ocl_setup_error)?;
            let ipm =
                PredictorCorrectorClSolver::new(&queue, &program, structure.clone(), n).map_err(ocl_setup_error)?;

            let mut chunk = Chunk {
                first_scenario,
                built: chunk_built,
                ipm,
                queue,
                row_lower: vec![P::Real::default(); num_rows * n],
                row_upper: vec![P::Real::default(); num_rows * n],
                c: vec![P::Real::default(); num_cols * n],
                values: vec![P::Real::default(); selection.entries.len() * n],
            };
            chunk.update_matrix_values(&selection).map_err(ocl_setup_error)?;
            chunks.push(chunk);
            first_scenario += n;
        }

        Ok(Box::new(ClIpmSolver {
            chunks,
            selection,
            tolerances: self.tolerances(),
            max_iterations: self.max_iterations(),
            best_effort: self.best_effort(),
            volume_tolerance: self.volume_tolerance(),
        }))
    }
}

impl<T: ClReal + Into<f64>> MultiStateSolver for ClIpmSolver<T> {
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

        // Give each chunk its own states.
        let mut chunk_states = Vec::with_capacity(self.chunks.len());
        let mut remaining = states;
        for chunk in &self.chunks {
            let (these, rest) = remaining.split_at_mut(chunk.built.len());
            chunk_states.push(these);
            remaining = rest;
        }

        // The timings are summed over the chunks; when the chunks are solved in parallel this
        // is the total time across all threads, not the elapsed time.
        self.chunks
            .par_iter_mut()
            .zip(chunk_states)
            .map(|(chunk, states)| {
                let mut timings = SolverTimings::default();
                chunk.update(network, timestep, states, selection, &mut timings)?;

                let now = Instant::now();
                let solution = chunk
                    .ipm
                    .solve(
                        &chunk.queue,
                        &chunk.row_lower,
                        &chunk.row_upper,
                        &chunk.c,
                        tolerances,
                        max_iterations,
                    )
                    .map_err(ocl_solve_error)?;
                timings.solve += now.elapsed();

                record_lp_status(solution.status, chunk.first_scenario, best_effort, &mut timings)?;

                let start_save_solution = Instant::now();
                let n = states.len();
                for (s, state) in states.iter_mut().enumerate() {
                    let network_state = state.get_mut_network_state();
                    network_state.reset();
                    for edge in network.edges() {
                        let col = chunk.built[0].col_for_edge(&edge.index());
                        network_state.add_flow(edge, timestep, solution.x[col * n + s].into())?;
                    }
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
    use crate::solvers::{ClIpmF32SettingsBuilder, ClIpmF64SettingsBuilder};
    use crate::test_utils::simple_model;
    use std::num::NonZeroUsize;

    /// More chunks than scenarios leaves some chunks empty. The chunk size was once the number of
    /// scenarios divided by the number of chunks, which is zero here, and setting up panicked.
    #[test]
    fn more_chunks_than_scenarios() {
        let model = simple_model(3, None).build().expect("Failed to build the model.");
        let chunks = NonZeroUsize::new(8).unwrap();

        let settings = ClIpmF32SettingsBuilder::default().num_chunks(chunks).build();
        model
            .run_multi_scenario(&settings)
            .expect("Failed to run in single precision.");

        let settings = ClIpmF64SettingsBuilder::default().num_chunks(chunks).build();
        model
            .run_multi_scenario(&settings)
            .expect("Failed to run in double precision.");
    }

    /// Single precision runs with division and square roots rounded exactly.
    #[test]
    fn exact_divide_sqrt() {
        let model = simple_model(3, None).build().expect("Failed to build the model.");
        let settings = ClIpmF32SettingsBuilder::default().exact_divide_sqrt().build();
        assert!(settings.exact_divide_sqrt());
        model
            .run_multi_scenario(&settings)
            .expect("Failed to run with exact division and square roots.");
    }
}
