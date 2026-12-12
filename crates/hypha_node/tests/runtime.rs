//! The node runtime through its safe functions: cycle registration, inputs, steps, wake-ups,
//! publisher loans, replay on simulated time, the replay lockstep and
//! the clock driver; parameters and port tables; subscriptions, timers and `WaitSet` runs;
//! the simulated-time switch. The C boundary keeps its argument and ownership contracts in
//! `hypha_ffi/tests`; the rules below the node are tested in `hypha_cycle`, `hypha_cycle`
//! and `hypha_core`.
#![cfg(test)]

mod common;

#[path = "runtime/clock_driver.rs"]
mod clock_driver;
#[path = "runtime/cycle_inputs.rs"]
mod cycle_inputs;
#[path = "runtime/cycle_rules.rs"]
mod cycle_rules;
#[path = "runtime/cycle_steps.rs"]
mod cycle_steps;
#[path = "runtime/cycle_wakeups.rs"]
mod cycle_wakeups;
#[path = "runtime/deterministic_chain.rs"]
mod deterministic_chain;
#[path = "runtime/executor.rs"]
mod executor;
#[path = "runtime/in_place.rs"]
mod in_place;
#[path = "runtime/loans.rs"]
mod loans;
#[path = "runtime/lockstep_chain.rs"]
mod lockstep_chain;
#[path = "runtime/lockstep_progress.rs"]
mod lockstep_progress;
#[path = "runtime/lockstep_triggers.rs"]
mod lockstep_triggers;
#[path = "runtime/node_state.rs"]
mod node_state;
#[path = "runtime/parameters.rs"]
mod parameters;
#[path = "runtime/ports.rs"]
mod ports;
#[path = "runtime/replay_inputs.rs"]
mod replay_inputs;
#[path = "runtime/replay_runs.rs"]
mod replay_runs;
#[path = "runtime/sim_time.rs"]
mod sim_time;
#[path = "runtime/subscriptions.rs"]
mod subscriptions;
#[path = "runtime/supervision_steps.rs"]
mod supervision_steps;
#[path = "runtime/trigger_clock.rs"]
mod trigger_clock;
#[path = "runtime/trigger_steps.rs"]
mod trigger_steps;
#[path = "runtime/waitset_callbacks.rs"]
mod waitset_callbacks;
#[path = "runtime/waitset_refusals.rs"]
mod waitset_refusals;
#[path = "runtime/waitset_runs.rs"]
mod waitset_runs;
