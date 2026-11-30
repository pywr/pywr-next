use crate::solvers::{SolverSolveError, SolverTimings};
use ipm_common::LpStatus;

/// The volume tolerance of an interior point solver that is not given one, relative to each
/// storage's max volume.
///
/// The solver accepts a program whose primal residual is within a thousand times its tolerance
/// when it can make no more progress, so the flows into a storage may be that far from balanced.
/// With best effort a program may be far from feasible, so no tolerance is enough; volumes are
/// then clamped to their bounds without a mass-balance error.
pub(crate) fn default_volume_tolerance(primal_feasibility: f64, best_effort: bool) -> f64 {
    if best_effort {
        f64::INFINITY
    } else {
        1e3 * primal_feasibility
    }
}

/// Add the iterations of a group of linear programs solved together to the timings.
///
/// The programs are for consecutive scenarios, the first of which is `first_scenario`. Returns
/// an error naming the first scenario whose program was not solved to optimality, unless
/// `best_effort` is set; the programs that were not are then counted in the timings, and their
/// best iterates are used.
pub(crate) fn record_lp_status(
    status: &[LpStatus],
    first_scenario: usize,
    best_effort: bool,
    timings: &mut SolverTimings,
) -> Result<(), SolverSolveError> {
    let num_failed = status.iter().filter(|s| !s.converged()).count();

    if best_effort {
        timings.not_optimal += num_failed as u64;
    } else if let Some((i, failed)) = status.iter().enumerate().find(|(_, s)| !s.converged()) {
        return Err(SolverSolveError::IpmFailed {
            num_failed,
            num_solved: status.len(),
            scenario: first_scenario + i,
            outcome: failed.outcome.to_string(),
        });
    }

    for lp_status in status {
        timings.iterations.record(lp_status.iterations as u64);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::record_lp_status;
    use crate::solvers::{SolverSolveError, SolverTimings};
    use ipm_common::{LpOutcome, LpStatus};

    fn statuses() -> [LpStatus; 3] {
        let status = |outcome| LpStatus {
            iterations: 10,
            outcome,
        };
        [
            status(LpOutcome::Optimal),
            status(LpOutcome::NumericalError),
            status(LpOutcome::IterationLimit),
        ]
    }

    #[test]
    fn failure_names_its_scenario() {
        let mut timings = SolverTimings::default();
        let error = record_lp_status(&statuses(), 4, false, &mut timings).unwrap_err();
        assert!(matches!(
            error,
            SolverSolveError::IpmFailed {
                num_failed: 2,
                num_solved: 3,
                scenario: 5,
                ..
            }
        ));
    }

    #[test]
    fn best_effort_counts_failures() {
        let mut timings = SolverTimings::default();
        record_lp_status(&statuses(), 4, true, &mut timings).unwrap();
        assert_eq!(timings.not_optimal, 2);
        assert_eq!(timings.iterations.solves(), 3);
    }
}
