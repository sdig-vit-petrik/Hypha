//! Shared test driver for [`CycleRuntime`].
#![allow(dead_code, reason = "each test binary uses a different part of the helpers")]

use hypha_cycle::{BindingCapture, CycleError, CycleRuntime, CycleTime, StagedMessage};

/// The error of a test iteration: the runtime's own, or a send the test refused with a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TestError {
    /// The runtime refused or failed the iteration.
    Cycle(CycleError),
    /// A step or a send of the test failed with this code.
    Code(i32),
}

impl From<CycleError> for TestError {
    fn from(error: CycleError) -> Self {
        Self::Cycle(error)
    }
}

/// Run one iteration at `time` that stages nothing; what each binding saw.
pub(crate) fn captures(runtime: &mut CycleRuntime, time: CycleTime) -> Vec<BindingCapture> {
    let mut seen = Vec::new();
    let result = runtime.run_iteration(
        time,
        || time.scheduled_nanos,
        None,
        |captures, _| {
            seen = captures.to_vec();
            Ok(Vec::new())
        },
        |_, _| Ok(()),
    );
    assert_eq!(result, Ok(()));
    seen
}

/// Runs one iteration whose step returns its emissions as `(output, payload)` pairs.
pub(crate) trait RunIteration {
    fn run_iteration<ReadClock, S, D>(
        &mut self,
        time: CycleTime,
        callback_start: ReadClock,
        message_stamp: Option<i64>,
        step: S,
        send: D,
    ) -> Result<(), TestError>
    where
        ReadClock: FnOnce() -> i64,
        S: FnOnce(&[BindingCapture], CycleTime) -> Result<Vec<(u32, Vec<u8>)>, TestError>,
        D: FnMut(u32, &[u8]) -> Result<(), TestError>;
}

impl RunIteration for CycleRuntime {
    fn run_iteration<ReadClock, S, D>(
        &mut self,
        time: CycleTime,
        callback_start: ReadClock,
        message_stamp: Option<i64>,
        step: S,
        mut send: D,
    ) -> Result<(), TestError>
    where
        ReadClock: FnOnce() -> i64,
        S: FnOnce(&[BindingCapture], CycleTime) -> Result<Vec<(u32, Vec<u8>)>, TestError>,
        D: FnMut(u32, &[u8]) -> Result<(), TestError>,
    {
        let mut emissions = Vec::new();
        self.run_iteration_with_emissions(
            time,
            callback_start,
            message_stamp,
            &mut emissions,
            |bindings, time, output, budget| {
                let captures: Vec<BindingCapture> =
                    bindings.iter().map(|binding| binding.capture().clone()).collect();
                for (index, bytes) in step(&captures, time)? {
                    budget.admit(index, bytes.len())?;
                    output.push(StagedMessage { output: index, len: bytes.len(), value: bytes });
                }
                Ok(())
            },
            |index, bytes: Vec<u8>| send(index, &bytes),
        )
    }
}
