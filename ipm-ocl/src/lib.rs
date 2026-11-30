//! An interior point solver for many linear programs that share a constraint matrix, on an
//! OpenCL device.
//!
//! This is a port of the predictor-corrector method of the `ipm-simd` crate, where the method is
//! described. Each work item of the device solves one program. The programs are given together,
//! with each vector interleaved: entry `i` of program `lp` is at `i * num_lps + lp`.
pub use ipm_common::{LpBatch, LpOutcome, LpStatus, MatrixStructure};
use std::num::NonZeroUsize;
use std::sync::Arc;

/// The tolerances a solution must meet; see the `ipm-simd` crate for what each measures.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Tolerances {
    pub primal_feasibility: f64,
    pub dual_feasibility: f64,
    pub optimality: f64,
}

impl Tolerances {
    /// Tolerances that single precision can meet.
    pub fn single_precision() -> Self {
        Self {
            primal_feasibility: 1e-5,
            dual_feasibility: 1e-5,
            optimality: 1e-6,
        }
    }
}

impl Default for Tolerances {
    /// The same as the `ipm-simd` crate's, for double precision.
    fn default() -> Self {
        Self {
            primal_feasibility: 1e-8,
            dual_feasibility: 1e-8,
            optimality: 1e-10,
        }
    }
}

/// A floating point type the kernel can be compiled for.
pub trait ClReal: ocl::OclPrm + Copy + Default + PartialEq {
    /// Definitions that precede the kernel's source.
    const HEADER: &'static str;
    /// Options for the OpenCL compiler.
    const COMPILER_OPTIONS: &'static str;

    fn from_f64(value: f64) -> Self;
}

impl ClReal for f64 {
    const HEADER: &'static str = "#pragma OPENCL EXTENSION cl_khr_fp64 : enable
#define REAL double
#define REAL_MIN_POSITIVE DBL_MIN
#define HUGE_DIAGONAL 1e100
#define SKIPPED_PIVOT 1e128
";
    const COMPILER_OPTIONS: &'static str = "";

    fn from_f64(value: f64) -> Self {
        value
    }
}

impl ClReal for f32 {
    const HEADER: &'static str = "#define REAL float
#define REAL_MIN_POSITIVE FLT_MIN
#define HUGE_DIAGONAL 1e30f
#define SKIPPED_PIVOT 1e30f
";
    // Literals such as `0.995` are otherwise double precision, which the device may not have.
    const COMPILER_OPTIONS: &'static str = "-cl-single-precision-constant";

    fn from_f64(value: f64) -> Self {
        value as f32
    }
}

/// Options for compiling the kernel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgramOptions {
    /// Round single precision division and square roots exactly.
    ///
    /// OpenCL allows these to be a few units in the last place out, and devices use that for
    /// speed. In single precision that rounding error is enough to change how a solve goes, so
    /// with this the results are closer to those of the SIMD solver, which rounds exactly; on one
    /// device it cost about 3% of the time. Double precision is always rounded exactly.
    pub exact_divide_sqrt: bool,
}

/// Compile the kernel for the type `T`, with the default options.
///
/// More options for the compiler can be given in the environment variable `CLIPM_COMPILER_OPTS`.
pub fn build_program<T: ClReal>(context: &ocl::Context, device: &ocl::Device) -> ocl::Result<ocl::Program> {
    build_program_with_options::<T>(context, device, &ProgramOptions::default())
}

/// Compile the kernel for the type `T`.
///
/// More options for the compiler can be given in the environment variable `CLIPM_COMPILER_OPTS`.
pub fn build_program_with_options<T: ClReal>(
    context: &ocl::Context,
    device: &ocl::Device,
    options: &ProgramOptions,
) -> ocl::Result<ocl::Program> {
    let src = [T::HEADER, include_str!("predictor_corrector.cl")].join("\n");
    let extra = std::env::var("CLIPM_COMPILER_OPTS").unwrap_or_default();
    let exact = if options.exact_divide_sqrt {
        "-cl-fp32-correctly-rounded-divide-sqrt"
    } else {
        ""
    };

    ocl::Program::builder()
        .cmplr_opt(format!("{} {exact} {extra}", T::COMPILER_OPTIONS))
        .devices(device)
        .src(src)
        .build(context)
}

/// The number of steps each call of the kernel may take before the host checks whether every
/// program has stopped.
const STEPS_PER_CALL: usize = 8;

// The layout of the kernel's buffers; see `predictor_corrector.cl`.
const NUM_COL_VECTORS: usize = 14;
const NUM_ROW_VECTORS: usize = 34;
const NUM_LP_REALS: usize = 3;
const NUM_LP_UINTS: usize = 3;
const STATUS: usize = 0;
const ITERATIONS: usize = 2;

/// The result of solving every program.
pub struct ClSolution<'a, T> {
    /// The value of each column of each program; column `j` of program `lp` is at
    /// `j * num_lps + lp`.
    pub x: &'a [T],
    /// The status of each program.
    pub status: &'a [LpStatus],
}

/// A buffer on the device, copied from the host, with at least one entry: OpenCL does not allow
/// empty buffers.
fn index_buffer(queue: &ocl::Queue, values: &[usize]) -> ocl::Result<ocl::Buffer<u32>> {
    let mut values: Vec<u32> = values
        .iter()
        .map(|&v| v.try_into().expect("An index is too large for the device."))
        .collect();
    if values.is_empty() {
        values.push(0);
    }
    ocl::Buffer::<u32>::builder()
        .queue(queue.clone())
        .flags(ocl::flags::MEM_READ_ONLY)
        .copy_host_slice(&values)
        .len(values.len())
        .build()
}

fn work_buffer<T: ocl::OclPrm>(queue: &ocl::Queue, len: usize) -> ocl::Result<ocl::Buffer<T>> {
    ocl::Buffer::<T>::builder()
        .queue(queue.clone())
        .flags(ocl::flags::MEM_READ_WRITE)
        .len(len.max(1))
        .build()
}

/// A predictor-corrector interior point solver for many programs at once on an OpenCL device.
///
/// It solves, for each program,
///
/// ```text
/// maximise c.x  subject to  l <= Ax <= u,  x >= 0
/// ```
///
/// where the programs share the entries of `A` but may have different values, bounds and
/// objectives. A bound of 1e20 or more in magnitude is no bound, and a row with equal bounds is an
/// equality.
pub struct PredictorCorrectorClSolver<T: ClReal> {
    structure: Arc<MatrixStructure>,
    num_lps: usize,
    adata: ocl::Buffer<T>,
    cols: ocl::Buffer<T>,
    c: ocl::Buffer<T>,
    lower: ocl::Buffer<T>,
    upper: ocl::Buffer<T>,
    lp_uints: ocl::Buffer<u32>,
    init: ocl::Kernel,
    steps: ocl::Kernel,
    // Host copies, in the device's order.
    values: Vec<T>,
    row_lower: Vec<T>,
    row_upper: Vec<T>,
    uints: Vec<u32>,
    solution: Vec<T>,
    status: Vec<LpStatus>,
}

impl<T: ClReal> PredictorCorrectorClSolver<T> {
    /// Create a solver for `num_lps` programs whose matrices have the given structure. Every value
    /// of the matrices is zero until [`Self::set_matrix_values`] is called.
    pub fn new(
        queue: &ocl::Queue,
        program: &ocl::Program,
        structure: Arc<MatrixStructure>,
        num_lps: usize,
    ) -> ocl::Result<Self> {
        let nrows = structure.num_rows();
        let ncols = structure.num_cols();
        let nnz = structure.num_entries();
        let factor = &structure.factor;

        let a_indptr = index_buffer(queue, &structure.a_indptr)?;
        let a_indices = index_buffer(queue, &structure.a_indices)?;
        let at_indptr = index_buffer(queue, &structure.at_indptr)?;
        let at_indices = index_buffer(queue, &structure.at_indices)?;
        let at_source = index_buffer(queue, &structure.at_source)?;
        let l_row_offsets = index_buffer(queue, &factor.row_offsets)?;
        let l_row_cols = index_buffer(queue, &factor.row_cols)?;
        let l_row_to_col = index_buffer(queue, &factor.row_to_col)?;
        let l_col_offsets = index_buffer(queue, &factor.col_offsets)?;
        let l_col_rows = index_buffer(queue, &factor.col_rows)?;

        let adata = work_buffer::<T>(queue, nnz * num_lps)?;
        let ldata = work_buffer::<T>(queue, factor.len() * num_lps)?;
        let cols = work_buffer::<T>(queue, NUM_COL_VECTORS * ncols * num_lps)?;
        let rows = work_buffer::<T>(queue, NUM_ROW_VECTORS * nrows * num_lps)?;
        let c = work_buffer::<T>(queue, ncols * num_lps)?;
        let lower = work_buffer::<T>(queue, nrows * num_lps)?;
        let upper = work_buffer::<T>(queue, nrows * num_lps)?;
        let lp_reals = work_buffer::<T>(queue, NUM_LP_REALS * num_lps)?;
        let lp_uints = work_buffer::<u32>(queue, NUM_LP_UINTS * num_lps)?;

        // The arguments every kernel starts with.
        macro_rules! context_args {
            ($builder:expr) => {
                $builder
                    .arg(&a_indptr)
                    .arg(&a_indices)
                    .arg(&at_indptr)
                    .arg(&at_indices)
                    .arg(&at_source)
                    .arg(&l_row_offsets)
                    .arg(&l_row_cols)
                    .arg(&l_row_to_col)
                    .arg(&l_col_offsets)
                    .arg(&l_col_rows)
                    .arg(&adata)
                    .arg(&ldata)
                    .arg(&cols)
                    .arg(&rows)
                    .arg(&c)
                    .arg(nrows as u32)
                    .arg(ncols as u32)
            };
        }

        let mut init = ocl::Kernel::builder();
        init.program(program)
            .name("ipm_init")
            .queue(queue.clone())
            .global_work_size(num_lps);
        context_args!(init)
            .arg(&lower)
            .arg(&upper)
            .arg(&lp_reals)
            .arg(&lp_uints);
        let init = init.build()?;

        let mut steps = ocl::Kernel::builder();
        steps
            .program(program)
            .name("ipm_steps")
            .queue(queue.clone())
            .global_work_size(num_lps);
        context_args!(steps)
            .arg(&lp_reals)
            .arg(&lp_uints)
            .arg_named("num_steps", 0u32)
            .arg_named("max_iterations", 0u32)
            .arg_named("tol_primal", T::default())
            .arg_named("tol_dual", T::default())
            .arg_named("tol_optimality", T::default());
        let steps = steps.build()?;

        Ok(Self {
            num_lps,
            adata,
            cols,
            c,
            lower,
            upper,
            lp_uints,
            init,
            steps,
            values: vec![T::default(); nnz * num_lps],
            row_lower: vec![T::default(); nrows * num_lps],
            row_upper: vec![T::default(); nrows * num_lps],
            uints: vec![0; NUM_LP_UINTS * num_lps],
            solution: vec![T::default(); ncols * num_lps],
            status: vec![LpStatus::default(); num_lps],
            structure,
        })
    }

    /// Create a solver for `num_lps` programs with the same constraint matrix, given in
    /// compressed sparse row form.
    #[allow(clippy::too_many_arguments)]
    pub fn from_data(
        queue: &ocl::Queue,
        program: &ocl::Program,
        num_rows: usize,
        num_cols: usize,
        row_offsets: &[usize],
        col_indices: &[usize],
        values: &[f64],
        num_lps: usize,
    ) -> ocl::Result<Self> {
        let structure = Arc::new(MatrixStructure::new(num_rows, num_cols, row_offsets, col_indices));
        let mut solver = Self::new(queue, program, structure, num_lps)?;
        let values: Vec<T> = values
            .iter()
            .flat_map(|&v| std::iter::repeat_n(T::from_f64(v), num_lps))
            .collect();
        solver.set_matrix_values(&values)?;
        Ok(solver)
    }

    pub fn num_lps(&self) -> usize {
        self.num_lps
    }

    /// The structure of the solver's matrix.
    pub fn structure(&self) -> &Arc<MatrixStructure> {
        &self.structure
    }

    /// Set the values of the matrices' entries, which may differ between programs.
    ///
    /// The value of entry `e`, in the order of the pattern the structure was found from, for
    /// program `lp` is at `e * num_lps + lp`.
    pub fn set_matrix_values(&mut self, values: &[T]) -> ocl::Result<()> {
        let n = self.num_lps;
        assert_eq!(
            values.len(),
            self.structure.num_entries() * n,
            "One value is needed for each entry of each program."
        );
        for (entry, &position) in self.structure.entry_order.iter().enumerate() {
            self.values[position * n..(position + 1) * n].copy_from_slice(&values[entry * n..(entry + 1) * n]);
        }
        if !self.values.is_empty() {
            self.adata.write(&self.values).enq()?;
        }
        Ok(())
    }

    /// Solve every program.
    ///
    /// The bounds of row `i`, in the order of the pattern the structure was found from, for
    /// program `lp` are at `i * num_lps + lp`, and likewise the objective coefficients of the
    /// columns. Each program stops when it is optimal, infeasible or unbounded, when it can make
    /// no more progress, or after `max_iterations` steps; the returned status says which.
    pub fn solve(
        &mut self,
        queue: &ocl::Queue,
        row_lower: &[T],
        row_upper: &[T],
        c: &[T],
        tolerances: &Tolerances,
        max_iterations: NonZeroUsize,
    ) -> ocl::Result<ClSolution<'_, T>> {
        let n = self.num_lps;
        let nrows = self.structure.num_rows();
        let ncols = self.structure.num_cols();
        assert_eq!(
            row_lower.len(),
            nrows * n,
            "One lower bound is needed for each row of each program."
        );
        assert_eq!(
            row_upper.len(),
            nrows * n,
            "One upper bound is needed for each row of each program."
        );
        assert_eq!(
            c.len(),
            ncols * n,
            "One objective coefficient is needed for each column of each program."
        );

        // Put the rows in the order they are factorised.
        for (k, &row) in self.structure.row_order.iter().enumerate() {
            self.row_lower[k * n..(k + 1) * n].copy_from_slice(&row_lower[row * n..(row + 1) * n]);
            self.row_upper[k * n..(k + 1) * n].copy_from_slice(&row_upper[row * n..(row + 1) * n]);
        }
        if nrows > 0 {
            self.lower.write(&self.row_lower).enq()?;
            self.upper.write(&self.row_upper).enq()?;
        }
        if ncols > 0 {
            self.c.write(c).enq()?;
        }

        unsafe {
            self.init.enq()?;
        }

        self.steps.set_arg("max_iterations", max_iterations.get() as u32)?;
        self.steps
            .set_arg("tol_primal", T::from_f64(tolerances.primal_feasibility))?;
        self.steps
            .set_arg("tol_dual", T::from_f64(tolerances.dual_feasibility))?;
        self.steps
            .set_arg("tol_optimality", T::from_f64(tolerances.optimality))?;

        // Each program stops itself at the iteration limit, so this ends when all have stopped.
        let mut steps_taken = 0;
        while steps_taken < max_iterations.get() {
            let num_steps = STEPS_PER_CALL.min(max_iterations.get() - steps_taken);
            self.steps.set_arg("num_steps", num_steps as u32)?;
            unsafe {
                self.steps.enq()?;
            }
            steps_taken += num_steps;

            self.lp_uints.read(&mut self.uints).enq()?;
            if self.uints[STATUS * n..(STATUS + 1) * n].iter().all(|&s| s != 0) {
                break;
            }
        }

        // The columns' values are the first vector of `cols`.
        if ncols > 0 {
            self.cols.read(&mut self.solution).offset(0).len(ncols * n).enq()?;
        }
        queue.finish()?;

        for (lp, status) in self.status.iter_mut().enumerate() {
            let outcome = match self.uints[STATUS * n + lp] {
                1 => LpOutcome::Optimal,
                3 => LpOutcome::PrimalInfeasible,
                4 => LpOutcome::DualInfeasible,
                5 => LpOutcome::NumericalError,
                _ => LpOutcome::IterationLimit,
            };
            *status = LpStatus {
                iterations: self.uints[ITERATIONS * n + lp],
                outcome,
            };
        }

        Ok(ClSolution {
            x: &self.solution,
            status: &self.status,
        })
    }
}

/// Lay out the vectors of a batch's programs for the solver, repeating the batch `repeats`
/// times. `vector(lp)` gives program `lp`'s vector, which has `len` entries.
pub fn interleave<T: ClReal>(num_lps: usize, len: usize, repeats: usize, vector: impl Fn(usize) -> Vec<f64>) -> Vec<T> {
    let total = num_lps * repeats;
    let mut out = vec![T::default(); len * total];
    for lp in 0..num_lps {
        let v = vector(lp);
        for repeat in 0..repeats {
            let column = repeat * num_lps + lp;
            for (i, &value) in v.iter().enumerate() {
                out[i * total + column] = T::from_f64(value);
            }
        }
    }
    out
}

/// Solve every program of a batch, `repeats` times over, and return each one's objective and
/// status. This is for tests and benchmarks.
pub fn solve_batch<T: ClReal + Into<f64>>(
    queue: &ocl::Queue,
    program: &ocl::Program,
    batch: &LpBatch,
    repeats: usize,
    tolerances: &Tolerances,
    max_iterations: NonZeroUsize,
) -> ocl::Result<Vec<(f64, LpStatus)>> {
    let n = batch.num_lps();
    let total = n * repeats;
    let mut solver = PredictorCorrectorClSolver::<T>::from_data(
        queue,
        program,
        batch.num_rows,
        batch.num_cols,
        &batch.row_offsets,
        &batch.col_indices,
        &batch.values,
        total,
    )?;
    let lower = interleave::<T>(n, batch.num_rows, repeats, |lp| batch.lower(lp));
    let upper = interleave::<T>(n, batch.num_rows, repeats, |lp| batch.upper(lp));
    let c = interleave::<T>(n, batch.num_cols, repeats, |lp| batch.c[lp].clone());
    let solution = solver.solve(queue, &lower, &upper, &c, tolerances, max_iterations)?;

    Ok((0..total)
        .map(|column| {
            let lp = column % n;
            let objective = (0..batch.num_cols)
                .map(|col| solution.x[col * total + column].into() * batch.c[lp][col])
                .sum();
            (objective, solution.status[column])
        })
        .collect())
}
