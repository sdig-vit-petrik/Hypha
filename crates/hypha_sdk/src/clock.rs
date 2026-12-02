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
