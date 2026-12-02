//! The node runtime through its safe functions: cycle registration, inputs, wake-ups,
//! introspection rows and publisher loans. The C boundary keeps its argument and ownership
//! contracts in `hypha_ffi/tests`; the rules below the node are tested in `hypha_cycle`,
//! `hypha_runtime` and `hypha_core`.
#![expect(clippy::expect_used, reason = "a failed setup or call is a test failure")]

mod common;

#[path = "runtime/cycle_inputs.rs"]
mod cycle_inputs;
#[path = "runtime/cycle_rules.rs"]
mod cycle_rules;
#[path = "runtime/cycle_wakeups.rs"]
mod cycle_wakeups;
#[path = "runtime/introspection.rs"]
mod introspection;
#[path = "runtime/loans.rs"]
mod loans;
