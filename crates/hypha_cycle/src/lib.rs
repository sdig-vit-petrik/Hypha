//! Safe, transport-independent cycle rules: capture, verdict, supervision and scheduling.
//!
//! A crate of the safety layer (`docs/failure-analysis.md` §6.6). The replay rules, the
//! schema cache and the port limits of the parameter file are in `hypha_support`.
//!
//! # Module map
//! - `history`: bounded per-source sample ring buffer
//! - `capture`: step image capture, `Latest`/`Arrivals` cursors, verdicts, overflow drops
//! - `supervision`: `silence_ms` staleness and `stagnation_ms` alive-counter rules
//! - `judgement`: transition log formatting for supervision state changes
//! - `trigger`: multi-trigger ordering and fallback deadline rules
//! - `runtime`: cycle execution state machine and per-step emission budgets
//! - `timer_schedule` / `trigger_schedule`: deadline grids and triggered-cycle scheduling
//! - `replay_steps`: the deadlines one admitted window runs
//! - `execution`: execution counters and snapshots

#![forbid(unsafe_code)]

mod capture;
mod execution;
mod history;
mod judgement;
pub mod replay_steps;
mod runtime;
mod step_times;
mod supervision;
pub mod timer_schedule;
mod trigger;
/// Scheduling rules of data-triggered cycles.
pub mod trigger_schedule;

pub use capture::{
    BindingCapture, BindingCounters, BindingOptions, CaptureClock, CaptureMode, HeldReport,
    InputVerdict, Passed, QueueOverflowPolicy, held_report,
};
pub use execution::{ExecutionCounters, ExecutionSnapshot};
pub use history::{
    CycleHistory, HistorySample, HistoryStats, PinLedger, PinReaders, PinnedBytes, PinnedPayload,
    SampleOrigin, SamplePayload,
};
pub use judgement::{JudgementEvent, judgement_line};
pub use runtime::{
    CycleHealth, CycleRuntime, CycleTime, EmissionBudget, OutputError, StagedMessage,
};
pub use step_times::{StepSummary, StepTimes};
pub use supervision::{FAULT_STAGNANT, FAULT_STALE, Supervision, SupervisionLimits};
pub use trigger::{TriggerPorts, TriggerStep};

// Every target hypha builds for has a `usize` of 32 bits or more.
const _: () = assert!(usize::BITS >= u32::BITS);

/// A `u32` of the C ABI, an index or a count of a cycle's bindings, outputs or service
/// ports, as a `usize`: it always fits here, so there is nothing to refuse (#390). Whether
/// an index names an element stays the slice's answer (`get`).
#[must_use]
pub const fn widen(value: u32) -> usize {
    value as usize
}

/// The guard of `mutex`, taken as it is when a holder panicked. A shipped build aborts
/// on a panic, so no lock is ever poisoned there: the recovery serves test builds,
/// which unwind (`docs/rust-style.md`, "Locks").
#[inline]
pub(crate) fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
