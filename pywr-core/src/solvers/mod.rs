use crate::network::{AggregatedNodeIndex, Network};
use crate::state::{ConstParameterValues, State};
use crate::timestep::Timestep;
use std::ops::{Add, AddAssign};
use std::time::Duration;
use thiserror::Error;

#[cfg(any(
    feature = "cbc",
    feature = "clp",
    feature = "highs",
    feature = "microlp",
    feature = "ipm-simd",
    feature = "ipm-ocl"
))]
mod builder;

#[cfg(feature = "cbc")]
mod cbc;

#[cfg(feature = "clp")]
mod clp;

#[cfg(any(
    feature = "clp",
    feature = "cbc",
    feature = "highs",
    feature = "microlp",
    feature = "ipm-ocl",
    feature = "ipm-simd"
))]
mod built_in;
#[cfg(any(
    feature = "cbc",
    feature = "clp",
    feature = "highs",
    feature = "ipm-ocl",
    feature = "ipm-simd",
    feature = "microlp"
))]
mod col_edge_map;
#[cfg(feature = "highs")]
mod highs;
#[cfg(feature = "ipm-ocl")]
mod ipm_ocl;
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
mod ipm_precision;
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
mod ipm_program;
#[cfg(feature = "ipm-simd")]
mod ipm_simd;
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
mod ipm_status;
#[cfg(feature = "microlp")]
mod microlp;

#[cfg(feature = "ipm-ocl")]
pub use self::ipm_ocl::{
    ClIpmF32Settings, ClIpmF32SettingsBuilder, ClIpmF32Solver, ClIpmF64Settings, ClIpmF64SettingsBuilder,
    ClIpmF64Solver, ClIpmSolver, ClIpmSolverSettings, ClIpmSolverSettingsBuilder, Precision as ClIpmPrecision,
};
/// The precisions of the interior point solvers' settings.
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
pub use self::ipm_precision::{F32, F64};
#[cfg(feature = "ipm-simd")]
pub use self::ipm_simd::{
    SimdIpmF32Solver, SimdIpmF32SolverSettings, SimdIpmF32SolverSettingsBuilder, SimdIpmF64Solver, SimdIpmSettings,
    SimdIpmSettingsBuilder, SimdIpmSolver, SimdIpmSolverSettings, SimdIpmSolverSettingsBuilder, SimdPrecision,
};
use crate::NodeIndex;
#[cfg(any(feature = "ipm-simd", feature = "ipm-ocl"))]
pub use built_in::{BuiltInMultiStateSolver, BuiltInMultiStateSolverConfig};
#[cfg(any(feature = "clp", feature = "cbc", feature = "highs", feature = "microlp"))]
pub use built_in::{BuiltInSolver, BuiltInSolverConfig};
#[cfg(feature = "cbc")]
pub use cbc::{CbcError, CbcSolver, CbcSolverSettings, CbcSolverSettingsBuilder};
#[cfg(feature = "clp")]
pub use clp::{ClpSolveStatusError, ClpSolver, ClpSolverSettings, ClpSolverSettingsBuilder};
#[cfg(feature = "highs")]
pub use highs::{HighsSolver, HighsSolverSettings, HighsSolverSettingsBuilder};
#[cfg(feature = "microlp")]
pub use microlp::{MicroLpError, MicroLpSolver, MicroLpSolverSettings, MicroLpSolverSettingsBuilder};

/// Counts of the iterations taken by a solver across a number of linear programs.
///
/// Solvers that do not report their iterations leave this empty.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct IterationStats {
    solves: u64,
    total: u64,
    min: u64,
    max: u64,
}

impl IterationStats {
    /// Record the iterations taken to solve one linear program.
    pub fn record(&mut self, iterations: u64) {
        self.min = if self.solves == 0 {
            iterations
        } else {
            self.min.min(iterations)
        };
        self.max = self.max.max(iterations);
        self.total += iterations;
        self.solves += 1;
    }

    /// The number of linear programs recorded.
    pub fn solves(&self) -> u64 {
        self.solves
    }

    /// The total iterations over all recorded linear programs.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// The fewest iterations taken by one linear program, if any were recorded.
    pub fn min(&self) -> Option<u64> {
        (self.solves > 0).then_some(self.min)
    }

    /// The most iterations taken by one linear program, if any were recorded.
    pub fn max(&self) -> Option<u64> {
        (self.solves > 0).then_some(self.max)
    }

    /// The mean iterations per linear program, if any were recorded.
    pub fn mean(&self) -> Option<f64> {
        (self.solves > 0).then(|| self.total as f64 / self.solves as f64)
    }
}

impl AddAssign for IterationStats {
    fn add_assign(&mut self, rhs: Self) {
        if rhs.solves == 0 {
            return;
        }
        self.min = if self.solves == 0 {
            rhs.min
        } else {
            self.min.min(rhs.min)
        };
        self.max = self.max.max(rhs.max);
        self.total += rhs.total;
        self.solves += rhs.solves;
    }
}

#[derive(Default, Debug, Clone)]
pub struct SolverTimings {
    pub update_objective: Duration,
    pub update_constraints: Duration,
    pub solve: Duration,
    pub save_solution: Duration,
    /// The iterations taken by the solver, where it reports them.
    pub iterations: IterationStats,
    /// The number of programs that were not solved to optimality and whose best iterate was used
    /// instead. Only an interior point solver set to make its best effort does this.
    pub not_optimal: u64,
}

impl SolverTimings {
    pub fn total(&self) -> Duration {
        self.update_objective + self.update_constraints + self.solve + self.save_solution
    }
}

impl Add<SolverTimings> for SolverTimings {
    type Output = SolverTimings;

    fn add(mut self, rhs: SolverTimings) -> Self::Output {
        self += rhs;
        self
    }
}

impl AddAssign for SolverTimings {
    fn add_assign(&mut self, rhs: Self) {
        self.update_objective += rhs.update_objective;
        self.update_constraints += rhs.update_constraints;
        self.solve += rhs.solve;
        self.save_solution += rhs.save_solution;
        self.iterations += rhs.iterations;
        self.not_optimal += rhs.not_optimal;
    }
}

/// Features that a solver provides or a model may required.
///
/// This enum is used to ensure that a given solver implements the appropriate features
/// to solve a given model.
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum SolverFeatures {
    /// A minimum flow on a node. A model requires this if any node defines a minimum flow,
    /// whatever its value.
    NodeMinFlow,
    AggregatedNode,
    AggregatedNodeFactors,
    AggregatedNodeDynamicFactors,
    VirtualStorage,
    MutualExclusivity,
}

/// Solver settings that are common to all solvers.
pub trait SolverSettings {
    fn parallel(&self) -> bool;
    fn threads(&self) -> usize;
    fn ignore_feature_requirements(&self) -> bool;
}

/// Errors that can occur during solver setup.
#[derive(Debug, Error)]
pub enum SolverSetupError {
    #[error("Node error.")]
    NodeError(#[from] crate::node::NodeError),
    #[error("Cannot create linear programme. No edges defined in the model")]
    NoEdgesDefined,
    #[error("Node index not found: {0}")]
    NodeIndexNotFound(NodeIndex),
    #[error("Node bounds [{lower_bound}, {upper_bound}] are infeasible for node `{name}` and sub-name `{}`", .sub_name.as_deref().unwrap_or("None"))]
    NodeBoundsInfeasible {
        name: String,
        sub_name: Option<String>,
        lower_bound: f64,
        upper_bound: f64,
    },
    #[error("Aggregated node `{name}` and sub-name `{}` error.", .sub_name.as_deref().unwrap_or("None"))]
    AggregatedNodeFactorError {
        name: String,
        sub_name: Option<String>,
        #[source]
        source: crate::aggregated_node::ConstantFactorError,
    },
    #[cfg(feature = "highs")]
    #[error("Highs error.")]
    HighsError(#[from] highs::HighsStatusError),
    #[error("The interior point solver cannot solve this model: {0}")]
    IpmUnsupported(String),
}

pub trait SolverConfig: SolverSettings {
    type Solver: Solver;

    fn name(&self) -> &'static str;
    /// An array of features that this solver provides.
    fn features(&self) -> &'static [SolverFeatures];

    fn setup(&self, network: &Network, values: &ConstParameterValues) -> Result<Box<Self::Solver>, SolverSetupError>;
}

/// Errors that can occur during solver solve.
#[derive(Debug, Error)]
pub enum SolverSolveError {
    #[error("Edge from `{from_name}` and sub-name `{}` to `{to_name}` and sub-name `{}` error.", .from_sub_name.as_deref().unwrap_or("None"), .to_sub_name.as_deref().unwrap_or("None"))]
    EdgeError {
        from_name: String,
        from_sub_name: Option<String>,
        to_name: String,
        to_sub_name: Option<String>,
        #[source]
        source: crate::edge::EdgeError,
    },
    #[error("Node `{name}` and sub-name `{}` error.", .sub_name.as_deref().unwrap_or("None"))]
    NodeError {
        name: String,
        sub_name: Option<String>,
        #[source]
        source: crate::node::NodeError,
    },
    #[error("Aggregated node `{name}` and sub-name `{}` error.", .sub_name.as_deref().unwrap_or("None"))]
    AggregatedNodeError {
        name: String,
        sub_name: Option<String>,
        #[source]
        source: crate::aggregated_node::AggregatedNodeError,
    },
    #[error("Aggregated node `{name}` and sub-name `{}` error.", .sub_name.as_deref().unwrap_or("None"))]
    AggregatedNodeFactorError {
        name: String,
        sub_name: Option<String>,
        #[source]
        source: crate::aggregated_node::FactorError,
    },
    #[error("Virtual storage error.")]
    VirtualStorageError(#[from] crate::virtual_storage::VirtualStorageError),
    #[error("Node index not found: {0}")]
    NodeIndexNotFound(NodeIndex),
    #[error("Aggregated node index not found: {0}")]
    AggregatedNodeIndexNotFound(AggregatedNodeIndex),
    #[error("missing solver features")]
    MissingSolverFeatures,
    #[error("Network state error.")]
    NetworkStateError(#[from] crate::state::NetworkStateError),
    #[error("State error.")]
    StateError(#[from] crate::state::StateError),
    #[error("Node bounds [{lower_bound}, {upper_bound}] are infeasible for node `{name}` and sub-name `{}`", .sub_name.as_deref().unwrap_or("None"))]
    NodeBoundsInfeasible {
        name: String,
        sub_name: Option<String>,
        lower_bound: f64,
        upper_bound: f64,
    },
    #[error("Virtual storage bounds [{lower_bound}, {upper_bound}] are infeasible for node `{name}` and sub-name `{}`", .sub_name.as_deref().unwrap_or("None"))]
    VirtualStorageBoundsInfeasible {
        name: String,
        sub_name: Option<String>,
        lower_bound: f64,
        upper_bound: f64,
    },
    #[error(
        "The interior point method failed for {num_failed} of {num_solved} scenarios solved together; scenario {scenario} {outcome}."
    )]
    IpmFailed {
        num_failed: usize,
        num_solved: usize,
        /// The index of the first scenario that failed.
        scenario: usize,
        /// How the solve of that scenario ended.
        outcome: String,
    },
    #[error("The OpenCL device failed: {0}")]
    OpenCl(String),
    #[cfg(feature = "clp")]
    #[error("Clp error.")]
    ClpSolveError(#[from] ClpSolveStatusError),
    #[cfg(feature = "highs")]
    #[error("Highs status error.")]
    HighsError(#[from] highs::HighsStatusError),
    #[cfg(feature = "highs")]
    #[error("Highs model error.")]
    HighsModelError(#[from] highs::HighsModelError),
    #[cfg(feature = "microlp")]
    #[error("MicroLP error.")]
    MicroLpError(#[from] MicroLpError),
}

pub trait Solver: Send {
    fn solve(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        state: &mut State,
    ) -> Result<SolverTimings, SolverSolveError>;
}

pub trait MultiStateSolverConfig: SolverSettings {
    type Solver: MultiStateSolver;

    fn name(&self) -> &'static str;
    /// An array of features that this solver provides.
    fn features(&self) -> &'static [SolverFeatures];

    /// Set up a solver for the scenarios whose constant parameter values are given, in order.
    fn setup(&self, network: &Network, values: &[ConstParameterValues]) -> Result<Box<Self::Solver>, SolverSetupError>;
}

pub trait MultiStateSolver: Send {
    fn solve(
        &mut self,
        network: &Network,
        timestep: &Timestep,
        states: &mut [State],
    ) -> Result<SolverTimings, SolverSolveError>;
}

#[cfg(test)]
mod tests {
    use super::IterationStats;

    #[test]
    fn iteration_stats_record_and_merge() {
        let mut stats = IterationStats::default();
        assert_eq!(stats.min(), None);
        assert_eq!(stats.mean(), None);

        stats.record(12);
        stats.record(8);

        let mut other = IterationStats::default();
        other.record(20);
        // Merging an empty set of statistics must not disturb the minimum.
        other += IterationStats::default();
        stats += other;

        assert_eq!(stats.solves(), 3);
        assert_eq!(stats.total(), 40);
        assert_eq!(stats.min(), Some(8));
        assert_eq!(stats.max(), Some(20));
    }
}
