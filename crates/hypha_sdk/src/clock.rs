//! The framework clock.

use crate::ffi;

/// The current time in nanoseconds since the UNIX epoch.
#[must_use]
pub fn now_nanos() -> i64 {
    ffi::clock_now_nanos()
}

/// The current steady time in nanoseconds.
#[must_use]
pub fn steady_now_nanos() -> i64 {
    ffi::clock_steady_now_nanos()
}

/// The time to measure a timeout on, in nanoseconds: simulated time while it is enabled,
/// else the monotonic clock. A step of the wall clock does not move it.
#[must_use]
pub fn scheduling_now_nanos() -> i64 {
    ffi::clock_scheduling_now_nanos()
}
