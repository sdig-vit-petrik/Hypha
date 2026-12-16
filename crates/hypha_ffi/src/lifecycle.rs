//! The adapter of `hypha_node::lifecycle` for the bridge: how the lifecycle of a node ends.

use crate::bridge::{LifecycleEnd, LifecycleFailure, LifecyclePhase, Status};
use hypha_node::lifecycle::{Exit, Failure, LifecyclePhase as Phase, Outcome};
use hypha_node::safe;
use hypha_node::status::Error;

/// The exit code of a run that stopped as requested.
pub const HYPHA_EXIT_CLEAN: i32 = 0;

/// The exit code of a process whose arguments are wrong.
pub const HYPHA_EXIT_USAGE: i32 = 2;

/// The exit code of a run that failed, or of a start-up that failed for a reason other than
/// the configuration. A supervisor may restart it.
pub const HYPHA_EXIT_RUNTIME: i32 = 70;

/// The exit code of a refused configuration. A restart cannot fix it.
pub const HYPHA_EXIT_CONFIGURATION: i32 = 78;

/// `InvalidArgument` with `reason`.
fn refused(reason: String) -> LifecycleEnd {
    LifecycleEnd {
        status: Status::refused(Error::InvalidArgument, reason),
        exit: HYPHA_EXIT_RUNTIME,
        restart: false,
    }
}

/// Decide how a process ends after `failure` ended `phase`, and log the error that escaped a
/// phase (`node failed in <phase>: <what>`, at level error, module `hypha`).
///
/// `status` is a `HyphaStatus` code and is read for `RunEnded` only: 0 is a clean stop,
/// `ClockRewound` a restart, any other status a failed run. `what` is the text of the error
/// that escaped, any bytes; it is logged for `ConfigError` and `Exception` only.
///
/// `exit` is one of `HYPHA_EXIT_*`. `restart` is true when simulated time went back and the
/// caller builds the node again instead of exiting; then `exit` holds `HYPHA_EXIT_RUNTIME`, the
/// code of a caller that cannot restart. `InvalidArgument`, and `exit` and `restart` unset: an
/// unknown phase, failure or status.
pub(crate) fn lifecycle_end(
    phase: LifecyclePhase,
    failure: LifecycleFailure,
    status: i32,
    what: &[u8],
) -> LifecycleEnd {
    let Some(phase) = Phase::from_code(u32::from(phase.repr)) else {
        return refused(format!("lifecycle_end: phase {} is unknown", phase.repr));
    };
    let Some(failure) = Failure::from_code(u32::from(failure.repr)) else {
        return refused(format!("lifecycle_end: failure {} is unknown", failure.repr));
    };
    if !crate::HyphaStatus::is_status(status) {
        return refused(format!("lifecycle_end: status {status} is unknown"));
    }
    let outcome = safe::lifecycle_end(
        phase,
        failure,
        Error::from_status_code(status).map_or(Ok(()), Err),
        what,
    );
    let (exit, restart) = match outcome {
        Outcome::Exit(exit) => (exit.code(), false),
        Outcome::Restart => (Exit::Runtime.code(), true),
    };
    LifecycleEnd { status: Status::ok(), exit, restart }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_numbers_are_the_numbers_of_the_safe_functions() {
        let phases = [
            (LifecyclePhase::Arguments, Phase::Arguments),
            (LifecyclePhase::ConfigurationLoading, Phase::ConfigurationLoading),
            (LifecyclePhase::ApplicationConstruction, Phase::ApplicationConstruction),
            (LifecyclePhase::NodeCreation, Phase::NodeCreation),
            (LifecyclePhase::Setup, Phase::Setup),
            (LifecyclePhase::CycleStart, Phase::CycleStart),
            (LifecyclePhase::ConfigurationCheck, Phase::ConfigurationCheck),
            (LifecyclePhase::NodeReport, Phase::NodeReport),
            (LifecyclePhase::Started, Phase::Started),
            (LifecyclePhase::Run, Phase::Run),
        ];
        for (bridge, safe) in phases {
            assert_eq!(Phase::from_code(u32::from(bridge.repr)), Some(safe));
        }
        let failures = [
            (LifecycleFailure::ConfigError, Failure::ConfigError),
            (LifecycleFailure::Exception, Failure::Exception),
            (LifecycleFailure::FailRun, Failure::FailRun),
            (LifecycleFailure::FailRunConfiguration, Failure::FailRunConfiguration),
            (LifecycleFailure::RunEnded, Failure::RunEnded),
            (LifecycleFailure::Usage, Failure::Usage),
        ];
        for (bridge, safe) in failures {
            assert_eq!(Failure::from_code(u32::from(bridge.repr)), Some(safe));
        }
        let exits = [
            (HYPHA_EXIT_CLEAN, Exit::Clean),
            (HYPHA_EXIT_USAGE, Exit::Usage),
            (HYPHA_EXIT_RUNTIME, Exit::Runtime),
            (HYPHA_EXIT_CONFIGURATION, Exit::Configuration),
        ];
        for (c, safe) in exits {
            assert_eq!(c, safe.code());
        }
    }

    #[test]
    fn an_unknown_phase_failure_or_status_is_refused_and_a_known_one_decides() {
        let clean = lifecycle_end(LifecyclePhase::Run, LifecycleFailure::RunEnded, 0, b"");
        assert_eq!((clean.status.code, clean.exit, clean.restart), (0, HYPHA_EXIT_CLEAN, false));
        let usage = lifecycle_end(LifecyclePhase::Arguments, LifecycleFailure::Usage, 0, b"");
        assert_eq!((usage.exit, usage.restart), (HYPHA_EXIT_USAGE, false));
        let rewound = lifecycle_end(
            LifecyclePhase::Run,
            LifecycleFailure::RunEnded,
            crate::HyphaStatus::ClockRewound as i32,
            b"",
        );
        assert_eq!(
            (rewound.status.code, rewound.exit, rewound.restart),
            (0, HYPHA_EXIT_RUNTIME, true)
        );
        let failed = crate::HyphaStatus::ApplicationFailed as i32;
        let run = lifecycle_end(LifecyclePhase::Run, LifecycleFailure::RunEnded, failed, b"");
        assert_eq!((run.exit, run.restart), (HYPHA_EXIT_RUNTIME, false));
        let setup = LifecyclePhase::Setup;
        let bad = lifecycle_end(setup, LifecycleFailure::ConfigError, 0, b"bad");
        assert_eq!((bad.status.code, bad.exit, bad.restart), (0, HYPHA_EXIT_CONFIGURATION, false));
        let thrown = lifecycle_end(setup, LifecycleFailure::Exception, 0, &[0xff, b'x']);
        assert_eq!((thrown.exit, thrown.restart), (HYPHA_EXIT_RUNTIME, false));
        let phase = lifecycle_end(LifecyclePhase { repr: 99 }, LifecycleFailure::Usage, 0, b"");
        let failure = lifecycle_end(LifecyclePhase::Run, LifecycleFailure { repr: 99 }, 0, b"");
        let status = lifecycle_end(LifecyclePhase::Run, LifecycleFailure::RunEnded, 9999, b"");
        for refused in [phase, failure, status] {
            assert_eq!(refused.status.code, crate::HyphaStatus::InvalidArgument as i32);
            assert!(!refused.status.reason.is_empty());
        }
    }
}
