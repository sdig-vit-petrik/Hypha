//! Indexed capture must preserve cut boundaries, wraparound and unordered arrivals.

use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureClock, CaptureMode, CycleHistory, InputVerdict,
    PinnedBytes, PinnedPayload, QueueOverflowPolicy, SampleOrigin,
};

struct Slot(Vec<u8>);

impl PinnedBytes for Slot {
    fn bytes(&self) -> &[u8] {
        &self.0
    }
}

fn queued(policy: QueueOverflowPolicy) -> BindingOptions {
    BindingOptions {
        mode: CaptureMode::Queued,
        silence_nanos: 0,
        max_samples_per_iteration: 1,
        overflow_policy: policy,
    }
}

#[test]
fn replay_cuts_keep_equal_stamps_for_the_next_step_across_cursor_wrap() {
    for policy in [QueueOverflowPolicy::Carry, QueueOverflowPolicy::DropOldest] {
        let mut history = CycleHistory::with_initial_sequence(8, u64::MAX - 1).expect("history");
        for stamp in [10, 10, 20, 20, 30] {
            history.push(&[1], 0, stamp);
        }
        let mut capture = BindingCapture::new(&history, CaptureMode::Queued, 1).expect("capture");
        let clock = CaptureClock::Replay { cut_nanos: 20 };
        capture.capture_on(&history, queued(policy), clock);
        let sequence =
            if policy == QueueOverflowPolicy::DropOldest { u64::MAX } else { u64::MAX - 1 };
        assert_eq!(capture.samples[0].sequence, sequence);
        assert_eq!(capture.received_total(), 2);
        let carrying = policy == QueueOverflowPolicy::Carry;
        assert_eq!(capture.work_limit_drops, u64::from(!carrying));
        if carrying {
            capture.capture_on(&history, queued(policy), clock);
            assert_eq!(capture.samples[0].sequence, u64::MAX);
        }
        capture.capture_on(&history, queued(policy), CaptureClock::Replay { cut_nanos: 30 });
        let sequence = u64::from(policy == QueueOverflowPolicy::DropOldest);
        assert_eq!(capture.samples[0].sequence, sequence);
        assert_eq!(capture.received_total(), 4);
        assert_eq!(capture.lost_since_capture, 0);
    }
}

#[test]
fn an_unordered_replay_queue_stops_at_the_first_unadmitted_arrival() {
    let mut history = CycleHistory::new(4).expect("history");
    for stamp in [10, 30, 20, 40] {
        history.push(&[1], 0, stamp);
    }
    let mut capture = BindingCapture::new(&history, CaptureMode::Queued, 1).expect("capture");
    let clock = CaptureClock::Replay { cut_nanos: 25 };
    capture.capture_on(&history, queued(QueueOverflowPolicy::Carry), clock);
    assert_eq!(capture.samples[0].framework_sent_nanos, 10);
    assert_eq!(capture.received_total(), 2);
    capture.capture_on(&history, queued(QueueOverflowPolicy::Carry), clock);
    assert_eq!(capture.samples.len(), 0);
    assert_eq!(capture.verdict, InputVerdict::Usable);
    for expected in [30, 20] {
        capture.capture_on(
            &history,
            queued(QueueOverflowPolicy::Carry),
            CaptureClock::Replay { cut_nanos: 35 },
        );
        assert_eq!(capture.samples[0].framework_sent_nanos, expected);
    }
}

#[test]
fn a_history_without_a_byte_limit_keeps_every_sample_within_its_depth() {
    // Only the depth bounds a history, not payload size.
    let mut history = CycleHistory::new(3).expect("history");
    for (stamp, bytes) in [(10, 1), (20, 64 << 10), (30, 1 << 20)] {
        history.push(&vec![1; bytes], 0, stamp);
    }
    let sizes: Vec<usize> =
        history.samples().iter().map(|sample| sample.payload.to_vec().len()).collect();
    assert_eq!(sizes, [1, 64 << 10, 1 << 20]);
    let sequence = history.push(&vec![1; 2 << 20], 0, 40);
    assert_eq!(sequence, 3);
    let stamps: Vec<u64> =
        history.samples().iter().map(|sample| sample.framework_sent_nanos).collect();
    assert_eq!(stamps, [20, 30, 40]);
    assert_eq!(history.stats().accepted, 4);
}

#[test]
fn timestamp_search_matches_retained_data_after_inversions_and_evictions() {
    let mut history = CycleHistory::new(5).expect("history");
    // Searches must work while descending pairs are retained and after they are gone.
    for stamp in [50, 20, 40, 10, 30, 40, 50, 60, 70] {
        history.push(&[1], 0, stamp);
        for cut in [0, 10, 20, 30, 40, 50, 60, 70, u64::MAX] {
            let expected =
                history.samples().iter().filter(|sample| sample.framework_sent_nanos > cut).count();
            assert_eq!(history.stamped_beyond(cut, 0), expected);
            assert_eq!(history.stamped_beyond(cut, u64::MAX), 0);
            let mut latest =
                BindingCapture::new(&history, CaptureMode::Latest, 1).expect("capture");
            latest.capture_on(
                &history,
                BindingOptions { mode: CaptureMode::Latest, ..queued(QueueOverflowPolicy::Carry) },
                CaptureClock::Replay { cut_nanos: cut },
            );
            let expected = history
                .samples()
                .iter()
                .rev()
                .find(|sample| sample.framework_sent_nanos < cut)
                .map(|sample| sample.sequence);
            assert_eq!(latest.samples.first().map(|sample| sample.sequence), expected);
        }
    }
}

/// Without an ordered stamp search the replay clock admits the samples one by one; the
/// oldest excess among the admitted ones is dropped and the newest assigned one is read.
#[test]
fn an_unordered_replay_queue_drops_its_oldest_admitted_excess() {
    let mut history = CycleHistory::new(8).expect("history");
    for stamp in [10, 5, 20, 30] {
        history.push(&[1], 0, stamp);
    }
    let mut capture = BindingCapture::new(&history, CaptureMode::Queued, 1).expect("capture");
    let clock = CaptureClock::Replay { cut_nanos: 25 };
    capture.capture_on(&history, queued(QueueOverflowPolicy::DropOldest), clock);
    let read: Vec<u64> = capture.samples.iter().map(|sample| sample.framework_sent_nanos).collect();
    assert_eq!(read, [20], "the samples stamped 10 and 5 were dropped, 30 is past the cut");
    assert_eq!(capture.work_limit_drops, 2);
    assert_eq!(capture.counters.work_limit_drops_total, 2);
    assert_eq!(capture.received_total(), 3);
}

#[test]
fn a_history_holds_at_least_one_sample() {
    assert!(CycleHistory::new(0).is_none());
    assert!(CycleHistory::with_initial_sequence(0, 7).is_none());
    assert!(CycleHistory::with_initial_sequence(1, 7).is_some());
}

/// A cursor older than every retained sample starts before all of them.
#[test]
fn discarding_from_a_cursor_that_was_evicted_drops_every_retained_sample() {
    let mut history = CycleHistory::new(2).expect("history");
    for stamp in [1, 2, 3] {
        history.push(&[1], 0, stamp);
    }
    assert_eq!(history.samples().front().map(|sample| sample.sequence), Some(1));
    history.discard_from(0);
    assert!(history.samples().is_empty());
    assert_eq!(history.stats().accepted, 1, "the two dropped samples are not counted");
}

/// A source that only `Latest` bindings read stores the newest sample of each drain, which
/// leaves gaps in the sequences. A queued binding added later takes each new sample once.
#[test]
fn a_queued_binding_added_behind_a_gap_takes_each_new_sample_once() {
    let mut history = CycleHistory::new(8).expect("history");
    for stamp in [3, 6, 9] {
        history.count_unstored(2);
        history.push(&[1], 0, stamp);
    }
    let mut capture = BindingCapture::new(&history, CaptureMode::Queued, 1).expect("capture");
    let options =
        BindingOptions { max_samples_per_iteration: 8, ..queued(QueueOverflowPolicy::Carry) };
    let mut read = Vec::new();
    for stamp in [10, 11, 12] {
        history.push(&[1], 0, stamp);
        capture.capture(&history, options, 100);
        read.extend(capture.samples.iter().map(|sample| sample.framework_sent_nanos));
    }
    assert_eq!(read.split_off(read.len() - 3), [10, 11, 12], "after {read:?}");
    assert_eq!(capture.counters.overrun_total, 0);
}

/// A drain reads the queue of one publisher after the other.
#[test]
fn the_samples_of_a_drain_are_kept_in_send_order_behind_those_of_the_drain_before() {
    let mut history = CycleHistory::new(8).expect("history");
    // (publisher, sent, its sequence); two samples sent at one instant keep their order.
    let drains = [
        vec![(1, 50, 0)],
        vec![(1, 10, 1), (1, 30, 2), (1, 30, 3), (2, 20, 0), (2, 30, 1), (2, 40, 2)],
    ];
    for drain in drains {
        history.begin_batch();
        for (publisher_id, sent, sequence) in drain {
            history.push_from(&[], sent, 0, SampleOrigin { publisher_id, sequence });
        }
    }
    let kept: Vec<_> = history
        .samples()
        .iter()
        .map(|sample| (sample.origin.publisher_id, sample.origin.sequence))
        .collect();
    assert_eq!(kept, [(1, 0), (1, 1), (2, 0), (1, 2), (1, 3), (2, 1), (2, 2)]);
}

/// With no queued binding, the slot of a sample goes back unread and leaves it without bytes. A
/// queued binding added later starts after it.
#[test]
fn a_queued_binding_added_behind_a_released_sample_reads_only_samples_with_bytes() {
    let mut history = CycleHistory::new(8).expect("history");
    for byte in [1, 2, 3] {
        let pin = PinnedPayload::new(Box::new(Slot(vec![byte])));
        history.push_pinned(std::sync::Arc::clone(&pin), 1, 1, SampleOrigin::default());
        assert!(byte > 2 || pin.release());
    }
    let mut capture = BindingCapture::new(&history, CaptureMode::Queued, 8).expect("capture");
    let options =
        BindingOptions { max_samples_per_iteration: 8, ..queued(QueueOverflowPolicy::Carry) };
    capture.capture(&history, options, 100);
    let read: Vec<_> = capture.samples.iter().map(|sample| sample.payload.to_vec()).collect();
    assert_eq!(read, [[3]]);
}

/// A sample read in place that is evicted gives its slot in the history to a copied one;
/// the pin keeps the bytes for whoever else holds it.
#[test]
fn an_evicted_pinned_sample_makes_room_for_a_copied_one() {
    let mut history = CycleHistory::new(1).expect("history");
    let pin = PinnedPayload::new(Box::new(Slot(vec![7])));
    history.push_pinned(std::sync::Arc::clone(&pin), 1, 1, SampleOrigin::default());
    assert!(history.samples()[0].payload.as_pinned().is_some());

    history.push(&[9, 9], 2, 2);
    let newest = &history.samples()[0];
    assert!(newest.payload.as_pinned().is_none());
    assert_eq!(newest.payload.to_vec(), [9, 9]);
    assert_eq!((newest.sequence, newest.transport_sent_nanos), (1, 2));
    assert!(pin.in_place(), "the evicted sample's bytes stay with the pin");
}
