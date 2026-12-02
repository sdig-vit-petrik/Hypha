use std::sync::Arc;

use super::{BindingSlot, CaptureClock, CycleHistory, NANOS_PER_SECOND};

/// Whether two bindings read the same history.
pub(super) fn shares_history(a: &BindingSlot, b: &BindingSlot) -> bool {
    match (&a.history, &b.history) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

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
