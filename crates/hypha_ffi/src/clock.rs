//! The bridge adapters of the simulated-time setters of `hypha_node::clock`: they turn a result
//! into a [`Status`]. The clock reads and `clock_disable_sim_time` take and return plain
//! values, so `bridge.rs` declares the `hypha_node::safe` functions themselves.

use crate::bridge::Status;
use hypha_node::safe;

/// Enable simulated time at `initial_nanos`, for a test or a tool that owns the simulation;
/// not beside a sim-time node or a clock-driver cycle. `InvalidArgument` when it is negative.
pub(crate) fn clock_enable_sim_time(initial_nanos: i64) -> Status {
    Status::of(
        safe::clock_enable_sim_time(initial_nanos),
        "clock_enable_sim_time: the start time is negative",
    )
}

/// Set the simulated clock value. `InvalidArgument` when simulated time is disabled or `nanos`
/// is negative.
pub(crate) fn clock_set_sim_time(nanos: i64) -> Status {
    Status::of(
        safe::clock_set_sim_time(nanos),
        "clock_set_sim_time: simulated time is disabled or the time is negative",
    )
}

/// Advance the simulated clock by `delta_nanos`. `InvalidArgument` when simulated time is
/// disabled or `delta_nanos` is negative.
pub(crate) fn clock_advance_sim_time(delta_nanos: i64) -> Status {
    Status::of(
        safe::clock_advance_sim_time(delta_nanos),
        "clock_advance_sim_time: simulated time is disabled or the span is negative",
    )
}

#[cfg(test)]
mod tests {
    use super::{clock_advance_sim_time, clock_enable_sim_time, clock_set_sim_time};
    use hypha_node::safe::{
        Error, clock_disable_sim_time, clock_is_sim_time, clock_now_nanos, clock_steady_now_nanos,
    };

    const OK: i32 = 0;
    const INVALID: i32 = Error::InvalidArgument as i32;

    // One test: the simulated clock belongs to the process, and tests of one binary may run
    // on threads of one process.
    #[test]
    fn simulated_time_follows_what_is_set_and_refuses_what_is_negative() {
        clock_disable_sim_time();
        assert_eq!(clock_set_sim_time(1).code, INVALID, "set while disabled");
        assert_eq!(clock_advance_sim_time(1).code, INVALID, "advance while disabled");
        assert_eq!(clock_enable_sim_time(100).code, OK);
        assert!(clock_is_sim_time());
        assert_eq!(clock_now_nanos(), 100);
        assert_eq!(clock_set_sim_time(200).code, OK);
        assert_eq!(clock_advance_sim_time(30).code, OK);
        assert_eq!(clock_now_nanos(), 230);
        clock_disable_sim_time();
        assert!(!clock_is_sim_time());
        assert!(clock_steady_now_nanos() >= 0);
        assert!(clock_now_nanos() > 0);

        let refused = clock_enable_sim_time(-1);
        assert_eq!(refused.code, INVALID);
        assert!(refused.reason.contains("clock_enable_sim_time"), "{}", refused.reason);
        assert!(!clock_is_sim_time());
        assert_eq!(clock_enable_sim_time(100).code, OK);
        assert_eq!(clock_set_sim_time(-1).code, INVALID);
        assert_eq!(clock_advance_sim_time(-1).code, INVALID);
        assert_eq!(clock_now_nanos(), 100);
        clock_disable_sim_time();
    }
}
