use criterion::measurement::Measurement;
/// Some simple benchmarks of random Pywr models.
///
/// The test models here are made up of a number of simple systems. Each system is three
/// node (input->link->output) model. A number of transfers between different systems'
/// link nodes are also generated. This makes for an overall model with some joint connectivity.
///
/// Benchmarks test the performance the solvers with different sized models (numbers of
/// systems and density of transfers between them), numbers of scenarios (which vary the
/// input flows) and number of CPU threads.
///
/// Before a multi-scenario solver is timed it is run once alongside Clp, to check it reaches
/// the same objective and to count its iterations (see [`Check`]). Set `PYWR_BENCH_STATS` to
/// the path of a file to have the results of that run appended to it, one JSON object per line.
use criterion::{
    BatchSize, BenchmarkGroup, BenchmarkId, Criterion, SamplingMode, Throughput, criterion_group, criterion_main,
};
use pywr_core::models::{Model, ModelTimings};
#[cfg(feature = "highs")]
use pywr_core::solvers::HighsSolverSettings;
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
use pywr_core::solvers::{BuiltInMultiStateSolverConfig, MultiStateSolverConfig};
use pywr_core::solvers::{BuiltInSolverConfig, ClpSolverSettings, ClpSolverSettingsBuilder, SolverConfig};
#[cfg(feature = "cbc")]
use pywr_core::solvers::{CbcSolverSettings, CbcSolverSettingsBuilder};
#[cfg(feature = "ipm-ocl")]
use pywr_core::solvers::{ClIpmSolverSettings, ClIpmSolverSettingsBuilder};
#[cfg(feature = "ipm-simd")]
use pywr_core::solvers::{SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder};
use pywr_core::test_utils::make_random_model_builder;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use std::cell::OnceCell;
#[cfg(feature = "ipm-ocl")]
use std::num::NonZeroUsize;

/// A random model that is built the first time it is needed.
///
/// Criterion calls every benchmark function whatever filter is given on the command line, and
/// only skips the timed closures. Building the model inside those closures means a benchmark
/// that is filtered out costs nothing; the largest models here need many gigabytes of inflows.
struct LazyModel {
    num_systems: usize,
    density: usize,
    num_scenarios: usize,
    model: OnceCell<Model>,
}

impl LazyModel {
    fn new(num_systems: usize, density: usize, num_scenarios: usize) -> Self {
        Self {
            num_systems,
            density,
            num_scenarios,
            model: OnceCell::new(),
        }
    }

    fn get(&self) -> &Model {
        self.model.get_or_init(|| {
            // Make a consistent random number generator
            // ChaCha8 should be consistent across builds and platforms
            let mut rng = ChaCha8Rng::seed_from_u64(0);
            make_random_model_builder(self.num_systems, self.density, self.num_scenarios, &mut rng)
                .build()
                .expect("Failed to build random model!")
        })
    }
}

/// The number of time-steps in every random model.
fn num_random_model_timesteps() -> usize {
    let mut rng = ChaCha8Rng::seed_from_u64(0);
    let model = make_random_model_builder(2, 5, 1, &mut rng)
        .build()
        .expect("Failed to build random model!");
    model.domain().time().timesteps().len()
}

struct ModelExperiment<'m> {
    name: String,
    parameter: String,
    model: &'m LazyModel,
}

impl<'m> ModelExperiment<'m> {
    fn new(model: &'m LazyModel, name: &str, parameter: &str) -> Self {
        Self {
            name: name.to_string(),
            parameter: parameter.to_string(),
            model,
        }
    }

    /// Undertake a "run only" benchmark, where the model has already been setup and we just want to time the run.
    fn benchmark_run_only<C, M>(&self, group: &mut BenchmarkGroup<M>, solver_config: &C)
    where
        C: SolverConfig,
        M: Measurement,
    {
        group.bench_function(
            BenchmarkId::new(format!("{}-run-only", self.name), &self.parameter),
            |b| {
                let model = self.model.get();
                b.iter_batched(
                    || {
                        // Do the setup here outside of the time-step loop
                        let state = model.setup(solver_config).expect("Failed to setup the model.");
                        let timings = ModelTimings::new_with_component_timings(model);
                        (state, solver_config, timings)
                    },
                    |(mut state, solver_config, mut timings)| {
                        model
                            .run_with_state(&mut state, solver_config, &mut timings)
                            .expect("Failed to run the model.")
                    },
                    BatchSize::LargeInput,
                )
            },
        );
    }

    /// Undertake a "run only" benchmark, where the model has already been setup and we just want to time the run.
    ///
    /// `before` is called once, before the first timing, and only if the benchmark is selected.
    #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
    fn benchmark_run_only_multi<C, M>(&self, group: &mut BenchmarkGroup<M>, solver_config: &C, before: impl Fn(&Model))
    where
        C: MultiStateSolverConfig,
        M: Measurement,
    {
        // Criterion calls the closure below several times for one benchmark.
        let before_done = std::cell::Cell::new(false);

        group.bench_function(
            BenchmarkId::new(format!("{}-run-only", self.name), &self.parameter),
            |b| {
                let model = self.model.get();
                if !before_done.replace(true) {
                    before(model);
                }

                b.iter_batched(
                    || {
                        // Do the setup here outside of the time-step loop
                        let state = model
                            .setup_multi_scenario(solver_config)
                            .expect("Failed to setup the model.");
                        let timings = ModelTimings::new_with_component_timings(model);
                        (state, solver_config, timings)
                    },
                    |(mut state, solver_config, mut timings)| {
                        model
                            .run_multi_scenario_with_state(&mut state, solver_config, &mut timings)
                            .expect("Failed to run the model.")
                    },
                    BatchSize::LargeInput,
                )
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn random_benchmark(
    c: &mut Criterion,
    group_name: &str,
    num_systems: &[usize],
    densities: &[usize],
    num_scenarios: &[usize],
    solver_setups: &[SolverSetup], // TODO This should be an enum (see one also in main.rs; should incorporated into the crate).
    sample_size: Option<usize>,
    sampling_mode: SamplingMode,
    check: Check,
) {
    let mut group = c.benchmark_group(group_name);
    group.sampling_mode(sampling_mode);
    if let Some(n) = sample_size {
        group.sample_size(n);
    }
    if matches!(sampling_mode, SamplingMode::Flat) {
        // Flat sampling is for runs that take seconds; one of them is warm-up enough.
        group.warm_up_time(std::time::Duration::from_secs(1));
    }

    let num_timesteps = num_random_model_timesteps();

    for &n_sys in num_systems {
        for &density in densities {
            for &n_sc in num_scenarios {
                let model = LazyModel::new(n_sys, density, n_sc);

                // This is the number of time-steps
                group.throughput(Throughput::Elements((num_timesteps * n_sc) as u64));

                for solver_setup in solver_setups {
                    let parameter_string = format!(
                        "{} * {n_sys} * {density} * {n_sc}{}",
                        solver_setup.config.name(),
                        if solver_setup.label.is_empty() {
                            String::new()
                        } else {
                            format!(" * {}", solver_setup.label)
                        }
                    );

                    let experiment = ModelExperiment::new(&model, "random-model", &parameter_string);
                    match &solver_setup.config {
                        BenchmarkSolverConfig::PerScenario(config) => {
                            experiment.benchmark_run_only(&mut group, config);
                        }
                        #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
                        BenchmarkSolverConfig::MultiScenario(config) => {
                            experiment.benchmark_run_only_multi(&mut group, config, |model| {
                                check_against_reference(model, config, check, group_name, &parameter_string)
                            });
                        }
                    }
                }
            }
        }
    }

    // The check is only made for multi-scenario solvers.
    let _ = check;

    group.finish();
}

/// How a multi-scenario solver is checked against Clp before it is timed.
#[derive(Clone, Copy)]
#[allow(dead_code)]
enum Check {
    /// Do not run the check. This is for benchmarks too large to run a second time.
    Skip,
    /// Report the difference from Clp but accept any. This is for benchmarks that loosen the
    /// solver's tolerances on purpose.
    Report,
    /// Fail if the objective differs from Clp's by more than this, relative to
    /// `max(1, |objective|)`, at any time-step and scenario.
    Assert { max_rel_diff: f64 },
}

/// The check made on benchmarks of the solvers' default settings.
const DEFAULT_CHECK: Check = Check::Assert { max_rel_diff: 1e-6 };

/// Run a model once with a multi-scenario solver and with Clp, outside any timed loop.
///
/// The difference in objective and the solver's iteration counts are printed, and appended to
/// the file named by `PYWR_BENCH_STATS` if it is set.
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
fn check_against_reference(
    model: &Model,
    config: &BuiltInMultiStateSolverConfig,
    check: Check,
    group_name: &str,
    parameter: &str,
) {
    use pywr_core::test_utils::compare_multi_scenario_with_reference;
    use std::io::Write;

    if matches!(check, Check::Skip) {
        return;
    }

    let comparison = compare_multi_scenario_with_reference(model, config, &ClpSolverSettings::default());
    let timings = &comparison.solver_timings;
    let iterations = &timings.iterations;

    eprintln!(
        "{group_name}/{parameter}: iterations min={} mean={:.2} max={} over {} programs; \
         objective vs clp max rel diff={:.3e} abs diff={:.3e}; max flow diff={:.3e}",
        iterations.min().unwrap_or(0),
        iterations.mean().unwrap_or(f64::NAN),
        iterations.max().unwrap_or(0),
        iterations.solves(),
        comparison.max_objective_rel_diff,
        comparison.max_objective_abs_diff,
        comparison.max_flow_abs_diff,
    );

    if let Some(path) = std::env::var_os("PYWR_BENCH_STATS") {
        let record = serde_json::json!({
            "group": group_name,
            "parameter": parameter,
            "solver": config.name(),
            "programs": iterations.solves(),
            "iterations": {
                "total": iterations.total(),
                "min": iterations.min(),
                "mean": iterations.mean(),
                "max": iterations.max(),
            },
            // Summed over the chunks of scenarios, so with more than one thread this is
            // more than the elapsed time.
            "seconds": {
                "update_objective": timings.update_objective.as_secs_f64(),
                "update_constraints": timings.update_constraints.as_secs_f64(),
                "solve": timings.solve.as_secs_f64(),
                "save_solution": timings.save_solution.as_secs_f64(),
            },
            "vs_clp": {
                "max_objective_rel_diff": comparison.max_objective_rel_diff,
                "max_objective_abs_diff": comparison.max_objective_abs_diff,
                "max_flow_abs_diff": comparison.max_flow_abs_diff,
            },
        });

        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .expect("Failed to open the file named by PYWR_BENCH_STATS.");
        writeln!(file, "{record}").expect("Failed to write to the file named by PYWR_BENCH_STATS.");
    }

    if let Check::Assert { max_rel_diff } = check {
        assert!(
            comparison.max_objective_rel_diff <= max_rel_diff,
            "{group_name}/{parameter}: the objective differs from Clp's by {:.3e}, which is more than {max_rel_diff:.1e}.",
            comparison.max_objective_rel_diff,
        );
    }
}

enum BenchmarkSolverConfig {
    PerScenario(BuiltInSolverConfig),
    #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
    MultiScenario(BuiltInMultiStateSolverConfig),
}

impl BenchmarkSolverConfig {
    fn name(&self) -> &str {
        match self {
            BenchmarkSolverConfig::PerScenario(config) => config.name(),
            #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
            BenchmarkSolverConfig::MultiScenario(config) => config.name(),
        }
    }
}

impl From<BuiltInSolverConfig> for BenchmarkSolverConfig {
    fn from(config: BuiltInSolverConfig) -> Self {
        BenchmarkSolverConfig::PerScenario(config)
    }
}

#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
impl From<BuiltInMultiStateSolverConfig> for BenchmarkSolverConfig {
    fn from(config: BuiltInMultiStateSolverConfig) -> Self {
        BenchmarkSolverConfig::MultiScenario(config)
    }
}

struct SolverSetup {
    config: BenchmarkSolverConfig,
    label: String,
}

fn default_solver_setups() -> Vec<SolverSetup> {
    vec![
        #[cfg(feature = "highs")]
        SolverSetup {
            config: BuiltInSolverConfig::Highs(HighsSolverSettings::default()).into(),
            label: "".to_string(),
        },
        SolverSetup {
            config: BuiltInSolverConfig::Clp(ClpSolverSettings::default()).into(),
            label: "".to_string(),
        },
        #[cfg(feature = "cbc")]
        SolverSetup {
            config: BuiltInSolverConfig::Cbc(CbcSolverSettings::default()).into(),
            label: "".to_string(),
        },
        #[cfg(feature = "ipm-simd")]
        SolverSetup {
            config: BuiltInMultiStateSolverConfig::SimdIpm(SimdIpmSolverSettings::default()).into(),
            label: "".to_string(),
        },
        #[cfg(feature = "ipm-ocl")]
        SolverSetup {
            config: BuiltInMultiStateSolverConfig::ClIpmF64(ClIpmSolverSettings::default()).into(),
            label: "".to_string(),
        },
    ]
}

fn bench_system_size(c: &mut Criterion) {
    let solver_setups = default_solver_setups();

    random_benchmark(
        c,
        "random-models-size",
        &[10, 20, 50],
        &[5],
        &[1],
        &solver_setups,
        None,
        SamplingMode::Auto,
        DEFAULT_CHECK,
    )
}

/// Single thread small scenario benchmarks
fn bench_scenarios(c: &mut Criterion) {
    let scenarios: Vec<usize> = vec![1, 2, 4, 6, 8, 10, 12, 24, 48, 64];
    let solver_setups = default_solver_setups();

    random_benchmark(
        c,
        "random-models-scenarios",
        &[20],
        &[5],
        &scenarios,
        &solver_setups,
        Some(10),
        SamplingMode::Auto,
        DEFAULT_CHECK,
    )
}

fn bench_threads(c: &mut Criterion) {
    let mut solver_setups = Vec::new();

    for n_threads in [1, 2, 4, 8, 16] {
        solver_setups.push(SolverSetup {
            config: BuiltInSolverConfig::Clp(
                ClpSolverSettingsBuilder::default()
                    .parallel()
                    .threads(n_threads)
                    .build(),
            )
            .into(),
            label: format!("threads-{n_threads}",),
        });

        #[cfg(feature = "cbc")]
        solver_setups.push(SolverSetup {
            config: BuiltInSolverConfig::Cbc(
                CbcSolverSettingsBuilder::default()
                    .parallel()
                    .threads(n_threads)
                    .build(),
            )
            .into(),
            label: format!("threads-{n_threads}",),
        });

        #[cfg(feature = "ipm-simd")]
        solver_setups.push(SolverSetup {
            config: BuiltInMultiStateSolverConfig::SimdIpm(
                SimdIpmSolverSettingsBuilder::default()
                    .parallel()
                    .threads(n_threads)
                    .build(),
            )
            .into(),
            label: format!("threads-{n_threads}"),
        });

        #[cfg(feature = "ipm-ocl")]
        solver_setups.push(SolverSetup {
            config: BuiltInMultiStateSolverConfig::ClIpmF64(
                ClIpmSolverSettingsBuilder::default()
                    .parallel()
                    .threads(n_threads)
                    .build(),
            )
            .into(),
            label: format!("threads-{n_threads}"),
        });
    }

    random_benchmark(
        c,
        "random-models-threads",
        &[20],
        &[5],
        &[256, 32768],
        &solver_setups,
        Some(10),
        SamplingMode::Auto,
        Check::Skip,
    )
}

#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
fn bench_ipm_convergence(c: &mut Criterion) {
    #[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
    const N_THREADS: usize = 0;

    let mut solver_setups = Vec::new();

    for optimality in [1e-3, 1e-4, 1e-5, 1e-6, 1e-7, 1e-8] {
        #[cfg(feature = "ipm-simd")]
        solver_setups.push(SolverSetup {
            config: BuiltInMultiStateSolverConfig::SimdIpm(
                SimdIpmSolverSettingsBuilder::default()
                    .optimality(optimality)
                    .parallel()
                    .threads(N_THREADS)
                    .build(),
            )
            .into(),
            label: format!("opt-tol-{optimality:e}"),
        });
        #[cfg(feature = "ipm-ocl")]
        solver_setups.push(SolverSetup {
            config: BuiltInMultiStateSolverConfig::ClIpmF64(
                ClIpmSolverSettingsBuilder::default()
                    .optimality(optimality)
                    .parallel()
                    .threads(N_THREADS)
                    .build(),
            )
            .into(),
            label: format!("opt-tol-{optimality:e}"),
        });
    }

    random_benchmark(
        c,
        "random-models-ipm-convergence",
        &[20],
        &[5],
        &[256, 32768],
        &solver_setups,
        Some(10),
        SamplingMode::Auto,
        Check::Report,
    )
}

#[cfg(feature = "ipm-ocl")]
fn bench_ocl_chunks(c: &mut Criterion) {
    #[cfg(feature = "ipm-ocl")]
    const N_THREADS: usize = 0;

    let mut solver_setups = Vec::new();

    let num_chunks = vec![1, 2, 4, 8, 16];

    for num_chunks in num_chunks {
        solver_setups.push(SolverSetup {
            config: BuiltInMultiStateSolverConfig::ClIpmF64(
                ClIpmSolverSettingsBuilder::default()
                    .parallel()
                    .threads(N_THREADS)
                    .num_chunks(NonZeroUsize::new(num_chunks).unwrap())
                    .build(),
            )
            .into(),
            label: format!("num-chunks-{num_chunks}"),
        });
    }

    random_benchmark(
        c,
        "random-models-ocl-chunks",
        &[20],
        &[5],
        &[32768],
        &solver_setups,
        Some(10),
        SamplingMode::Auto,
        Check::Skip,
    )
}

#[cfg(not(feature = "ipm-ocl"))]
fn bench_ocl_chunks(_c: &mut Criterion) {}

#[cfg(not(any(feature = "ipm-simd", feature = "ipm-ocl")))]
fn bench_ipm_convergence(_c: &mut Criterion) {}

/// Benchmark a large number of scenarios using various solvers
fn bench_hyper_scenarios(c: &mut Criterion) {
    // Go from largest to smallest
    let scenarios: Vec<usize> = (10..21).map(|p| 2_usize.pow(p)).rev().collect();

    const N_THREADS: usize = 0;

    let solver_setups = vec![
        SolverSetup {
            config: BuiltInSolverConfig::Clp(
                ClpSolverSettingsBuilder::default()
                    .parallel()
                    .threads(N_THREADS)
                    .build(),
            )
            .into(),
            label: "default".to_string(),
        },
        #[cfg(feature = "cbc")]
        SolverSetup {
            config: BuiltInSolverConfig::Cbc(
                CbcSolverSettingsBuilder::default()
                    .parallel()
                    .threads(N_THREADS)
                    .build(),
            )
            .into(),
            label: "default".to_string(),
        },
        #[cfg(feature = "ipm-simd")]
        SolverSetup {
            config: BuiltInMultiStateSolverConfig::SimdIpm(
                SimdIpmSolverSettingsBuilder::default()
                    .parallel()
                    .threads(N_THREADS)
                    .build(),
            )
            .into(),
            label: "default".to_string(),
        },
        #[cfg(feature = "ipm-ocl")]
        SolverSetup {
            config: BuiltInMultiStateSolverConfig::ClIpmF64(
                ClIpmSolverSettingsBuilder::default()
                    .parallel()
                    .threads(N_THREADS)
                    .build(),
            )
            .into(),
            label: "default".to_string(),
        },
    ];

    random_benchmark(
        c,
        "random-models-hyper-scenarios",
        &[20],
        &[5],
        &scenarios,
        &solver_setups,
        Some(10),
        SamplingMode::Auto,
        Check::Skip,
    )
}

/// A short benchmark for use while developing the interior point solvers.
///
/// This covers two sizes of model and two numbers of scenarios with the default settings of
/// the SIMD solver, and of Clp for reference. The OpenCL solver is only run on the smaller
/// model because it is much slower at these numbers of scenarios. Each run is timed ten times.
/// It is meant to finish in a few minutes so it can be run after every change.
fn bench_ipm_dev(c: &mut Criterion) {
    let solver_setups = vec![
        SolverSetup {
            config: BuiltInSolverConfig::Clp(ClpSolverSettings::default()).into(),
            label: "".to_string(),
        },
        #[cfg(feature = "ipm-simd")]
        SolverSetup {
            config: BuiltInMultiStateSolverConfig::SimdIpm(SimdIpmSolverSettings::default()).into(),
            label: "".to_string(),
        },
    ];

    random_benchmark(
        c,
        "random-models-ipm-dev",
        &[20, 50],
        &[5],
        &[64, 256],
        &solver_setups,
        Some(10),
        SamplingMode::Flat,
        DEFAULT_CHECK,
    );

    #[cfg(feature = "ipm-ocl")]
    random_benchmark(
        c,
        "random-models-ipm-dev",
        &[20],
        &[5],
        &[64, 256],
        &[SolverSetup {
            config: BuiltInMultiStateSolverConfig::ClIpmF64(ClIpmSolverSettings::default()).into(),
            label: "".to_string(),
        }],
        Some(10),
        SamplingMode::Flat,
        DEFAULT_CHECK,
    );
}

criterion_group!(
    benches,
    bench_ipm_dev,
    bench_system_size,
    bench_scenarios,
    bench_threads,
    bench_hyper_scenarios,
    bench_ipm_convergence,
    bench_ocl_chunks
);
criterion_main!(benches);
