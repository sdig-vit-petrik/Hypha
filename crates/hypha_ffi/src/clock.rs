//! The C ABI wrappers of `hypha_node::clock`.

#[cfg(feature = "replay")]
use crate::HyphaStatus;
#[cfg(feature = "replay")]
use crate::boundary::{guard, status_of};
#[cfg(feature = "replay")]
use hypha_node::safe::{
    clock_advance_sim_time, clock_disable_sim_time, clock_enable_sim_time, clock_set_sim_time,
};
use hypha_node::safe::{clock_is_sim_time, clock_now_nanos, clock_steady_now_nanos};

#[unsafe(no_mangle)]
/// Return framework time in nanoseconds since the Unix epoch (UTC), simulated while
/// simulated time is enabled. Inside a cycle step it is the time of the step.
pub extern "C" fn hypha_clock_now_nanos() -> i64 {
    clock_now_nanos()
}

#[unsafe(no_mangle)]
/// Return the host monotonic clock time in nanoseconds. It never follows simulated time.
pub extern "C" fn hypha_clock_steady_now_nanos() -> i64 {
    clock_steady_now_nanos()
}

#[unsafe(no_mangle)]
/// Return 1 while the active clock is simulated, else 0.
pub extern "C" fn hypha_clock_is_sim_time() -> i32 {
    i32::from(clock_is_sim_time())
}

#[cfg(feature = "replay")]
#[unsafe(no_mangle)]
/// Enable simulated time at `initial_nanos`, for a test or a tool that owns the
/// simulation; not beside a sim-time node or a clock-driver cycle.
///
/// Returns `HyphaStatus::InvalidArgument` when `initial_nanos` is negative.
pub extern "C" fn hypha_clock_enable_sim_time(initial_nanos: i64) -> HyphaStatus {
    guard("hypha_clock_enable_sim_time", || status_of(clock_enable_sim_time(initial_nanos)))
}

#[cfg(feature = "replay")]
#[unsafe(no_mangle)]
/// Disable simulated time and restore the UTC wall clock. Returns `HyphaStatus::Ok`.
pub extern "C" fn hypha_clock_disable_sim_time() -> HyphaStatus {
    guard("hypha_clock_disable_sim_time", || {
        clock_disable_sim_time();
        HyphaStatus::Ok
    })
}

#[cfg(feature = "replay")]
#[unsafe(no_mangle)]
/// Set the simulated clock value.
///
/// Returns `HyphaStatus::InvalidArgument` when simulated time is disabled or
/// `nanos` is negative.
pub extern "C" fn hypha_clock_set_sim_time(nanos: i64) -> HyphaStatus {
    guard("hypha_clock_set_sim_time", || status_of(clock_set_sim_time(nanos)))
}

#[cfg(feature = "replay")]
#[unsafe(no_mangle)]
/// Advance the simulated clock by `delta_nanos`.
///
/// Returns `HyphaStatus::InvalidArgument` when simulated time is disabled or
/// `delta_nanos` is negative.
pub extern "C" fn hypha_clock_advance_sim_time(delta_nanos: i64) -> HyphaStatus {
    guard("hypha_clock_advance_sim_time", || status_of(clock_advance_sim_time(delta_nanos)))
}
