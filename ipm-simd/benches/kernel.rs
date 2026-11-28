//! Benchmarks of the SIMD interior point kernel on its own.
//!
//! The linear programs are captured from runs of the random benchmark models; see the
//! `dump_ipm_lps` example in `pywr-core`. Each stage of a solve is timed separately:
//!
//! - `symbolic`: finding the sparsity pattern of the Cholesky factor.
//! - `setup`: building a solver, which includes the symbolic stage.
//! - `solve`: solving every program in the fixture, four at a time.
//! - `factorise`: one numeric Cholesky factorisation.
//! - `triangular-solve`: one forward and backward substitution.
//!
//! The iterations each fixture takes are printed before the timings, because a change to the
//! algorithm shows there before it shows in the time.
use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use ipm_common::SparseNormalCholeskyIndices;
use ipm_simd::{LpBatch, PathFollowingDirectSimdSolver, Tolerances};
use std::hint::black_box;
use std::num::NonZeroUsize;
use std::path::Path;
use std::time::Duration;
use wide::f64x4;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();

fn load_fixtures() -> Vec<LpBatch> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let fixtures = LpBatch::read_json_dir(&dir).expect("Failed to read the linear program fixtures.");
    assert!(!fixtures.is_empty(), "No fixtures found in {}", dir.display());
    fixtures
}

fn new_solver(batch: &LpBatch) -> PathFollowingDirectSimdSolver {
    PathFollowingDirectSimdSolver::from_data(
        batch.num_rows,
        batch.num_cols,
        batch.row_offsets.clone(),
        batch.col_indices.clone(),
        batch.values.clone(),
        batch.num_inequality_constraints,
    )
}

/// Pack the programs into groups of four lanes.
///
/// Returns the number of programs in each group with its `b` and `c`. A final group with
/// fewer than four programs is padded by repeating its last program.
fn pack_lanes(batch: &LpBatch) -> Vec<(usize, Vec<f64x4>, Vec<f64x4>)> {
    let pack = |vectors: &[Vec<f64>], len: usize| -> Vec<f64x4> {
        (0..len)
            .map(|i| {
                let mut lanes = [vectors[vectors.len() - 1][i]; 4];
                for (lane, vector) in lanes.iter_mut().zip(vectors) {
                    *lane = vector[i];
                }
                f64x4::from(lanes)
            })
            .collect()
    };

    batch
        .b
        .chunks(4)
        .zip(batch.c.chunks(4))
        .map(|(b, c)| (b.len(), pack(b, batch.num_rows), pack(c, batch.num_cols)))
        .collect()
}

/// Print the iterations taken to solve each fixture.
fn report_iterations(fixtures: &[LpBatch]) {
    let tolerances = Tolerances::default();

    eprintln!("ipm-simd-kernel iterations (max {MAX_ITERATIONS}):");
    for batch in fixtures {
        let mut solver = new_solver(batch);
        let mut iterations = Vec::with_capacity(batch.num_lps());
        let mut failures = 0;

        for (num_lps, b, c) in pack_lanes(batch) {
            let solution = solver.solve(&b, &c, &tolerances, MAX_ITERATIONS);
            for status in &solution.status[..num_lps] {
                iterations.push(status.iterations);
                failures += usize::from(!status.converged);
            }
        }

        let total: u32 = iterations.iter().sum();
        eprintln!(
            "  {}: programs={} min={} mean={:.2} max={} failures={}",
            batch.name,
            iterations.len(),
            iterations.iter().min().unwrap(),
            total as f64 / iterations.len() as f64,
            iterations.iter().max().unwrap(),
            failures,
        );
    }
}

fn bench_kernel(c: &mut Criterion) {
    let fixtures = load_fixtures();
    report_iterations(&fixtures);

    let tolerances = Tolerances::default();
    let mut group = c.benchmark_group("ipm-simd-kernel");
    // These are short, steady routines, so little time is needed to measure each one.
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));

    for batch in &fixtures {
        let matrix = batch.matrix();
        let lanes = pack_lanes(batch);

        group.throughput(Throughput::Elements(1));

        group.bench_function(BenchmarkId::new("symbolic", &batch.name), |bencher| {
            bencher.iter(|| SparseNormalCholeskyIndices::from_matrix(black_box(&matrix)))
        });

        group.bench_function(BenchmarkId::new("setup", &batch.name), |bencher| {
            bencher.iter(|| new_solver(black_box(batch)))
        });

        // The numeric stages are measured at the solution of the first group of programs.
        // Their cost does not depend on the iterate, only on the sparsity pattern.
        let mut solver = new_solver(batch);
        let (_, b0, c0) = &lanes[0];
        solver.solve(b0, c0, &tolerances, MAX_ITERATIONS);

        group.bench_function(BenchmarkId::new("factorise", &batch.name), |bencher| {
            bencher.iter(|| solver.refactorise())
        });

        group.bench_function(BenchmarkId::new("triangular-solve", &batch.name), |bencher| {
            bencher.iter(|| solver.resolve())
        });

        group.throughput(Throughput::Elements(batch.num_lps() as u64));

        group.bench_function(BenchmarkId::new("solve", &batch.name), |bencher| {
            bencher.iter_batched_ref(
                || new_solver(batch),
                |solver| {
                    for (_, b, c) in &lanes {
                        black_box(solver.solve(b, c, &tolerances, MAX_ITERATIONS).status);
                    }
                },
                BatchSize::LargeInput,
            )
        });
    }

    group.finish();
}

criterion_group!(benches, bench_kernel);
criterion_main!(benches);
