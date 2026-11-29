//! Benchmarks of the OpenCL interior point kernel on its own.
//!
//! The linear programs are captured from runs of the random benchmark models; see the
//! `dump_ipm_lps` example in `pywr-core`. The stages timed are:
//!
//! - `new`: creating a solver from a structure found already, which creates the device buffers.
//! - `solve`: solving the fixture's programs together. The fixtures are small, so they are also
//!   repeated to make a batch of a size the device is meant for.
//!
//! Finding the structure is the same as for the SIMD kernel and is timed there.
//!
//! The iterations each fixture takes are printed before the timings, because a change to the
//! algorithm shows there before it shows in the time.
use criterion::{BenchmarkId, Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use ipm_ocl::{
    LpBatch, MatrixStructure, PredictorCorrectorClSolver, Tolerances, build_program, interleave, solve_batch,
};
use std::hint::black_box;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();
/// The number of times each fixture is repeated to make a batch.
const REPEATS: [usize; 2] = [1, 64];

fn load_fixtures() -> Vec<LpBatch> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let fixtures = LpBatch::read_json_dir(&dir).expect("Failed to read the linear program fixtures.");
    assert!(!fixtures.is_empty(), "No fixtures found in {}", dir.display());
    fixtures
}

fn bench_kernel(c: &mut Criterion) {
    let fixtures = load_fixtures();
    let tolerances = Tolerances::default();

    let platform = ocl::Platform::default();
    let device = ocl::Device::first(platform).expect("Failed to get OpenCL device.");
    let context = ocl::Context::builder()
        .platform(platform)
        .devices(device)
        .build()
        .expect("Failed to create OpenCL context.");
    let program = build_program::<f64>(&context, &device).expect("Failed to create OpenCL program.");
    let queue = ocl::Queue::new(&context, device, None).expect("Failed to create OpenCL queue.");

    eprintln!(
        "ipm-ocl-kernel device: {}",
        device.name().unwrap_or_else(|_| "unknown".to_string())
    );
    eprintln!("ipm-ocl-kernel iterations (max {MAX_ITERATIONS}):");
    for batch in &fixtures {
        let results = solve_batch::<f64>(&queue, &program, batch, 1, &tolerances, MAX_ITERATIONS)
            .expect("Failed to solve with the OpenCL solver.");
        let iterations: Vec<u32> = results.iter().map(|(_, s)| s.iterations).collect();
        let total: u32 = iterations.iter().sum();
        eprintln!(
            "  {}: programs={} min={} mean={:.2} max={} failures={}",
            batch.name,
            iterations.len(),
            iterations.iter().min().unwrap(),
            total as f64 / iterations.len() as f64,
            iterations.iter().max().unwrap(),
            results.iter().filter(|(_, s)| !s.converged()).count(),
        );
    }

    let mut group = c.benchmark_group("ipm-ocl-kernel");
    group.sample_size(10);
    group.sampling_mode(SamplingMode::Flat);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));

    for batch in &fixtures {
        let structure = Arc::new(MatrixStructure::new(
            batch.num_rows,
            batch.num_cols,
            &batch.row_offsets,
            &batch.col_indices,
        ));

        group.throughput(Throughput::Elements(1));
        group.bench_function(BenchmarkId::new("new", &batch.name), |bencher| {
            bencher.iter(|| {
                PredictorCorrectorClSolver::<f64>::new(&queue, &program, black_box(structure.clone()), batch.num_lps())
                    .expect("Failed to create the OpenCL solver.")
            })
        });

        for repeats in REPEATS {
            let num_lps = batch.num_lps() * repeats;
            let mut solver = PredictorCorrectorClSolver::<f64>::from_data(
                &queue,
                &program,
                batch.num_rows,
                batch.num_cols,
                &batch.row_offsets,
                &batch.col_indices,
                &batch.values,
                num_lps,
            )
            .expect("Failed to create the OpenCL solver.");
            let n = batch.num_lps();
            let lower = interleave::<f64>(n, batch.num_rows, repeats, |lp| batch.lower(lp));
            let upper = interleave::<f64>(n, batch.num_rows, repeats, |lp| batch.upper(lp));
            let obj = interleave::<f64>(n, batch.num_cols, repeats, |lp| batch.c[lp].clone());

            group.throughput(Throughput::Elements(num_lps as u64));
            group.bench_function(
                BenchmarkId::new("solve", format!("{} * {num_lps}", batch.name)),
                |bencher| {
                    bencher.iter(|| {
                        let solution = solver
                            .solve(&queue, &lower, &upper, &obj, &tolerances, MAX_ITERATIONS)
                            .expect("Failed to solve with the OpenCL solver.");
                        black_box(solution.status[0])
                    })
                },
            );
        }
    }

    group.finish();
}

criterion_group!(benches, bench_kernel);
criterion_main!(benches);
