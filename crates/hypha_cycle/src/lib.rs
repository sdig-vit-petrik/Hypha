//! Safe, transport-independent cycle policy, scheduling, replay, and schema state.
//!
//! # Module map
//! - `check_freshness`: when a declared application check is fresh, stale or not set
//! - `history`: bounded per-source sample ring buffer
//! - `capture`: step image capture, `Latest`/`Arrivals` cursors, verdicts, overflow drops
//! - `supervision`: `silence_ms` staleness and `stagnation_ms` alive-counter rules
//! - `judgement`: transition log formatting for supervision state changes
//! - `trigger`: multi-trigger ordering and fallback deadline rules
//! - `replay_fidelity`: replay loss detection and supersession rules
//! - `runtime`: cycle execution state machine and per-step emission budgets
//! - `schema`: process-wide schema identity and definition cache
//! - `port_limits`: input supervision requirement checks (`silence_ms`, `unsupervised`, `advisory`)
//! - `timer_schedule` / `trigger_schedule`: deadline grids and triggered-cycle scheduling

#![forbid(unsafe_code)]

mod capture;
pub mod check_freshness;
mod history;
mod judgement;
pub mod port_limits;
mod replay_fidelity;
mod runtime;
mod schema;
mod supervision;
pub mod timer_schedule;
mod trigger;
/// Scheduling rules of data-triggered cycles.
pub mod trigger_schedule;

pub use capture::{
    BindingCapture, BindingCounters, BindingOptions, CaptureClock, CaptureMode, HeldReport,
    InputVerdict, Passed, QueueOverflowPolicy, held_report,
};
pub use history::{
    CycleHistory, HistorySample, HistoryStats, PinLedger, PinReaders, PinnedBytes, PinnedPayload,
    SampleOrigin, SamplePayload,
};
pub use judgement::{JudgementEvent, judgement_line};
pub use replay_fidelity::{
    ReplayFidelity, TIME_BASE_BOUND_PERIODS, counts_losses, is_short_history,
};
pub use runtime::{
    BindingSlot, CycleError, CycleHealth, CycleRuntime, CycleTime, EmissionBudget, OpenIteration,
    StagedMessage,
};
pub use schema::{ResolvedIdentity, SchemaFailure, SchemaState, SchemaTransport};
pub use supervision::{
    FAULT_STAGNANT, FAULT_STALE, Supervision, SupervisionLimits, beyond_limit, elapsed_since,
};
pub use trigger::{TriggerPorts, TriggerStep};

// Every target hypha builds for has a `usize` of 32 bits or more.
const _: () = assert!(usize::BITS >= u32::BITS);

/// A `u32` of the C ABI, an index or a count of a cycle's bindings or outputs, as a
/// `usize`: it always fits here, so there is nothing to refuse (#390). Whether
/// an index names an element stays the slice's answer (`get`).
#[must_use]
pub const fn widen(value: u32) -> usize {
    value as usize
}

pub(crate) use hypha_core::locked;
