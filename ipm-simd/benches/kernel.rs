//! Benchmarks of the SIMD interior point kernel on its own.
//!
//! The linear programs are captured from runs of the random benchmark models; see the
//! `dump_ipm_lps` example in `pywr-core`. Each stage of a solve is timed separately:
//!
//! - `symbolic`: finding the pattern of the Cholesky factor, without reordering.
//! - `structure`: finding the matrix's structure, which orders the rows and includes the
//!   symbolic stage. This is done once for every solver of the same matrix.
//! - `new`: creating a solver from a structure found already.
//! - `solve`: solving every program in the fixture, [`LANES`] at a time, in double precision
//!   with the best SIMD instructions the CPU has. `solve-baseline` is the same with the
//!   baseline instructions of the target (SSE2 on x86-64), and `solve-f32` is in single
//!   precision.
//! - `factorise`: one numeric Cholesky factorisation.
//! - `triangular-solve`: one forward and backward substitution.
//!
//! The iterations each fixture takes are printed before the timings, because a change to the
//! algorithm shows there before it shows in the time.
use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use ipm_common::CholeskyPattern;
use ipm_simd::{LANES, Level, LpBatch, MatrixStructure, PathFollowingDirectSolver, Real, Tolerances};
use std::hint::black_box;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();

fn load_fixtures() -> Vec<LpBatch> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let fixtures = LpBatch::read_json_dir(&dir).expect("Failed to read the linear program fixtures.");
    assert!(!fixtures.is_empty(), "No fixtures found in {}", dir.display());
    fixtures
}

fn new_solver<R: Real>(batch: &LpBatch, level: Level) -> PathFollowingDirectSolver<R> {
    let structure = MatrixStructure::new(batch.num_rows, batch.num_cols, &batch.row_offsets, &batch.col_indices);
    let mut solver = PathFollowingDirectSolver::with_level(level, Arc::new(structure));
    let values: Vec<[R; LANES]> = batch.values.iter().map(|&v| [R::from_f64(v); LANES]).collect();
    solver.set_matrix_values(&values);
    solver
}

/// The bounds and objective of one group of [`LANES`] programs.
struct LaneGroup<R> {
    num_lps: usize,
    lower: Vec<[R; LANES]>,
    upper: Vec<[R; LANES]>,
    c: Vec<[R; LANES]>,
}

/// Pack the programs into groups of [`LANES`].
///
/// A final group with too few programs is padded by repeating its last program.
fn pack_lanes<R: Real>(batch: &LpBatch) -> Vec<LaneGroup<R>> {
    let pack = |vectors: &[Vec<f64>], len: usize| -> Vec<[R; LANES]> {
        (0..len)
            .map(|i| std::array::from_fn(|lane| R::from_f64(vectors[lane.min(vectors.len() - 1)][i])))
            .collect()
    };
    let lower: Vec<_> = (0..batch.num_lps()).map(|lp| batch.lower(lp)).collect();
    let upper: Vec<_> = (0..batch.num_lps()).map(|lp| batch.upper(lp)).collect();

    lower
        .chunks(LANES)
        .zip(upper.chunks(LANES))
        .zip(batch.c.chunks(LANES))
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
        let mut solver = new_solver::<f64>(batch, Level::new());
        let mut iterations = Vec::with_capacity(batch.num_lps());
        let mut failures = 0;

        for group in pack_lanes::<f64>(batch) {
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
    let single = Tolerances::single_precision();
    let mut group = c.benchmark_group("ipm-simd-kernel");
    // These are short, steady routines, so little time is needed to measure each one.
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(2));

    for batch in &fixtures {
        let matrix = batch.matrix();
        let lanes = pack_lanes::<f64>(batch);
        let lanes_f32 = pack_lanes::<f32>(batch);

        group.throughput(Throughput::Elements(1));

        group.bench_function(BenchmarkId::new("symbolic", &batch.name), |bencher| {
            bencher.iter(|| CholeskyPattern::from_matrix(black_box(&matrix)))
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

        let structure = new_solver::<f64>(batch, Level::new()).structure().clone();
        group.bench_function(BenchmarkId::new("new", &batch.name), |bencher| {
            bencher.iter(|| PathFollowingDirectSolver::<f64>::new(black_box(structure.clone())))
        });

        // The numeric stages are measured at the solution of the first group of programs.
        // Their cost does not depend on the iterate, only on the sparsity pattern.
        let mut solver = new_solver::<f64>(batch, Level::new());
        let first = &lanes[0];
        solver.solve(&first.lower, &first.upper, &first.c, &tolerances, MAX_ITERATIONS);

        group.bench_function(BenchmarkId::new("factorise", &batch.name), |bencher| {
            bencher.iter(|| solver.refactorise())
        });

        group.bench_function(BenchmarkId::new("triangular-solve", &batch.name), |bencher| {
            bencher.iter(|| solver.resolve())
        });

        group.throughput(Throughput::Elements(batch.num_lps() as u64));

        let levels = [("solve", Level::new()), ("solve-baseline", Level::baseline())];
        for (name, level) in levels {
            group.bench_function(BenchmarkId::new(name, &batch.name), |bencher| {
                bencher.iter_batched_ref(
                    || new_solver::<f64>(batch, level),
                    |solver| {
                        for group in &lanes {
                            let solution =
                                solver.solve(&group.lower, &group.upper, &group.c, &tolerances, MAX_ITERATIONS);
                            black_box(solution.status[0]);
                        }
                    },
                    BatchSize::LargeInput,
                )
            });
        }

        group.bench_function(BenchmarkId::new("solve-f32", &batch.name), |bencher| {
            bencher.iter_batched_ref(
                || new_solver::<f32>(batch, Level::new()),
                |solver| {
                    for group in &lanes_f32 {
                        let solution = solver.solve(&group.lower, &group.upper, &group.c, &single, MAX_ITERATIONS);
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
