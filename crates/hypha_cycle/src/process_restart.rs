//! The rules of a restart after `/clock` went back: the run ends with `ClockRewound`, and
//! the process builds its node again (`hypha::runNode` does). The new node reads no
//! `/clock` sample of the old timeline.

use std::sync::atomic::{AtomicU64, Ordering};

/// The rewind this process last refused and has not restarted for yet. A process keeps
/// one, for its whole life.
#[derive(Debug, Default)]
pub struct RewindMarker {
    /// The host send time of the `/clock` sample that went back, or zero for none: every
    /// sample sent at or before it belongs to the old timeline.
    sent_nanos: AtomicU64,
}

impl RewindMarker {
    /// No rewind refused.
    #[must_use]
    pub const fn new() -> Self {
        Self { sent_nanos: AtomicU64::new(0) }
    }

    /// Record that the `/clock` sample sent at `sent_nanos` went back. The latest one counts.
    pub fn note(&self, sent_nanos: u64) {
        self.sent_nanos.fetch_max(sent_nanos.max(1), Ordering::SeqCst);
    }

    /// The send time of the refused sample, once: the node created next restarts for it.
    pub fn take(&self) -> Option<u64> {
        Some(self.sent_nanos.swap(0, Ordering::SeqCst)).filter(|&sent| sent != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewind_is_taken_once_by_the_node_created_next() {
        let marker = RewindMarker::new();
        assert_eq!(marker.take(), None, "no rewind, no restart");
        marker.note(40);
        assert_eq!(marker.take(), Some(40));
        assert_eq!(marker.take(), None, "a later node of the process does not wait");
    }

    #[test]
    fn the_latest_refused_sample_counts_and_a_zero_send_time_is_still_a_rewind() {
        let marker = RewindMarker::new();
        marker.note(40);
        marker.note(30);
        assert_eq!(marker.take(), Some(40));
        marker.note(0);
        assert_eq!(marker.take(), Some(1));
    }
}
