use super::{CaptureClock, CycleHistory, NANOS_PER_SECOND};

/// A `RosTime` holds whole seconds in a `u32`. A negative stamp has negative
/// whole seconds, so it fails the same test.
pub(super) fn message_stamp_fits_ros_time(nanos: i64) -> bool {
    u32::try_from(nanos.div_euclid(NANOS_PER_SECOND)).is_ok()
}

/// A replay step takes the samples of `history` stamped before its cut: the history merges
/// later samples of several publishers after them.
pub(super) fn settle_history(history: &mut CycleHistory, clock: CaptureClock) {
    if let Some(bound) = clock.settled_bound() {
        history.settle(bound);
    }
}
