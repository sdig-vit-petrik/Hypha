//! The exact ABI revision and `#define` constants of the C header.
//!
//! cbindgen writes only this crate's constants and expands no macros, so each
//! `hypha_node` constant is repeated here as a literal, checked by `same_as_node!`.

include!(concat!(env!("OUT_DIR"), "/abi_revision.rs"));

/// Returns the ABI revision compiled into this shared library.
///
/// C and C++ clients must compare this exactly with `HYPHA_ABI_REVISION` before any
/// other ABI call; no other call checks the caller's revision.
#[unsafe(no_mangle)]
pub extern "C" fn hypha_abi_revision() -> u32 {
    ABI_REVISION
}

/// Asserts at compile time that `$name` equals `hypha_node::$module::$name`.
macro_rules! same_as_node {
    ($name:ident, $($module:ident)::+) => {
        const _: () = assert!($name == hypha_node::$($module::)+$name);
    };
}

/// Freshness verdict: the newest admitted sample is within the silence limit (for a latest
/// binding with none retained, its held sample). A queued binding with no new sample is
/// usable. The three verdict codes are those of the `hypha_msgs/RequiredInput` verdict.
pub const HYPHA_CYCLE_VERDICT_USABLE: u32 = 0;
same_as_node!(HYPHA_CYCLE_VERDICT_USABLE, cycle::types);

/// Freshness verdict: no sample admitted since the binding was created.
pub const HYPHA_CYCLE_VERDICT_NEVER_ARRIVED: u32 = 1;
same_as_node!(HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, cycle::types);

/// Freshness verdict: the newest admitted sample is older than the silence limit or stamped
/// after the capture clock.
pub const HYPHA_CYCLE_VERDICT_STALE: u32 = 2;
same_as_node!(HYPHA_CYCLE_VERDICT_STALE, cycle::types);

/// The SDK default of `HyphaCycleBindingOptions::max_samples_per_iteration`.
pub const HYPHA_DEFAULT_ARRIVALS_PER_STEP: usize = 8;
same_as_node!(HYPHA_DEFAULT_ARRIVALS_PER_STEP, cycle::types);

/// The SDK default of `HyphaSubscriberOptions::no_publisher_warning_after_nanos`; the
/// ABI value zero disables the warning.
pub const HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS: u64 = 5_000_000_000;
same_as_node!(HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS, subscriber);
