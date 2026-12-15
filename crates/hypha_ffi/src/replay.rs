//! The timeline source of the nodes of this library: `hypha_replay` when the `replay`
//! feature is enabled, and host-only time in a vehicle build (`--no-default-features`).

/// The timeline source of the nodes of this library: the replay, which follows `/clock` and
/// drives it.
#[cfg(feature = "replay")]
pub(crate) fn source() -> &'static dyn hypha_node::timeline::TimelineSource {
    hypha_replay::source()
}

/// A library without simulated time keeps its nodes on host time and refuses `HYPHA_USE_SIM_TIME`.
#[cfg(not(feature = "replay"))]
pub(crate) fn source() -> &'static dyn hypha_node::timeline::TimelineSource {
    &hypha_node::timeline::HostOnly
}
