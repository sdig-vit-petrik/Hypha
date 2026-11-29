use std::sync::Arc;

use super::{BindingCapture, BindingSlot, CaptureClock, CycleHistory, NANOS_PER_SECOND};

/// Whether two bindings read the same history.
pub(super) fn shares_history(a: &BindingSlot, b: &BindingSlot) -> bool {
    match (&a.history, &b.history) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

pub(super) fn rotate_index(start: usize, offset: usize, length: usize) -> usize {
    let distance_to_end = length.saturating_sub(start);
    if offset >= distance_to_end {
        offset.saturating_sub(distance_to_end)
    } else {
        start.saturating_add(offset)
    }
}

/// A `RosTime` holds whole seconds in a `u32`. A negative stamp has negative
/// whole seconds, so it fails the same test.
pub(super) fn message_stamp_fits_ros_time(nanos: i64) -> bool {
    u32::try_from(nanos.div_euclid(NANOS_PER_SECOND)).is_ok()
}

/// A replay step takes the samples of `history` stamped before its cut: the history merges
/// later samples of several publishers after them. An input on another clock, whose stamps
/// the cut does not measure, is not settled.
pub(super) fn settle_history(
    history: &mut CycleHistory,
    capture: Option<&BindingCapture>,
    clock: CaptureClock,
) {
    let on_data_time = capture.is_some_and(|capture| !capture.host_clock());
    if let Some(bound) = clock.settled_bound().filter(|_| on_data_time) {
        history.settle(bound);
    }
}
