//! Benchmarks of the SIMD interior point kernel on its own.
//!
//! The linear programs are captured from runs of the random benchmark models; see the
//! `dump_ipm_lps` example in `pywr-core`. Each stage of a solve is timed separately:
//!
//! - `symbolic`: finding the sparsity pattern of the Cholesky factor, without reordering.
//! - `structure`: finding the matrix's structure, which orders the rows and includes the
//!   symbolic stage. This is done once for every solver of the same matrix.
//! - `new`: creating a solver from a structure found already.
//! - `solve`: solving every program in the fixture, four at a time.
//! - `factorise`: one numeric Cholesky factorisation.
//! - `triangular-solve`: one forward and backward substitution.
//!
//! The iterations each fixture takes are printed before the timings, because a change to the
//! algorithm shows there before it shows in the time.
use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use ipm_common::SparseNormalCholeskyIndices;
use ipm_simd::{LpBatch, MatrixStructure, PathFollowingDirectSimdSolver, Tolerances};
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
    )
}

/// The bounds and objective of one group of four programs.
struct LaneGroup {
    num_lps: usize,
    lower: Vec<f64x4>,
    upper: Vec<f64x4>,
    c: Vec<f64x4>,
}

/// Pack the programs into groups of four lanes.
///
/// A final group with fewer than four programs is padded by repeating its last program.
fn pack_lanes(batch: &LpBatch) -> Vec<LaneGroup> {
    let pack = |vectors: &[Vec<f64>], len: usize| -> Vec<f64x4> {
        (0..len)
            .map(|i| {
                f64x4::from(std::array::from_fn::<f64, 4, _>(|lane| {
                    vectors[lane.min(vectors.len() - 1)][i]
                }))
            })
            .collect()
    };
    let lower: Vec<_> = (0..batch.num_lps()).map(|lp| batch.lower(lp)).collect();
    let upper: Vec<_> = (0..batch.num_lps()).map(|lp| batch.upper(lp)).collect();

    lower
        .chunks(4)
        .zip(upper.chunks(4))
        .zip(batch.c.chunks(4))
        .map(|((lower, upper), c)| LaneGroup {
            num_lps: c.len(),
            lower: pack(lower, batch.num_rows),
            upper: pack(upper, batch.num_rows),
            c: pack(c, batch.num_cols),
        })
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

        for group in pack_lanes(batch) {
            let solution = solver.solve(&group.lower, &group.upper, &group.c, &tolerances, MAX_ITERATIONS);
            for status in &solution.status[..group.num_lps] {
                iterations.push(status.iterations);
                failures += usize::from(!status.converged());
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

        group.bench_function(BenchmarkId::new("structure", &batch.name), |bencher| {
            bencher.iter(|| {
                MatrixStructure::new(
                    batch.num_rows,
                    batch.num_cols,
                    black_box(&batch.row_offsets),
                    &batch.col_indices,
                )
            })
        });

        let structure = new_solver(batch).structure().clone();
        group.bench_function(BenchmarkId::new("new", &batch.name), |bencher| {
            bencher.iter(|| PathFollowingDirectSimdSolver::new(black_box(structure.clone())))
        });

        // The numeric stages are measured at the solution of the first group of programs.
        // Their cost does not depend on the iterate, only on the sparsity pattern.
        let mut solver = new_solver(batch);
        let first = &lanes[0];
        solver.solve(&first.lower, &first.upper, &first.c, &tolerances, MAX_ITERATIONS);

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
                    for group in &lanes {
                        let solution = solver.solve(&group.lower, &group.upper, &group.c, &tolerances, MAX_ITERATIONS);
                        black_box(solution.status[0]);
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
