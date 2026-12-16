//! The `cxx` bridge: every call that C++ makes into the node runtime without the C ABI (#939).
//!
//! This is the one bridge module of the crate. `cxx` 1.0.206 refuses a type alias in an
//! `extern "Rust"` block, so two bridge modules cannot share an opaque type, and every later
//! step adds to this file. It holds declarations only: each function is an adapter of its topic
//! module (`clock.rs`, `log.rs`, ...) or a function of `hypha_node::safe` that needs none.
//! `build.rs` generates the C++ half and the id of the build (`build_id`); the rules of the
//! functions are in `AGENTS.md`.

#![expect(unreachable_pub, reason = "the bridge macro declares its shared types `pub`")]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "the bridge macro puts the arguments of a call into one `unsafe` block"
)]

#[cfg(feature = "replay")]
use crate::clock::{clock_advance_sim_time, clock_enable_sim_time, clock_set_sim_time};
use crate::log::{log_enabled, log_module_register, log_write};
#[cfg(feature = "replay")]
use hypha_node::safe::clock_disable_sim_time;
use hypha_node::safe::{clock_is_sim_time, clock_now_nanos, clock_steady_now_nanos};

include!(concat!(env!("OUT_DIR"), "/bridge_id.rs"));

/// The id of the build that made this library: a hash of the generated C++ half. The SDK holds
/// the same hash from `bridge_id.h`, so a library from another build is refused.
fn build_id() -> u64 {
    BRIDGE_ID
}

#[cxx::bridge(namespace = "hypha::bridge")]
mod ffi {
    /// The result of a call that can fail: the code of a `HyphaStatus` (0 is `Ok`) and, for a
    /// refusal, the reason.
    struct Status {
        code: i32,
        reason: String,
    }

    /// The module that `log_module_register` registered; `id` is 0 unless `status` is `Ok`.
    struct LogModule {
        status: Status,
        id: u32,
    }

    extern "Rust" {
        /// The id of the build that made the library.
        fn build_id() -> u64;

        /// Framework time in nanoseconds since the Unix epoch (UTC), simulated while simulated
        /// time is enabled. Inside a cycle step it is the time of the step.
        fn clock_now_nanos() -> i64;
        /// The host monotonic clock in nanoseconds. It never follows simulated time.
        fn clock_steady_now_nanos() -> i64;
        /// Whether the active clock is simulated.
        fn clock_is_sim_time() -> bool;
        /// Enable simulated time at `initial_nanos`. `InvalidArgument` when it is negative.
        #[cfg(feature = "replay")]
        fn clock_enable_sim_time(initial_nanos: i64) -> Status;
        /// Disable simulated time and restore the UTC wall clock.
        #[cfg(feature = "replay")]
        fn clock_disable_sim_time();
        /// Set the simulated clock. `InvalidArgument` when it is off or `nanos` is negative.
        #[cfg(feature = "replay")]
        fn clock_set_sim_time(nanos: i64) -> Status;
        /// Advance the simulated clock. `InvalidArgument` when it is off or the span is negative.
        #[cfg(feature = "replay")]
        fn clock_advance_sim_time(delta_nanos: i64) -> Status;

        /// Register a module by name; the same name gives the same id. `InvalidArgument` for a
        /// name that is not 1 to 64 bytes of `A-Z a-z 0-9 _ /`; `ResourceLimit` for a new name
        /// once 256 modules exist.
        fn log_module_register(name: &[u8]) -> LogModule;
        /// Whether a line at `level` (a `HyphaLogLevel` value) on `module` reaches a target. An
        /// unknown module and an unknown level read as disabled.
        fn log_enabled(module: u32, level: u32) -> bool;
        /// Write one line. The text need not be UTF-8; a message above 16 KiB is cut. An
        /// unknown level is `InvalidArgument`; every other line is `Ok`, also one that no target
        /// takes. A refused line is counted.
        fn log_write(module: u32, level: u32, text: &[u8]) -> Status;
    }
}

pub(crate) use ffi::{LogModule, Status};
