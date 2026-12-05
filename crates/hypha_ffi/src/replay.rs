//! Simulated time and the replay, as the C ABI reaches them: `hypha_replay` with the
//! `replay` feature, and a refusal with `NotAvailable` without it. A vehicle build
//! (`--no-default-features`) keeps every C function, so one header serves both builds.

#[cfg(feature = "replay")]
pub(crate) use hypha_node::safe::{
    clock_advance_sim_time, clock_enable_sim_time, clock_set_sim_time, cycle_expect_participant,
    cycle_set_clock_driver,
};

/// Make the replay the timeline source of this process, before its first node.
#[cfg(feature = "replay")]
pub(crate) fn install() {
    hypha_replay::install();
}

#[cfg(not(feature = "replay"))]
pub(crate) use off::*;

/// The refusals of a build without the `replay` feature: the same Rust signatures as the
/// live functions, each refusing with `NotAvailable` and saying why.
#[cfg(not(feature = "replay"))]
mod off {
    use hypha_node::HyphaClockDriverOptions;
    use hypha_node::safe::{CycleId, HyphaWaitSet};
    use hypha_node::status::Error;

    /// Refuse `what`: this library has no simulated time.
    fn refuse(what: &str) -> Error {
        hypha_node::last_error::refuse(
            Error::NotAvailable,
            &format!("{what} is refused: this library is built without simulated time"),
        )
    }

    /// A process without simulated time stays on host time: nothing to install.
    pub(crate) const fn install() {}

    pub(crate) fn clock_enable_sim_time(_initial_nanos: i64) -> Result<(), Error> {
        Err(refuse("hypha_clock_enable_sim_time"))
    }

    pub(crate) fn clock_set_sim_time(_nanos: i64) -> Result<(), Error> {
        Err(refuse("hypha_clock_set_sim_time"))
    }

    pub(crate) fn clock_advance_sim_time(_delta_nanos: i64) -> Result<(), Error> {
        Err(refuse("hypha_clock_advance_sim_time"))
    }

    pub(crate) fn cycle_set_clock_driver(
        _set: &HyphaWaitSet,
        _cycle: CycleId,
        _options: HyphaClockDriverOptions,
    ) -> Result<(), Error> {
        Err(refuse("hypha_cycle_set_clock_driver"))
    }

    pub(crate) fn cycle_expect_participant(
        _set: &HyphaWaitSet,
        _cycle: CycleId,
        _name: &str,
    ) -> Result<(), Error> {
        Err(refuse("hypha_cycle_expect_participant"))
    }
}
