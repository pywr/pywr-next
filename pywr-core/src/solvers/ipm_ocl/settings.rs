use crate::solvers::SolverSettings;
use crate::solvers::ipm_status::default_volume_tolerance;
use ipm_ocl::{ClReal, Tolerances};
use std::marker::PhantomData;
use std::num::NonZeroUsize;

pub use crate::solvers::ipm_precision::{F32, F64};

/// A precision the OpenCL solver can work in.
pub trait Precision: Send + Sync + 'static {
    /// The floating point type.
    type Real: ClReal + Into<f64>;
    /// The name of the solver in this precision.
    const NAME: &'static str;
    /// The tolerances the solver can meet in this precision.
    fn default_tolerances() -> Tolerances;
}

impl Precision for F32 {
    type Real = f32;
    const NAME: &'static str = "ipm-ocl-f32";
    fn default_tolerances() -> Tolerances {
        Tolerances::single_precision()
    }
}

impl Precision for F64 {
    type Real = f64;
    const NAME: &'static str = "ipm-ocl-f64";
    fn default_tolerances() -> Tolerances {
        Tolerances::default()
    }
}

/// Settings for the OpenCL IPM solvers.
///
/// Create new settings using [`ClIpmSolverSettingsBuilder`] or use the default implementation;
#[derive(PartialEq, Debug)]
pub struct ClIpmSolverSettings<P> {
    parallel: bool,
    threads: usize,
    num_chunks: NonZeroUsize,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    ignore_feature_requirements: bool,
    best_effort: bool,
    volume_tolerance: Option<f64>,
    exact_divide_sqrt: bool,
    precision: PhantomData<P>,
}

pub type ClIpmF32Settings = ClIpmSolverSettings<F32>;
pub type ClIpmF64Settings = ClIpmSolverSettings<F64>;

// Default implementation is a convenience that defers to the builder.
impl<P: Precision> Default for ClIpmSolverSettings<P> {
    fn default() -> Self {
        ClIpmSolverSettingsBuilder::default().build()
    }
}

impl<P> SolverSettings for ClIpmSolverSettings<P> {
    fn parallel(&self) -> bool {
        self.parallel
    }

    fn threads(&self) -> usize {
        self.threads
    }

    fn ignore_feature_requirements(&self) -> bool {
        self.ignore_feature_requirements
    }
}

impl<P: Precision> ClIpmSolverSettings<P> {
    /// Create a new builder for the settings
    pub fn builder() -> ClIpmSolverSettingsBuilder<P> {
        ClIpmSolverSettingsBuilder::default()
    }
}

impl<P> ClIpmSolverSettings<P> {
    pub fn num_chunks(&self) -> NonZeroUsize {
        self.num_chunks
    }

    pub fn tolerances(&self) -> Tolerances {
        self.tolerances
    }

    pub fn max_iterations(&self) -> NonZeroUsize {
        self.max_iterations
    }

    pub fn best_effort(&self) -> bool {
        self.best_effort
    }

    /// See [`ClIpmSolverSettingsBuilder::exact_divide_sqrt`].
    pub fn exact_divide_sqrt(&self) -> bool {
        self.exact_divide_sqrt
    }

    /// See [`ClIpmSolverSettingsBuilder::volume_tolerance`].
    pub fn volume_tolerance(&self) -> f64 {
        self.volume_tolerance
            .unwrap_or_else(|| default_volume_tolerance(self.tolerances.primal_feasibility, self.best_effort))
    }
}

/// Builder for [`ClIpmSolverSettings`].
///
/// # Examples
///
/// ```
/// use std::num::NonZeroUsize;
/// use pywr_core::solvers::{ClIpmF32SettingsBuilder, ClIpmF64SettingsBuilder};
/// // Double precision settings with parallel enabled and 4 threads.
/// let settings = ClIpmF64SettingsBuilder::default().parallel().threads(4).build();
///
/// // Single precision settings that divide the scenarios into 8 chunks.
/// let builder = ClIpmF32SettingsBuilder::default()
///     .num_chunks(NonZeroUsize::new(8).unwrap());
/// let settings = builder.build();
/// ```
pub struct ClIpmSolverSettingsBuilder<P> {
    parallel: bool,
    threads: usize,
    num_chunks: NonZeroUsize,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    ignore_feature_requirements: bool,
    best_effort: bool,
    volume_tolerance: Option<f64>,
    exact_divide_sqrt: bool,
    precision: PhantomData<P>,
}

pub type ClIpmF32SettingsBuilder = ClIpmSolverSettingsBuilder<F32>;
pub type ClIpmF64SettingsBuilder = ClIpmSolverSettingsBuilder<F64>;

impl<P: Precision> Default for ClIpmSolverSettingsBuilder<P> {
    fn default() -> Self {
        Self {
            parallel: false,
            threads: 0,
            // Unwrap is safe as the value is non-zero!
            num_chunks: NonZeroUsize::new(4).unwrap(),
            tolerances: P::default_tolerances(),
            max_iterations: NonZeroUsize::new(200).unwrap(),
            ignore_feature_requirements: false,
            best_effort: false,
            volume_tolerance: None,
            exact_divide_sqrt: false,
            precision: PhantomData,
        }
    }
}

impl<P> ClIpmSolverSettingsBuilder<P> {
    pub fn num_chunks(mut self, num_chunks: NonZeroUsize) -> Self {
        self.num_chunks = num_chunks;
        self
    }

    pub fn parallel(mut self) -> Self {
        self.parallel = true;
        self
    }

    pub fn threads(mut self, threads: usize) -> Self {
        self.threads = threads;
        self
    }

    pub fn primal_feasibility(mut self, tolerance: f64) -> Self {
        self.tolerances.primal_feasibility = tolerance;
        self
    }

    pub fn dual_feasibility(mut self, tolerance: f64) -> Self {
        self.tolerances.dual_feasibility = tolerance;
        self
    }

    pub fn optimality(mut self, tolerance: f64) -> Self {
        self.tolerances.optimality = tolerance;
        self
    }

    pub fn max_iterations(mut self, max_iterations: NonZeroUsize) -> Self {
        self.max_iterations = max_iterations;
        self
    }

    pub fn ignore_feature_requirements(mut self) -> Self {
        self.ignore_feature_requirements = true;
        self
    }

    /// Use the best iterate of a program that is not solved to optimality, rather than stopping
    /// the run with an error.
    ///
    /// This is for runs where a fast approximate answer is more use than an accurate one, such as
    /// a heuristic during optimisation. The flows of such a program may be far from feasible or
    /// optimal; the number of them is reported in the solver's timings. Unless a volume tolerance
    /// is given, volumes are clamped to their bounds without a mass-balance error.
    pub fn best_effort(mut self) -> Self {
        self.best_effort = true;
        self
    }

    /// How far, relative to its max volume, a storage's volume may be outside its bounds before it
    /// is a mass-balance error. The default is a thousand times the primal feasibility tolerance,
    /// or no limit with [`Self::best_effort`].
    pub fn volume_tolerance(mut self, tolerance: f64) -> Self {
        self.volume_tolerance = Some(tolerance);
        self
    }

    /// Round single precision division and square roots exactly on the device.
    ///
    /// Devices are allowed to round these approximately, and in single precision that is enough
    /// to change how a solve goes. With this the results are closer to those of the SIMD solver,
    /// at a small cost in time. It has no effect in double precision.
    pub fn exact_divide_sqrt(mut self) -> Self {
        self.exact_divide_sqrt = true;
        self
    }

    /// Construct a [`ClIpmSolverSettings`] from the builder.
    pub fn build(self) -> ClIpmSolverSettings<P> {
        ClIpmSolverSettings {
            parallel: self.parallel,
            threads: self.threads,
            num_chunks: self.num_chunks,
            tolerances: self.tolerances,
            max_iterations: self.max_iterations,
            ignore_feature_requirements: self.ignore_feature_requirements,
            best_effort: self.best_effort,
            volume_tolerance: self.volume_tolerance,
            exact_divide_sqrt: self.exact_divide_sqrt,
            precision: self.precision,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ClIpmF32Settings, ClIpmF32SettingsBuilder};
    use ipm_ocl::Tolerances;
    use std::marker::PhantomData;
    use std::num::NonZeroUsize;

    #[test]
    fn builder_test() {
        let settings = ClIpmF32Settings {
            parallel: true,
            threads: 0,
            num_chunks: NonZeroUsize::new(4).unwrap(),
            max_iterations: NonZeroUsize::new(200).unwrap(),
            tolerances: Tolerances::single_precision(),
            ignore_feature_requirements: false,
            best_effort: false,
            volume_tolerance: None,
            exact_divide_sqrt: false,
            precision: PhantomData,
        };
        let settings_from_builder = ClIpmF32SettingsBuilder::default().parallel().build();

        assert_eq!(settings, settings_from_builder);
    }
}
