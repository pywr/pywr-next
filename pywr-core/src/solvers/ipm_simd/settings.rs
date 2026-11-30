use crate::solvers::SolverSettings;
use crate::solvers::ipm_status::default_volume_tolerance;
use ipm_simd::Tolerances;
use std::num::NonZeroUsize;

/// Settings for the SIMD IPM solver.
///
/// Create new settings using [`SimdIpmSolverSettingsBuilder`] or use the default implementation;
#[derive(PartialEq, Debug)]
pub struct SimdIpmSolverSettings {
    parallel: bool,
    threads: usize,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    ignore_feature_requirements: bool,
    best_effort: bool,
    volume_tolerance: Option<f64>,
}

// Default implementation is a convenience that defers to the builder.
impl Default for SimdIpmSolverSettings {
    fn default() -> Self {
        SimdIpmSolverSettingsBuilder::default().build()
    }
}

impl SolverSettings for SimdIpmSolverSettings {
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

impl SimdIpmSolverSettings {
    /// Create a new builder for the settings
    pub fn builder() -> SimdIpmSolverSettingsBuilder {
        SimdIpmSolverSettingsBuilder::default()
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

    /// See [`SimdIpmSolverSettingsBuilder::volume_tolerance`].
    pub fn volume_tolerance(&self) -> f64 {
        self.volume_tolerance
            .unwrap_or_else(|| default_volume_tolerance(self.tolerances.primal_feasibility, self.best_effort))
    }
}

/// Builder for [`SimdIpmSolverSettings`].
///
/// # Examples
///
/// ```
/// use std::num::NonZero;
/// use pywr_core::solvers::{SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder};
/// // Settings with parallel enabled and 4 threads.
/// let settings = SimdIpmSolverSettingsBuilder::default().parallel().threads(4).build();
///
/// let mut builder = SimdIpmSolverSettingsBuilder::default();
/// builder = builder.max_iterations(NonZero::new(50).unwrap());
/// let settings = builder.build();
///
/// let mut builder = SimdIpmSolverSettingsBuilder::default();
/// builder = builder.max_iterations(NonZero::new(50).unwrap());
/// builder = builder.parallel();
/// let settings = builder.build();
///
/// ```
pub struct SimdIpmSolverSettingsBuilder {
    parallel: bool,
    threads: usize,
    tolerances: Tolerances,
    max_iterations: NonZeroUsize,
    ignore_feature_requirements: bool,
    best_effort: bool,
    volume_tolerance: Option<f64>,
}

impl Default for SimdIpmSolverSettingsBuilder {
    fn default() -> Self {
        Self {
            parallel: false,
            threads: 0,
            tolerances: Tolerances::default(),
            // Unwrap is safe as the value is non-zero!
            max_iterations: NonZeroUsize::new(200).unwrap(),
            ignore_feature_requirements: false,
            best_effort: false,
            volume_tolerance: None,
        }
    }
}

impl SimdIpmSolverSettingsBuilder {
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

    /// Construct a [`SimdIpmSolverSettings`] from the builder.
    pub fn build(self) -> SimdIpmSolverSettings {
        SimdIpmSolverSettings {
            parallel: self.parallel,
            threads: self.threads,
            tolerances: self.tolerances,
            max_iterations: self.max_iterations,
            ignore_feature_requirements: self.ignore_feature_requirements,
            best_effort: self.best_effort,
            volume_tolerance: self.volume_tolerance,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder};
    use ipm_simd::Tolerances;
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
        };
        let settings_from_builder = SimdIpmSolverSettingsBuilder::default().parallel().build();

        assert_eq!(settings_from_builder, settings);
    }
}
