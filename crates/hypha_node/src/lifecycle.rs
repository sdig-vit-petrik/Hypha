//! How a node's lifecycle ends: the exit code of a failed start-up or run, and the log line
//! of a start-up that threw.
//!
//! A supervisor restarts a node that exits with `Runtime` and never one that exits with
//! `Configuration`, because a restart cannot fix a refused configuration. A run that ends
//! because simulated time went back is no exit at all: the process builds the node again
//! ([`Outcome::Restart`]). The C++ `runNode` and any Rust application call [`end`], so the
//! same failure gives the same exit code in every language (#703).

use crate::status::Error;

/// The exit code of a process that ran a node, as a supervisor reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The run ended with a clean stop.
    Clean = 0,
    /// The arguments are wrong.
    Usage = 2,
    /// The run failed, or start-up failed for a reason other than the configuration.
    Runtime = 70,
    /// The configuration was refused, before the run or by a failure that names it: a restart
    /// cannot fix it.
    Configuration = 78,
}

impl Exit {
    /// The code the process exits with.
    #[must_use]
    pub const fn code(self) -> i32 {
        self as i32
    }
}

/// The step of the lifecycle that a failure ended. A phase has the number the C ABI gives it
/// (`HyphaLifecyclePhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecyclePhase {
    /// The command-line arguments.
    Arguments = 0,
    /// Reading the parameter file.
    ConfigurationLoading = 1,
    /// Building the application object.
    ApplicationConstruction = 2,
    /// Joining the bus.
    NodeCreation = 3,
    /// The application's `setup`.
    Setup = 4,
    /// Committing the cycles.
    CycleStart = 5,
    /// Looking for parameters that nothing read.
    ConfigurationCheck = 6,
    /// Publishing the node's report.
    NodeReport = 7,
    /// The application's `started`.
    Started = 8,
    /// The run loop.
    Run = 9,
}

impl LifecyclePhase {
    /// Every phase, in the order of the lifecycle.
    pub(crate) const ALL: [Self; 10] = [
        Self::Arguments,
        Self::ConfigurationLoading,
        Self::ApplicationConstruction,
        Self::NodeCreation,
        Self::Setup,
        Self::CycleStart,
        Self::ConfigurationCheck,
        Self::NodeReport,
        Self::Started,
        Self::Run,
    ];

    /// The phase with this number, or nothing for a number that names none.
    #[must_use]
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|phase| *phase as u32 == code)
    }

    /// The name of the phase in the log line of a failure.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Arguments => "arguments",
            Self::ConfigurationLoading => "configuration loading",
            Self::ApplicationConstruction => "application construction",
            Self::NodeCreation => "node creation",
            Self::Setup => "setup",
            Self::CycleStart => "cycle start",
            Self::ConfigurationCheck => "configuration check",
            Self::NodeReport => "node report",
            Self::Started => "started",
            Self::Run => "run",
        }
    }
}

/// What ended the lifecycle. A failure has the number the C ABI gives it
/// (`HyphaLifecycleFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// A configuration error escaped a phase.
    ConfigError = 0,
    /// Any other error escaped a phase.
    Exception = 1,
    /// The application asked for its run to fail, with a reason, from any thread and in any
    /// phase.
    FailRun = 2,
    /// The application asked for its run to fail with a configuration error.
    FailRunConfiguration = 3,
    /// The run returned. The status of `end` tells how: `Ok` for a clean stop,
    /// `Error::ClockRewound` for simulated time that went back, any other error for a failed
    /// run.
    RunEnded = 4,
    /// The arguments are wrong.
    Usage = 5,
}

impl Failure {
    /// Every failure.
    pub(crate) const ALL: [Self; 6] = [
        Self::ConfigError,
        Self::Exception,
        Self::FailRun,
        Self::FailRunConfiguration,
        Self::RunEnded,
        Self::Usage,
    ];

    /// The failure with this number, or nothing for a number that names none.
    #[must_use]
    pub fn from_code(code: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|failure| *failure as u32 == code)
    }

    /// Whether an error escaped a phase: the failures whose cause `end` logs.
    const fn escaped(self) -> bool {
        matches!(self, Self::ConfigError | Self::Exception)
    }
}

/// What the process does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Exit with this code.
    Exit(Exit),
    /// Simulated time went back: destroy the node and the application and build them again in
    /// this process.
    Restart,
}

/// What the process does after `failure` ended `phase`.
///
/// `status` is the status of the run and is read for `RunEnded` only: `Ok` is a clean stop,
/// `Error::ClockRewound` a restart, any other error a failed run. A configuration error in the
/// `Run` phase is a runtime failure, because the run had started. `what` is the text of
/// the error that escaped; it is logged, as `node failed in <phase>: <what>`, for an escaped
/// error only. The other failures were logged where they were raised.
pub fn end(
    phase: LifecyclePhase,
    failure: Failure,
    status: Result<(), Error>,
    what: impl AsRef<[u8]>,
) -> Outcome {
    if failure.escaped() {
        log_escaped(phase, what.as_ref());
    }
    Outcome::Exit(match failure {
        Failure::Usage => Exit::Usage,
        Failure::FailRun => Exit::Runtime,
        Failure::RunEnded => return run_ended(status),
        Failure::ConfigError | Failure::Exception if phase == LifecyclePhase::Run => Exit::Runtime,
        Failure::FailRunConfiguration | Failure::ConfigError => Exit::Configuration,
        Failure::Exception => match phase {
            LifecyclePhase::ConfigurationLoading | LifecyclePhase::ConfigurationCheck => {
                Exit::Configuration
            }
            _ => Exit::Runtime,
        },
    })
}

fn run_ended(status: Result<(), Error>) -> Outcome {
    match status {
        Ok(()) => Outcome::Exit(Exit::Clean),
        Err(Error::ClockRewound) => Outcome::Restart,
        Err(_) => Outcome::Exit(Exit::Runtime),
    }
}

/// Write the line of an error that escaped `phase`, under the module `hypha`.
fn log_escaped(phase: LifecyclePhase, what: &[u8]) {
    let Ok(module) = hypha_log::module_or_default("hypha") else {
        // COVERAGE: `hypha` is a valid module name, so it resolves; the engine refuses a name
        // only for a longer one or a full table.
        hypha_log::count_rejected_line();
        return;
    };
    if !hypha_log::enabled(module, hypha_log::Level::Error) {
        // COVERAGE: no test sets the level of the module `hypha` above Error.
        return;
    }
    let mut line = format!("node failed in {}: ", phase.label()).into_bytes();
    line.extend_from_slice(what);
    hypha_log::write(module, hypha_log::Level::Error, &line);
}

#[cfg(test)]
mod tests {
    use super::{Exit, Failure, LifecyclePhase, Outcome, end};
    use crate::status::Error;

    const CLEAN: Outcome = Outcome::Exit(Exit::Clean);
    const USAGE: Outcome = Outcome::Exit(Exit::Usage);
    const RUNTIME: Outcome = Outcome::Exit(Exit::Runtime);
    const CONFIGURATION: Outcome = Outcome::Exit(Exit::Configuration);

    /// The outcome of each failure in each phase, in the order of `LifecyclePhase::ALL`: arguments,
    /// configuration loading, application construction, node creation, setup, cycle start,
    /// configuration check, node report, started, run. These rows are the table of the C++
    /// `exitCodeFor` that this module replaced. A run that ended is read by its status, below.
    const OUTCOMES: [(Failure, [Outcome; 10]); 5] = [
        (
            Failure::ConfigError,
            [
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                CONFIGURATION,
                RUNTIME,
            ],
        ),
        (
            Failure::Exception,
            [
                RUNTIME,
                CONFIGURATION,
                RUNTIME,
                RUNTIME,
                RUNTIME,
                RUNTIME,
                CONFIGURATION,
                RUNTIME,
                RUNTIME,
                RUNTIME,
            ],
        ),
        (Failure::FailRun, [RUNTIME; 10]),
        (Failure::FailRunConfiguration, [CONFIGURATION; 10]),
        (Failure::Usage, [USAGE; 10]),
    ];

    #[test]
    #[cfg_attr(
        miri,
        ignore = "logs to the console, which opens standard error in a way Miri cannot"
    )]
    fn every_phase_and_failure_ends_with_the_documented_outcome() {
        for (failure, row) in OUTCOMES {
            for (phase, expected) in LifecyclePhase::ALL.into_iter().zip(row) {
                assert_eq!(end(phase, failure, Ok(()), "x"), expected, "{failure:?} in {phase:?}");
            }
        }
        let runs = [
            (Ok(()), CLEAN),
            (Err(Error::ClockRewound), Outcome::Restart),
            (Err(Error::ApplicationFailed), RUNTIME),
            (Err(Error::Timeout), RUNTIME),
        ];
        for phase in LifecyclePhase::ALL {
            for (status, expected) in runs {
                let outcome = end(phase, Failure::RunEnded, status, "");
                assert_eq!(outcome, expected, "a run that ended with {status:?} in {phase:?}");
            }
        }
        assert_eq!(OUTCOMES.len() + 1, Failure::ALL.len(), "the table covers every failure");
    }

    #[test]
    fn the_exit_codes_and_the_numbers_of_phases_and_failures_are_fixed() {
        let codes = [Exit::Clean, Exit::Usage, Exit::Runtime, Exit::Configuration].map(Exit::code);
        assert_eq!(codes, [0, 2, 70, 78]);
        for (number, phase) in (0_u32..).zip(LifecyclePhase::ALL) {
            assert_eq!(LifecyclePhase::from_code(number), Some(phase));
            assert_eq!(phase as u32, number);
        }
        for (number, failure) in (0_u32..).zip(Failure::ALL) {
            assert_eq!(Failure::from_code(number), Some(failure));
            assert_eq!(failure as u32, number);
        }
        assert_eq!((LifecyclePhase::from_code(10), Failure::from_code(6)), (None, None));
    }

    #[test]
    fn a_phase_is_named_as_the_log_line_of_a_failure_names_it() {
        let labels = LifecyclePhase::ALL.map(LifecyclePhase::label);
        assert_eq!(
            labels,
            [
                "arguments",
                "configuration loading",
                "application construction",
                "node creation",
                "setup",
                "cycle start",
                "configuration check",
                "node report",
                "started",
                "run",
            ]
        );
    }
}
