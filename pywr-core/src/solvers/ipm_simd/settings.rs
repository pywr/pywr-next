use crate::solvers::SolverSettings;
pub use crate::solvers::ipm_precision::{F32, F64};
use crate::solvers::ipm_status::default_volume_tolerance;
use ipm_simd::{Real, Tolerances};
use std::marker::PhantomData;
use std::num::NonZeroUsize;

/// A precision the SIMD solver can work in.
pub trait SimdPrecision: Send + Sync + 'static {
    /// The floating point type.
    type Real: Real;
    /// The name of the solver in this precision.
    const NAME: &'static str;
    /// The tolerances the solver can meet in this precision.
    fn default_tolerances() -> Tolerances;
}

impl SimdPrecision for F64 {
    type Real = f64;
    const NAME: &'static str = "ipm-simd";
    fn default_tolerances() -> Tolerances {
        Tolerances::default()
    }
}

/// Single precision solves about twice as many programs in each instruction as double, but
/// resolves flows only to about 1e-5 of the size of the program.
impl SimdPrecision for F32 {
    type Real = f32;
    const NAME: &'static str = "ipm-simd-f32";
    fn default_tolerances() -> Tolerances {
        Tolerances::single_precision()
    }
}

/// Settings for the SIMD IPM solver, in the precision `P`.
///
/// Create new settings using [`SimdIpmSettingsBuilder`] or use the default implementation;
#[derive(PartialEq, Debug)]
pub struct SimdIpmSettings<P> {
    parallel: bool,
    threads: usize,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    ignore_feature_requirements: bool,
    best_effort: bool,
    volume_tolerance: Option<f64>,
    precision: PhantomData<P>,
}

/// Settings for the SIMD IPM solver in double precision.
pub type SimdIpmSolverSettings = SimdIpmSettings<F64>;
/// Settings for the SIMD IPM solver in single precision.
pub type SimdIpmF32SolverSettings = SimdIpmSettings<F32>;

// Default implementation is a convenience that defers to the builder.
impl<P: SimdPrecision> Default for SimdIpmSettings<P> {
    fn default() -> Self {
        SimdIpmSettingsBuilder::default().build()
    }
}

impl<P> SolverSettings for SimdIpmSettings<P> {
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

impl<P: SimdPrecision> SimdIpmSettings<P> {
    /// Create a new builder for the settings
    pub fn builder() -> SimdIpmSettingsBuilder<P> {
        SimdIpmSettingsBuilder::default()
    }
}

impl<P> SimdIpmSettings<P> {
    pub fn tolerances(&self) -> Tolerances {
        self.tolerances
    }

    pub fn max_iterations(&self) -> NonZeroUsize {
        self.max_iterations
    }

    pub fn best_effort(&self) -> bool {
        self.best_effort
    }

    /// See [`SimdIpmSettingsBuilder::volume_tolerance`].
    pub fn volume_tolerance(&self) -> f64 {
        self.volume_tolerance
            .unwrap_or_else(|| default_volume_tolerance(self.tolerances.primal_feasibility, self.best_effort))
    }
}

/// Builder for [`SimdIpmSettings`].
///
/// # Examples
///
/// ```
/// use std::num::NonZero;
/// use pywr_core::solvers::{SimdIpmF32SolverSettingsBuilder, SimdIpmSolverSettingsBuilder};
/// // Settings with parallel enabled and 4 threads.
/// let settings = SimdIpmSolverSettingsBuilder::default().parallel().threads(4).build();
///
/// let mut builder = SimdIpmSolverSettingsBuilder::default();
/// builder = builder.max_iterations(NonZero::new(50).unwrap());
/// let settings = builder.build();
///
/// // Single precision settings that use the best iterate of a program they cannot solve.
/// let settings = SimdIpmF32SolverSettingsBuilder::default().best_effort().build();
/// ```
pub struct SimdIpmSettingsBuilder<P> {
    parallel: bool,
    threads: usize,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    ignore_feature_requirements: bool,
    best_effort: bool,
    volume_tolerance: Option<f64>,
    precision: PhantomData<P>,
}

/// Builder for settings of the SIMD IPM solver in double precision.
pub type SimdIpmSolverSettingsBuilder = SimdIpmSettingsBuilder<F64>;
/// Builder for settings of the SIMD IPM solver in single precision.
pub type SimdIpmF32SolverSettingsBuilder = SimdIpmSettingsBuilder<F32>;

impl<P: SimdPrecision> Default for SimdIpmSettingsBuilder<P> {
    fn default() -> Self {
        Self {
            parallel: false,
            threads: 0,
            tolerances: P::default_tolerances(),
            // Unwrap is safe as the value is non-zero!
            max_iterations: NonZeroUsize::new(200).unwrap(),
            ignore_feature_requirements: false,
            best_effort: false,
            volume_tolerance: None,
            precision: PhantomData,
        }
    }
}

impl<P> SimdIpmSettingsBuilder<P> {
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

    /// Construct a [`SimdIpmSettings`] from the builder.
    pub fn build(self) -> SimdIpmSettings<P> {
        SimdIpmSettings {
            parallel: self.parallel,
            threads: self.threads,
            tolerances: self.tolerances,
            max_iterations: self.max_iterations,
            ignore_feature_requirements: self.ignore_feature_requirements,
            best_effort: self.best_effort,
            volume_tolerance: self.volume_tolerance,
            precision: self.precision,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SimdIpmF32SolverSettingsBuilder, SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder};
    use ipm_simd::Tolerances;
    use std::marker::PhantomData;
    use std::num::NonZeroUsize;

    #[test]
    fn builder_test() {
        let settings = SimdIpmSolverSettings {
            parallel: true,
            threads: 0,
            tolerances: Tolerances::default(),
            max_iterations: NonZeroUsize::new(200).unwrap(),
            ignore_feature_requirements: false,
            best_effort: false,
            volume_tolerance: None,
            precision: PhantomData,
        };
        let settings_from_builder = SimdIpmSolverSettingsBuilder::default().parallel().build();

        assert_eq!(settings_from_builder, settings);
    }

    #[test]
    fn single_precision_has_its_own_tolerances() {
        let settings = SimdIpmF32SolverSettingsBuilder::default().build();
        assert_eq!(settings.tolerances(), Tolerances::single_precision());
    }
}
