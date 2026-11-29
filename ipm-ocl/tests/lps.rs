//! Tests of the OpenCL interior point kernel on linear programs with known answers.
//!
//! These need an OpenCL device. They mirror the tests of the SIMD kernel, whose method this is a
//! port of; the device must reach the same answers.
use ipm_ocl::{
    LpBatch, LpOutcome, LpStatus, PredictorCorrectorClSolver, ProgramOptions, Tolerances, build_program,
    build_program_with_options, solve_batch,
};
use std::num::NonZeroUsize;
use std::path::Path;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();
const INF: f64 = f64::INFINITY;

struct Device {
    queue: ocl::Queue,
    program: ocl::Program,
}

fn device() -> Device {
    let platform = ocl::Platform::default();
    let device = ocl::Device::first(platform).expect("Failed to get OpenCL device.");
    let context = ocl::Context::builder()
        .platform(platform)
        .devices(device)
        .build()
        .expect("Failed to create OpenCL context.");
    let program = build_program::<f64>(&context, &device).expect("Failed to build the OpenCL program.");
    let queue = ocl::Queue::new(&context, device, None).expect("Failed to create OpenCL queue.");
    Device { queue, program }
}

/// A linear program given by its dense rows.
struct Lp {
    rows: Vec<Vec<f64>>,
    c: Vec<f64>,
}

impl Lp {
    /// Solve the program once for each set of `(lower, upper)` bounds on its rows, all together.
    fn solve_all(&self, bounds: &[Vec<(f64, f64)>]) -> Vec<(Vec<f64>, LpStatus)> {
        let device = device();
        let n = bounds.len();
        let (mut row_offsets, mut col_indices, mut values) = (vec![0], Vec::new(), Vec::new());
        for row in &self.rows {
            for (col, &value) in row.iter().enumerate() {
                if value != 0.0 {
                    col_indices.push(col);
                    values.push(value);
                }
            }
            row_offsets.push(col_indices.len());
        }

        let mut solver = PredictorCorrectorClSolver::<f64>::from_data(
            &device.queue,
            &device.program,
            self.rows.len(),
            self.c.len(),
            &row_offsets,
            &col_indices,
            &values,
            n,
        )
        .expect("Failed to create the OpenCL solver.");

        let interleave = |f: &dyn Fn(&(f64, f64)) -> f64| -> Vec<f64> {
            (0..self.rows.len())
                .flat_map(|row| bounds.iter().map(move |b| f(&b[row])))
                .collect()
        };
        let lower = interleave(&|b| b.0);
        let upper = interleave(&|b| b.1);
        let c: Vec<f64> = self.c.iter().flat_map(|&v| std::iter::repeat_n(v, n)).collect();

        let solution = solver
            .solve(
                &device.queue,
                &lower,
                &upper,
                &c,
                &Tolerances::default(),
                MAX_ITERATIONS,
            )
            .expect("Failed to solve with the OpenCL solver.");
        (0..n)
            .map(|lp| {
                let x = (0..self.c.len()).map(|col| solution.x[col * n + lp]).collect();
                (x, solution.status[lp])
            })
            .collect()
    }

    fn solve(&self, bounds: &[(f64, f64)]) -> (Vec<f64>, LpStatus) {
        self.solve_all(&[bounds.to_vec()]).remove(0)
    }
}

fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

fn two_column_lp(c: [f64; 2]) -> Lp {
    Lp {
        rows: vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, 1.0]],
        c: c.to_vec(),
    }
}

#[test]
fn row_kinds() {
    let lp = two_column_lp([2.0, 1.0]);
    let solutions = lp.solve_all(&[
        // Upper bounds only.
        vec![(-INF, 4.0), (-INF, 3.0), (-INF, 5.0)],
        // An equality.
        vec![(-INF, 4.0), (-INF, 3.0), (5.0, 5.0)],
        // A free row.
        vec![(-INF, 4.0), (-INF, 3.0), (-INF, INF)],
        // A ranged row.
        vec![(-INF, 1.0), (-INF, 3.0), (3.5, 6.0)],
        // A lower bound only.
        vec![(2.0, INF), (-INF, 3.0), (-INF, 10.0)],
    ]);

    let expected = [[4.0, 1.0], [4.0, 1.0], [4.0, 3.0], [1.0, 3.0], [10.0, 0.0]];
    for (k, ((x, status), expected)) in solutions.iter().zip(expected).enumerate() {
        assert!(status.converged(), "program {k}: {status:?}");
        assert_close(x[0], expected[0], 1e-5);
        assert_close(x[1], expected[1], 1e-5);
    }
}

#[test]
fn storage_nodes() {
    let lp = Lp {
        rows: vec![vec![1.0], vec![-1.0]],
        c: vec![10.0],
    };
    let solutions = lp.solve_all(&[
        vec![(-INF, 10.0), (-100.0, 0.0)],
        vec![(-INF, 10.0), (-4.0, 96.0)],
        vec![(-INF, 10.0), (-0.0, 100.0)],
        vec![(-INF, 10.0), (-10.000000029325667, 89.99999997067434)],
        // Drifted below empty by rounding error.
        vec![(-INF, 10.0), (1.1312906167404435e-10, 100.00000000011313)],
    ]);
    let expected = [10.0, 4.0, 0.0, 10.0, 0.0];
    for (k, ((x, status), expected)) in solutions.iter().zip(expected).enumerate() {
        assert!(status.converged(), "program {k}: {status:?}");
        assert_close(x[0], expected, 1e-6);
    }
}

#[test]
fn two_rows_on_one_column() {
    let lp = Lp {
        rows: vec![vec![1.0], vec![1.0]],
        c: vec![10.0],
    };
    let (x, status) = lp.solve(&[(0.0, 313.0), (0.0, 15.0)]);
    assert!(status.converged(), "{status:?}");
    assert_close(x[0], 15.0, 1e-6);
}

#[test]
fn repeated_equality_row() {
    let lp = Lp {
        rows: vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, -1.0], vec![1.0, -1.0]],
        c: vec![0.0, 1.0],
    };
    let (x, status) = lp.solve(&[(-INF, 5.0), (-INF, 8.0), (0.0, 0.0), (0.0, 0.0)]);
    assert!(status.converged(), "{status:?}");
    assert_close(x[0], 5.0, 1e-6);
    assert_close(x[1], 5.0, 1e-6);
}

#[test]
fn infeasible_and_unbounded() {
    let lp = two_column_lp([2.0, 1.0]);
    let solutions = lp.solve_all(&[
        vec![(-INF, -1.0), (-INF, 3.0), (-INF, 5.0)],
        vec![(-INF, 4.0), (-INF, 3.0), (-INF, 5.0)],
    ]);
    assert_eq!(solutions[0].1.outcome, LpOutcome::PrimalInfeasible);
    // The infeasible program does not stop the other reaching its solution.
    assert!(solutions[1].1.converged());
    assert_close(solutions[1].0[0], 4.0, 1e-6);

    let lp = Lp {
        rows: vec![vec![1.0, 0.0]],
        c: vec![1.0, 1.0],
    };
    let (_, status) = lp.solve(&[(-INF, 4.0)]);
    assert_eq!(status.outcome, LpOutcome::DualInfeasible);
}

/// The matrices can differ between programs.
#[test]
fn matrix_values_differ_between_programs() {
    let device = device();
    let lp = two_column_lp([2.0, 1.0]);
    let factors = [1.0, 0.5, 3.0, 0.0];
    let n = factors.len();
    let mut solver = PredictorCorrectorClSolver::<f64>::from_data(
        &device.queue,
        &device.program,
        3,
        2,
        &[0, 1, 2, 4],
        &[0, 1, 0, 1],
        &[1.0, 1.0, 1.0, 1.0],
        n,
    )
    .unwrap();
    let mut values = vec![1.0; 4 * n];
    values[2 * n..3 * n].copy_from_slice(&factors);
    solver.set_matrix_values(&values).unwrap();

    let lower = vec![-INF; 3 * n];
    let upper: Vec<f64> = [4.0, 3.0, 5.0]
        .iter()
        .flat_map(|&u| std::iter::repeat_n(u, n))
        .collect();
    let c: Vec<f64> = lp.c.iter().flat_map(|&v| std::iter::repeat_n(v, n)).collect();
    let solution = solver
        .solve(
            &device.queue,
            &lower,
            &upper,
            &c,
            &Tolerances::default(),
            MAX_ITERATIONS,
        )
        .unwrap();

    let expected = [[4.0, 1.0], [4.0, 3.0], [2.0 / 3.0, 3.0], [4.0, 3.0]];
    for (lp, expected) in expected.iter().enumerate() {
        assert!(solution.status[lp].converged(), "program {lp}");
        assert_close(solution.x[lp], expected[0], 1e-6);
        assert_close(solution.x[n + lp], expected[1], 1e-6);
    }
}

/// The programs captured from the random benchmark models, and two hard ones found among them,
/// reach the objective Clp found or the SIMD kernel's.
#[test]
fn captured_programs() {
    let device = device();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let mut batches = LpBatch::read_json_dir(&fixtures).expect("Failed to read the linear program fixtures.");
    assert!(!batches.is_empty());
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-simd/tests/data");
    batches.extend(LpBatch::read_json_dir(&data).expect("Failed to read the linear programs."));

    for batch in &batches {
        let results = solve_batch::<f64>(
            &device.queue,
            &device.program,
            batch,
            1,
            &Tolerances::default(),
            MAX_ITERATIONS,
        )
        .expect("Failed to solve with the OpenCL solver.");

        for (lp, (objective, status)) in results.iter().enumerate() {
            assert!(status.converged(), "{}: program {lp}: {status:?}", batch.name);
            if let Some(&reference) = batch.reference_objective.get(lp) {
                assert!(
                    (objective - reference).abs() <= 1e-6 * reference.abs().max(1.0),
                    "{}: program {lp} has objective {objective} but the reference is {reference}",
                    batch.name
                );
            }
        }
    }
}

/// Single precision reaches its looser tolerances on the captured programs, with division and
/// square roots rounded as the device likes or exactly.
#[test]
fn single_precision() {
    let platform = ocl::Platform::default();
    let device = ocl::Device::first(platform).unwrap();
    let context = ocl::Context::builder()
        .platform(platform)
        .devices(device)
        .build()
        .unwrap();
    let queue = ocl::Queue::new(&context, device, None).unwrap();

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    for (exact_divide_sqrt, batch) in [false, true].into_iter().flat_map(|exact| {
        LpBatch::read_json_dir(&fixtures)
            .unwrap()
            .into_iter()
            .map(move |b| (exact, b))
    }) {
        let options = ProgramOptions { exact_divide_sqrt };
        let program = build_program_with_options::<f32>(&context, &device, &options)
            .expect("Failed to build the OpenCL program.");
        let results = solve_batch::<f32>(
            &queue,
            &program,
            &batch,
            1,
            &Tolerances::single_precision(),
            MAX_ITERATIONS,
        )
        .unwrap();
        for (lp, (objective, status)) in results.iter().enumerate() {
            assert!(status.converged(), "{}: program {lp}: {status:?}", batch.name);
            let reference = batch.reference_objective[lp];
            assert!(
                (objective - reference).abs() <= 1e-4 * reference.abs().max(1.0),
                "{}: program {lp} has objective {objective} but the reference is {reference}",
                batch.name
            );
        }
    }
}
