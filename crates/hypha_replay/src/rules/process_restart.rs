//! The rules of a restart after `/clock` went back: the run ends with `ClockRewound`, and
//! the process builds its node again (`hypha::runNode` does). The new node of the same
//! name reads no `/clock` sample of the old timeline.

use std::sync::Mutex;

/// The rewinds this process refused, by node name, that no node of that name has
/// restarted for yet.
#[derive(Debug, Default)]
pub struct RewindMarker {
    /// Each node name with the host send time of the `/clock` sample that went back, at
    /// least one: every sample sent at or before it belongs to the old timeline.
    rewound: Mutex<Vec<(String, u64)>>,
}

impl RewindMarker {
    /// No rewind refused.
    #[must_use]
    pub const fn new() -> Self {
        Self { rewound: Mutex::new(Vec::new()) }
    }

    /// Record that `node` refused the `/clock` sample sent at `sent_nanos`. The latest one
    /// counts.
    pub fn note(&self, node: &str, sent_nanos: u64) {
        let sent_nanos = sent_nanos.max(1);
        let mut rewound = crate::locked(&self.rewound);
        match rewound.iter_mut().find(|(name, _)| name == node) {
            Some((_, sent)) => *sent = (*sent).max(sent_nanos),
            None => rewound.push((node.to_owned(), sent_nanos)),
        }
    }

    /// The send time of the sample `node` refused, once: the node of that name created
    /// next restarts for it. A node of another name does not.
    pub fn take(&self, node: &str) -> Option<u64> {
        let mut rewound = crate::locked(&self.rewound);
        let index = rewound.iter().position(|(name, _)| name == node)?;
        Some(rewound.swap_remove(index).1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewind_is_taken_once_by_the_next_node_of_the_same_name() {
        let marker = RewindMarker::new();
        assert_eq!(marker.take("a"), None, "no rewind, no restart");
        marker.note("a", 40);
        assert_eq!(marker.take("b"), None, "a node of another name does not wait");
        assert_eq!(marker.take("a"), Some(40));
        assert_eq!(marker.take("a"), None, "a later node of the process does not wait");
    }

    #[test]
    fn the_latest_refused_sample_counts_and_a_zero_send_time_is_still_a_rewind() {
        let marker = RewindMarker::new();
        marker.note("a", 40);
        marker.note("a", 30);
        marker.note("b", 20);
        assert_eq!(marker.take("a"), Some(40));
        assert_eq!(marker.take("b"), Some(20), "each node keeps its own rewind");
        marker.note("a", 0);
        assert_eq!(marker.take("a"), Some(1));
    }
}
