//! The timestamp-inversion count of a history, which only the replay search reads.

#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

use super::{CycleHistory, SampleOrigin};

fn push(history: &mut CycleHistory, publisher_id: u64, stamp: u64) {
    history.push_from(&[1], stamp, stamp, SampleOrigin { publisher_id, sequence: 0 });
}

fn stamps(history: &CycleHistory) -> Vec<u64> {
    history.samples().iter().map(|sample| sample.framework_sent_nanos).collect()
}

/// A sample merged between two samples that already sort the wrong way round splits that
/// pair, and is itself stamped below the one before it: the count stays at one.
#[test]
fn a_merge_that_splits_an_inverted_pair_moves_the_inversion_and_keeps_the_count() {
    let mut history = CycleHistory::new(8).expect("a history");
    push(&mut history, 1, 10);
    push(&mut history, 2, 5);
    assert_eq!(history.timestamp_inversions, 1, "arrival order left 10 before 5");
    history.settle(0);
    // Publisher 1 may not pass its own sample at 10; it passes the sample of publisher 2.
    push(&mut history, 1, 3);
    assert_eq!(stamps(&history), [10, 3, 5]);
    assert_eq!(history.timestamp_inversions, 1, "10 before 3 now; 3 before 5 is in order");
}

/// The count follows the evictions of the samples that start an inverted pair.
#[test]
fn the_count_falls_to_zero_when_the_inverted_pair_is_evicted() {
    let mut history = CycleHistory::new(3).expect("a history");
    push(&mut history, 1, 10);
    push(&mut history, 2, 5);
    push(&mut history, 2, 6);
    assert_eq!(history.timestamp_inversions, 1);
    push(&mut history, 2, 7);
    assert_eq!(stamps(&history), [5, 6, 7]);
    assert_eq!(history.timestamp_inversions, 0);
    assert!(history.replay_end(|sent| sent < 7).is_some());
}
