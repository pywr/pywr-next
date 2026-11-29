use crate::solvers::{SolverSolveError, SolverTimings};
use ipm_common::LpStatus;

/// Add the iterations of a group of linear programs solved together to the timings.
///
/// The programs are for consecutive scenarios, the first of which is `first_scenario`. Returns
/// an error naming the first scenario whose program was not solved to optimality.
pub(crate) fn record_lp_status(
    status: &[LpStatus],
    first_scenario: usize,
    timings: &mut SolverTimings,
) -> Result<(), SolverSolveError> {
    let num_failed = status.iter().filter(|s| !s.converged()).count();

    if let Some((i, failed)) = status.iter().enumerate().find(|(_, s)| !s.converged()) {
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
