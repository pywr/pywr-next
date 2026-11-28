//! Capture linear programs from runs of the random benchmark models.
//!
//! The programs are written as JSON for the interior point kernel benchmarks in the `ipm-simd`
//! and `ipm-ocl` crates. Each file holds the programs of a few scenarios at a few time-steps of
//! one model, with the optimal objective Clp finds for each. Run this again if the kernels'
//! input form changes:
//!
//! ```text
//! cargo run --release -p pywr-core --no-default-features --features ipm-simd,clp \
//!     --example dump_ipm_lps -- ipm-common/fixtures
//! ```
use ipm_simd::LpBatch;
use pywr_core::models::ModelTimings;
use pywr_core::solvers::{ClpSolverSettings, SimdIpmSolverSettings};
use pywr_core::test_utils::{make_random_model_builder, objective_value};
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use std::path::PathBuf;

/// The number of systems in each model. The density of transfers is the same as the benchmarks.
const NUM_SYSTEMS: [usize; 4] = [10, 20, 50, 100];
const DENSITY: usize = 5;
const NUM_SCENARIOS: usize = 4;
/// Capture the programs every this many time-steps.
const TIMESTEP_INTERVAL: usize = 25;

fn main() {
    let out_dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .expect("Give the directory to write the linear programs to."),
    );
    std::fs::create_dir_all(&out_dir).expect("Failed to create the output directory.");

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("Failed to build thread pool.");
    let settings = SimdIpmSolverSettings::default();

    for n_sys in NUM_SYSTEMS {
        // The same seed as the benchmarks, so these are the benchmarks' models.
        let mut rng = ChaCha8Rng::seed_from_u64(0);
        let model = make_random_model_builder(n_sys, DENSITY, NUM_SCENARIOS, &mut rng)
            .build()
            .expect("Failed to build random model.");

        let mut state = model
            .setup_multi_scenario(&settings)
            .expect("Failed to setup the model.");
        let mut timings = ModelTimings::new_without_component_timings();
        // The same model is run with Clp to give a reference objective for each program.
        let mut ref_state = model
            .setup(&ClpSolverSettings::default())
            .expect("Failed to setup the reference model.");
        let mut ref_timings = ModelTimings::new_without_component_timings();
        let name = format!("random-{n_sys:03}-{DENSITY}");
        let mut batch: Option<LpBatch> = None;

        for (timestep_idx, timestep) in model.domain().time().timesteps().iter().enumerate() {
            model
                .step_multi_scenario(&mut state, &pool, timings.network_timings_mut())
                .expect("Failed to step the model.");
            model
                .step(&mut ref_state, None, ref_timings.network_timings_mut())
                .expect("Failed to step the reference model.");

            if timestep_idx % TIMESTEP_INTERVAL == 0 {
                let mut step_batch = state.solvers().lp_batch(&name);
                // The kernels maximise, so their objective is the negative of the total cost.
                step_batch.reference_objective = model
                    .domain()
                    .scenarios()
                    .indices()
                    .iter()
                    .map(|scenario_index| {
                        -objective_value(&model, timestep, ref_state.network_state().state(scenario_index))
                    })
                    .collect();
                match batch.as_mut() {
                    Some(batch) => batch
                        .extend(step_batch)
                        .expect("The constraint matrix changed during the run."),
                    None => batch = Some(step_batch),
                }
            }
        }

        let batch = batch.expect("The model has no time-steps.");
        batch.validate().expect("The captured programs are not consistent.");

        let path = out_dir.join(format!("{name}.json"));
        batch.write_json(&path).expect("Failed to write the linear programs.");
        println!(
            "{}: {} programs, {} rows ({} inequality), {} columns, {} non-zeros",
            path.display(),
            batch.num_lps(),
            batch.num_rows,
            batch.num_inequality_constraints,
            batch.num_cols,
            batch.values.len(),
        );
    }
}
