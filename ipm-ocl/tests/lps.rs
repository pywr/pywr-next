//! Tests of the OpenCL interior point kernel on linear programs with known answers.
//!
//! These need an OpenCL device. The kernel shares its algorithm with the SIMD kernel, whose
//! tests cover the small cases; this checks the device reaches the same answers.
use ipm_ocl::{GetClProgram, LpBatch, PathFollowingDirectClSolver, Tolerances};
use std::num::NonZeroUsize;
use std::path::Path;

const MAX_ITERATIONS: NonZeroUsize = NonZeroUsize::new(200).unwrap();

/// Lay out the vectors of every program as the kernel expects: entry `i` of program `lp` is at
/// `i * num_lps + lp`.
fn interleave(vectors: &[Vec<f64>], len: usize) -> Vec<f64> {
    let num_lps = vectors.len();
    let mut out = vec![0.0; len * num_lps];
    for (lp, vector) in vectors.iter().enumerate() {
        for (i, value) in vector.iter().enumerate() {
            out[i * num_lps + lp] = *value;
        }
    }
    out
}

/// The programs captured from the random benchmark models reach the objective Clp found.
#[test]
fn fixtures_match_reference_objective() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ipm-common/fixtures");
    let fixtures = LpBatch::read_json_dir(&dir).expect("Failed to read the linear program fixtures.");
    assert!(!fixtures.is_empty(), "No fixtures found in {}", dir.display());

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

    for batch in &fixtures {
        let num_lps = batch.num_lps();
        assert_eq!(batch.reference_objective.len(), num_lps);
        // This kernel does not have ranged rows, so the programs must be `<=` and `=` rows only.
        let form = batch
            .inequality_form()
            .expect("The fixture has rows this kernel cannot take.");

        let mut solver = PathFollowingDirectClSolver::<f64>::from_data(
            &queue,
            &program,
            batch.num_rows,
            batch.num_cols,
            batch.row_offsets.clone(),
            batch.col_indices.clone(),
            batch.values.clone(),
            form.num_inequality_constraints as u32,
            num_lps as u32,
        )
        .expect("Failed to create the OpenCL solver.");

        let b = interleave(&form.b, batch.num_rows);
        let c = interleave(&batch.c, batch.num_cols);
        let solution = solver
            .solve(&queue, &b, &c, MAX_ITERATIONS)
            .expect("Failed to solve with the OpenCL solver.");

        for lp in 0..num_lps {
            assert!(
                solution.status[lp].converged(),
                "{}: program {lp} did not converge",
                batch.name
            );
            assert!(solution.status[lp].iterations > 0);

            let objective: f64 = (0..batch.num_cols)
                .map(|col| solution.x[col * num_lps + lp] * batch.c[lp][col])
                .sum();
            let reference = batch.reference_objective[lp];
            assert!(
                (objective - reference).abs() <= 1e-6 * reference.abs().max(1.0),
                "{}: program {lp} has objective {objective} but the reference is {reference}",
                batch.name
            );
        }
    }
}
