//! The C ABI wrapper of `hypha_node::lifecycle`: how the lifecycle of a node ends.

use crate::HyphaStatus;
use crate::boundary::{borrow_slice, require_non_null, try_guard, write_out};
use hypha_node::lifecycle::{Exit, Failure, LifecyclePhase, Outcome};
use hypha_node::safe::lifecycle_end;
use hypha_node::status::Error;
use std::os::raw::c_char;

/// The step of the lifecycle that a failure ended. The function takes the phase as a plain
/// `u32`, so a value from C that names no phase is refused.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaLifecyclePhase {
    /// The command-line arguments.
    Arguments = 0,
    /// Reading the parameter file.
    ConfigurationLoading = 1,
    /// Building the application object.
    ApplicationConstruction = 2,
    /// Joining the bus.
    NodeCreation = 3,
    /// The application's setup.
    Setup = 4,
    /// Committing the cycles.
    CycleStart = 5,
    /// Looking for parameters that nothing read.
    ConfigurationCheck = 6,
    /// Publishing the node's report.
    NodeReport = 7,
    /// The application's started step.
    Started = 8,
    /// The run loop.
    Run = 9,
}

/// What ended the lifecycle. The function takes the failure as a plain `u32`, so a value from
/// C that names no failure is refused.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaLifecycleFailure {
    /// A configuration error escaped a phase.
    ConfigError = 0,
    /// Any other error escaped a phase.
    Exception = 1,
    /// The application asked for its run to fail, with a reason.
    FailRun = 2,
    /// The application asked for its run to fail with a configuration error.
    FailRunConfiguration = 3,
    /// The run returned; `status` of `hypha_lifecycle_end` tells how.
    RunEnded = 4,
    /// The arguments are wrong.
    Usage = 5,
}

/// The exit code of a run that stopped as requested.
pub const HYPHA_EXIT_CLEAN: i32 = 0;

/// The exit code of a process whose arguments are wrong.
pub const HYPHA_EXIT_USAGE: i32 = 2;

/// The exit code of a run that failed, or of a start-up that failed for a reason other than
/// the configuration. A supervisor may restart it.
pub const HYPHA_EXIT_RUNTIME: i32 = 70;

/// The exit code of a refused configuration. A restart cannot fix it.
pub const HYPHA_EXIT_CONFIGURATION: i32 = 78;

/// `InvalidArgument`, with `reason` logged and recorded for `hypha_last_error`.
fn refused(reason: &str) -> HyphaStatus {
    hypha_node::last_error::refuse(HyphaStatus::InvalidArgument, reason)
}

/// Decide how a process ends after `failure` ended `phase`, and log the error that escaped
/// a phase (`node failed in <phase>: <what>`, at level error, module `hypha`).
///
/// `phase` is a `HyphaLifecyclePhase` and `failure` a `HyphaLifecycleFailure`. `status` is a
/// `HyphaStatus` and is read for `RunEnded` only: `HYPHA_STATUS_OK` is a clean stop,
/// `HYPHA_STATUS_CLOCK_REWOUND` a restart, any other status a failed run. `what` is the text
/// of the error that escaped, `what_len` bytes, not terminated, any bytes; it is logged for
/// `ConfigError` and `Exception` only. Null is valid with a length of zero.
///
/// `*out_exit` receives the exit code: one of `HYPHA_EXIT_*`. `*out_restart` receives 1 when
/// simulated time went back and the caller builds the node again instead of exiting; then
/// `*out_exit` holds `HYPHA_EXIT_RUNTIME`, the code of a caller that cannot restart. Otherwise
/// it receives 0. `Ok` fills both. `InvalidArgument`, with a reason for `hypha_last_error`
/// and both outputs untouched: a null output, an unknown phase, failure or status, or a null
/// `what` with a length above zero.
///
/// # Safety
/// `what` is null or points to `what_len` readable bytes. `out_exit` and `out_restart` are
/// null or point to writable storage for one value each.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_lifecycle_end(
    phase: u32,
    failure: u32,
    status: i32,
    what: *const c_char,
    what_len: usize,
    out_exit: *mut i32,
    out_restart: *mut u8,
) -> HyphaStatus {
    try_guard("hypha_lifecycle_end", || {
        if require_non_null(out_exit).is_err() || require_non_null(out_restart).is_err() {
            return Err(refused("hypha_lifecycle_end: an output is null"));
        }
        let phase = LifecyclePhase::from_code(phase)
            .ok_or_else(|| refused(&format!("hypha_lifecycle_end: phase {phase} is unknown")))?;
        let failure = Failure::from_code(failure).ok_or_else(|| {
            refused(&format!("hypha_lifecycle_end: failure {failure} is unknown"))
        })?;
        if !HyphaStatus::is_status(status) {
            return Err(refused(&format!("hypha_lifecycle_end: status {status} is unknown")));
        }
        // SAFETY: `what` is null or points to `what_len` readable bytes (`# Safety` of this
        // function).
        let what = unsafe { borrow_slice(what.cast::<u8>(), what_len) }.map_err(|status| {
            hypha_node::last_error::refuse(
                status,
                "hypha_lifecycle_end: what is null with a length above zero",
            )
        })?;
        let outcome = lifecycle_end(
            phase,
            failure,
            Error::from_status_code(status).map_or(Ok(()), Err),
            what,
        );
        let (code, restart) = match outcome {
            Outcome::Exit(exit) => (exit.code(), 0),
            Outcome::Restart => (Exit::Runtime.code(), 1),
        };
        // SAFETY: `out_exit` is non-null by the check above, and writable storage for one value
        // (`# Safety` of this function).
        unsafe { write_out(out_exit, code) }?;
        // SAFETY: as above, for `out_restart`.
        unsafe { write_out(out_restart, restart) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_c_numbers_are_the_numbers_of_the_safe_functions() {
        let phases = [
            (HyphaLifecyclePhase::Arguments, LifecyclePhase::Arguments),
            (HyphaLifecyclePhase::ConfigurationLoading, LifecyclePhase::ConfigurationLoading),
            (HyphaLifecyclePhase::ApplicationConstruction, LifecyclePhase::ApplicationConstruction),
            (HyphaLifecyclePhase::NodeCreation, LifecyclePhase::NodeCreation),
            (HyphaLifecyclePhase::Setup, LifecyclePhase::Setup),
            (HyphaLifecyclePhase::CycleStart, LifecyclePhase::CycleStart),
            (HyphaLifecyclePhase::ConfigurationCheck, LifecyclePhase::ConfigurationCheck),
            (HyphaLifecyclePhase::NodeReport, LifecyclePhase::NodeReport),
            (HyphaLifecyclePhase::Started, LifecyclePhase::Started),
            (HyphaLifecyclePhase::Run, LifecyclePhase::Run),
        ];
        for (c, safe) in phases {
            assert_eq!(LifecyclePhase::from_code(c as u32), Some(safe));
        }
        let failures = [
            (HyphaLifecycleFailure::ConfigError, Failure::ConfigError),
            (HyphaLifecycleFailure::Exception, Failure::Exception),
            (HyphaLifecycleFailure::FailRun, Failure::FailRun),
            (HyphaLifecycleFailure::FailRunConfiguration, Failure::FailRunConfiguration),
            (HyphaLifecycleFailure::RunEnded, Failure::RunEnded),
            (HyphaLifecycleFailure::Usage, Failure::Usage),
        ];
        for (c, safe) in failures {
            assert_eq!(Failure::from_code(c as u32), Some(safe));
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
}
