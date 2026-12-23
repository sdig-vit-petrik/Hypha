//! Shared framework data types and deterministic state.
//!
//! # Module map
//! - `port`: topic specs, reserved names (`/hypha/`), topic filters, the stream shape, port errors
//! - `frame_validation`: frame header/CRC/sequence/timestamp validation rules
//! - `message`: message trait and schema identity abstractions
//! - `parameters` / `parameters_load` / `parameter_constraints`: TOML config loader, `${ENV}`, `include`, range checks
//! - `dispatch`: `WaitSet` dispatch limits and fairness budgets

extern crate alloc;

pub mod dispatch;
pub mod frame_validation;
pub mod message;
pub mod parameter_constraints;
pub mod parameters;
mod parameters_load;
pub mod port;

/// The guard of `mutex`, the one way every hypha crate above this one takes a mutex
/// (`docs/rust-style.md`, "Locks"). A shipped build aborts on a panic (`panic = "abort"`,
/// NFR-09), so no lock is ever poisoned there. A debug or test build unwinds: a poisoned
/// lock there means a holder panicked with the guarded state half-updated, and the
/// `debug_assert!` fails the caller too instead of going on with that state.
#[inline]
pub fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| {
        // COVERAGE: a lock is poisoned only by a holder that panicked; a shipped build aborts
        // on that panic, and a test build fails here at the `debug_assert!`, so no build that
        // the tests run reaches the recovery.
        debug_assert!(false, "a lock whose holder panicked");
        poisoned.into_inner()
    }) // COVERAGE: closes the recovery above, which no test build reaches.
}
