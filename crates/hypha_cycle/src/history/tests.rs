//! The capacity of a history, and its timestamp-inversion count, which only the replay
//! search reads.

use super::{CycleHistory, HistoryStats, SampleOrigin};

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

/// Equal stamps are in order where they arrive, where one is merged between them and where one
/// is evicted. A count that fell to zero early would search unordered samples as ordered ones.
#[test]
fn equal_stamps_are_no_inversion() {
    let mut history = CycleHistory::new(4).expect("a history");
    for (publisher, stamp) in [(1, 30), (1, 10), (3, 10)] {
        push(&mut history, publisher, stamp);
    }
    assert_eq!(history.timestamp_inversions, 1, "30 before 10");
    history.settle(0);
    push(&mut history, 2, 10);
    let publishers: Vec<u64> = history.samples().iter().map(|s| s.origin.publisher_id).collect();
    assert_eq!(publishers, [1, 1, 2, 3], "merged between the two stamped 10");
    assert_eq!(history.timestamp_inversions, 1);

    let mut history = CycleHistory::new(3).expect("a history");
    for stamp in [10, 10, 5, 6] {
        push(&mut history, 1, stamp);
    }
    assert_eq!(stamps(&history), [10, 5, 6]);
    assert_eq!(history.timestamp_inversions, 1, "10 before 5 is still retained");
}

/// In a batch, samples go in send order on the host clock. A wall clock that stepped back
/// between two sends stamps the later one lower: the pair is counted, whichever comes first.
#[test]
fn a_wall_clock_that_steps_back_leaves_an_inversion_in_a_batch() {
    let origin = |publisher_id| SampleOrigin { publisher_id, sequence: 0 };
    // (sent on the host clock, stamped, publisher)
    let earlier = (1, 20, 1);
    let later = (2, 10, 2);
    for arrivals in [[earlier, later], [later, earlier]] {
        let mut history = CycleHistory::new(4).expect("a history");
        history.begin_batch();
        for (sent, stamp, publisher) in arrivals {
            history.push_from(&[1], sent, stamp, origin(publisher));
        }
        assert_eq!(stamps(&history), [20, 10], "in send order: {arrivals:?}");
        assert_eq!(history.timestamp_inversions, 1, "{arrivals:?}");
    }
}

#[test]
fn a_history_grows_to_the_depth_asked_for_and_never_shrinks() {
    let mut history = CycleHistory::new(2).expect("a history");
    for (asked, depth) in [(1, 2), (3, 3), (2, 3)] {
        history.ensure_capacity(asked);
        for stamp in 1..=5 {
            push(&mut history, 1, stamp);
        }
        assert_eq!(history.samples().len(), depth, "after asking for {asked}");
    }
}

/// The next sequence goes on, so a cursor of before the reset reads no sample twice.
#[test]
fn a_reset_forgets_the_samples_the_counts_and_the_replay() {
    let mut history = CycleHistory::new(2).expect("a history");
    for stamp in [30, 20, 10] {
        push(&mut history, 1, stamp);
    }
    history.settle(0);
    history.reset();
    assert_eq!((history.samples().len(), history.stats()), (0, HistoryStats::default()));
    assert_eq!((history.timestamp_inversions, history.newest_evicted_sent_nanos()), (0, None));
    push(&mut history, 1, 30);
    push(&mut history, 2, 10);
    assert_eq!(stamps(&history), [30, 10], "arrival order again, not merged by stamp");
    assert_eq!(history.samples()[0].sequence, 3);
}
