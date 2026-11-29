//! Benchmarks of the OpenCL interior point kernel on its own.
//!
//! The linear programs are captured from runs of the random benchmark models; see the
//! `dump_ipm_lps` example in `pywr-core`. The stages timed are:
//!
//! - `setup`: building a solver, which includes finding the sparsity pattern of the Cholesky
//!   factor and creating the device buffers. Compiling the OpenCL program is not included.
//! - `solve`: solving the fixture's programs as one batch. The fixtures are small, so they are
//!   also repeated to make a batch of a size the device is meant for.
//!
//! The device runs each iteration as a single kernel, so the factorisation cannot be timed
//! apart from the rest of the step here.
//!
//! The iterations each fixture takes are printed before the timings, because a change to the
//! algorithm shows there before it shows in the time.
use criterion::{BenchmarkId, Criterion, SamplingMode, Throughput, criterion_group, criterion_main};
use ipm_common::{InequalityForm, LpBatch};
use ipm_ocl::{GetClProgram, PathFollowingDirectClSolver, Tolerances};
use std::hint::black_box;
use std::num::NonZeroUsize;
use std::path::Path;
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

fn new_solver(
    batch: &LpBatch,
    form: &InequalityForm,
    num_lps: usize,
    queue: &ocl::Queue,
    program: &ocl::Program,
) -> PathFollowingDirectClSolver<f64> {
    PathFollowingDirectClSolver::from_data(
        queue,
        program,
        batch.num_rows,
        batch.num_cols,
        batch.row_offsets.clone(),
        batch.col_indices.clone(),
        batch.values.clone(),
        form.num_inequality_constraints as u32,
        num_lps as u32,
    )
    .expect("Failed to create the OpenCL solver.")
}

/// Lay out the vectors of every program as the kernel expects, repeating the batch `repeats`
/// times. Entry `i` of program `lp` is at `i * num_lps + lp`.
fn interleave(vectors: &[Vec<f64>], len: usize, repeats: usize) -> Vec<f64> {
    let num_lps = vectors.len() * repeats;
    let mut out = vec![0.0; len * num_lps];
    for lp in 0..num_lps {
        let vector = &vectors[lp % vectors.len()];
        for (i, value) in vector.iter().enumerate() {
            out[i * num_lps + lp] = *value;
        }
    }
    out
}

fn bench_kernel(c: &mut Criterion) {
    let fixtures = load_fixtures();

    let platform = ocl::Platform::default();
    let device = ocl::Device::first(platform).expect("Failed to get OpenCL device.");
    let context = ocl::Context::builder()
        .platform(platform)
        .devices(device)
        .build()
        .expect("Failed to create OpenCL context.");
    let program =
        f64::get_cl_program(&context, &device, &Tolerances::default()).expect("Failed to create OpenCL program.");
    let queue = ocl::Queue::new(&context, device, None).expect("Failed to create OpenCL queue.");

    eprintln!(
        "ipm-ocl-kernel device: {}",
        device.name().unwrap_or_else(|_| "unknown".to_string())
    );
    eprintln!("ipm-ocl-kernel iterations (max {MAX_ITERATIONS}):");
    // This kernel does not have ranged rows, so the programs must be `<=` and `=` rows only.
    let forms: Vec<InequalityForm> = fixtures
        .iter()
        .map(|batch| {
            batch
                .inequality_form()
                .expect("The fixture has rows this kernel cannot take.")
        })
        .collect();

    for (batch, form) in fixtures.iter().zip(&forms) {
        let mut solver = new_solver(batch, form, batch.num_lps(), &queue, &program);
        let b = interleave(&form.b, batch.num_rows, 1);
        let obj = interleave(&batch.c, batch.num_cols, 1);
        let solution = solver
            .solve(&queue, &b, &obj, MAX_ITERATIONS)
            .expect("Failed to solve with the OpenCL solver.");

        let total: u32 = solution.status.iter().map(|s| s.iterations).sum();
        eprintln!(
            "  {}: programs={} min={} mean={:.2} max={} failures={}",
            batch.name,
            solution.status.len(),
            solution.status.iter().map(|s| s.iterations).min().unwrap(),
            total as f64 / solution.status.len() as f64,
            solution.status.iter().map(|s| s.iterations).max().unwrap(),
            solution.status.iter().filter(|s| !s.converged()).count(),
        );
    }

    let mut group = c.benchmark_group("ipm-ocl-kernel");
    group.sample_size(10);
    group.sampling_mode(SamplingMode::Flat);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));

    for (batch, form) in fixtures.iter().zip(&forms) {
        group.throughput(Throughput::Elements(1));
        group.bench_function(BenchmarkId::new("setup", &batch.name), |bencher| {
            bencher.iter(|| new_solver(black_box(batch), form, batch.num_lps(), &queue, &program))
        });

        for repeats in REPEATS {
            let num_lps = batch.num_lps() * repeats;
            let b = interleave(&form.b, batch.num_rows, repeats);
            let obj = interleave(&batch.c, batch.num_cols, repeats);
            let mut solver = new_solver(batch, form, num_lps, &queue, &program);

            group.throughput(Throughput::Elements(num_lps as u64));
            group.bench_function(
                BenchmarkId::new("solve", format!("{} * {num_lps}", batch.name)),
                |bencher| {
                    bencher.iter(|| {
                        let solution = solver
                            .solve(&queue, &b, &obj, MAX_ITERATIONS)
                            .expect("Failed to solve with the OpenCL solver.");
                        black_box(solution.status.len())
                    })
                },
            );
        }
    }

    group.finish();
}

criterion_group!(benches, bench_kernel);
criterion_main!(benches);
