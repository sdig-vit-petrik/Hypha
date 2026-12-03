//! Pure rules of hypha that no safety function needs.
//!
//! The safety layer is `hypha_wire`, `hypha_time`, `hypha_core` and `hypha_cycle`
//! (`docs/failure-analysis.md` §6.6). This crate holds the transport-independent rules of
//! the areas outside it: the parameter file and the limits of an input port read from it,
//! the replay rules, the acknowledgement rules of a lockstep `/clock`, the schema cache,
//! and the introspection rows and registry of a node. It depends on the safety layer; no crate of the safety layer depends on it
//! (`scripts/check-deps.sh`).

#![forbid(unsafe_code)]

/// Acknowledgement rules of a lockstep `/clock`: the player and the clock driver.
pub mod clock_barrier;
pub mod introspection;
pub mod parameter_constraints;
pub mod parameters;
mod parameters_load;
pub mod port_limits;
pub mod process_restart;
mod replay_fidelity;
pub mod replay_progress;
mod schema;

pub use replay_fidelity::{
    ReplayFidelity, TIME_BASE_BOUND_PERIODS, counts_losses, is_short_history,
};
pub use schema::{ResolvedIdentity, SchemaFailure, SchemaHealth, SchemaState, SchemaTransport};

/// The guard of `mutex`, taken as it is when a holder panicked. A shipped build aborts
/// on a panic, so no lock is ever poisoned there: the recovery serves test builds,
/// which unwind (`docs/rust-style.md`, "Locks").
#[inline]
pub(crate) fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
