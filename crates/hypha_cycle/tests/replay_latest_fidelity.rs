//! Replay on a Latest binding: an evicted sample that a step still to run could have
//! selected is lost, and one that a retained sample before the cut supersedes is not.
#![cfg(test)]
#![expect(
    clippy::arithmetic_side_effects,
    reason = "test timestamps and counters are small known constants"
)]

use hypha_cycle::{
    BindingCapture, BindingOptions, CaptureClock, CaptureMode, CycleHistory, InputVerdict,
    QueueOverflowPolicy,
};

const MS: u64 = 1_000_000;

const LATEST: BindingOptions = BindingOptions {
    mode: CaptureMode::Latest,
    silence_nanos: 0,
    max_samples_per_iteration: 1,
    overflow_policy: QueueOverflowPolicy::DropOldest,
};

/// First sequences around the wrap: no rule depends on where a history starts to count.
const FIRST_SEQUENCES: [u64; 3] = [u64::MAX - 1, u64::MAX, 0];

/// A history of `depth` samples and a Latest binding on it, before any sample.
fn latest_on(depth: usize) -> (CycleHistory, BindingCapture) {
    latest_from(depth, 0)
}

/// [`latest_on`] whose first sample gets the sequence `first`.
fn latest_from(depth: usize, first: u64) -> (CycleHistory, BindingCapture) {
    let history = CycleHistory::with_initial_sequence(depth, first).unwrap();
    let binding = BindingCapture::new(&history, CaptureMode::Latest, 1).unwrap();
    (history, binding)
}

/// Push one sample per stamp, in ms, on both clocks.
fn push_ms(history: &mut CycleHistory, stamps: impl IntoIterator<Item = u64>) {
    for stamp in stamps {
        history.push(&[0u8; 4], stamp * MS, stamp * MS);
    }
}

/// The stamps from `first` through `last` ms, every 10 ms.
fn every_10_ms(first: u64, last: u64) -> impl Iterator<Item = u64> {
    (first..=last).step_by(10)
}

/// Run the replay step at `cut_ms` and return the stamp of the sample it took, in ms. An input
/// without a limit is usable exactly when it holds a value from before the cut, also one that
/// the history has evicted.
fn step(binding: &mut BindingCapture, history: &CycleHistory, cut_ms: u64) -> Option<u64> {
    binding.capture_on(history, LATEST, CaptureClock::Replay { cut_nanos: cut_ms * MS });
    let has_value = binding.held().is_some_and(|held| held.framework_sent_nanos < cut_ms * MS);
    assert_eq!(binding.verdict == InputVerdict::Usable, has_value, "at {cut_ms}");
    binding.samples.last().map(|sample| sample.framework_sent_nanos / MS)
}

#[test]
fn a_50_hz_topic_drained_every_100_ms_is_stepped_without_a_loss() {
    let (mut history, mut binding) = latest_on(256);
    let mut seen = Vec::new();
    for chunk in 0..4 {
        let deadlines: Vec<u64> = (1..=5).map(|i| chunk * 100 + i * 20).collect();
        push_ms(&mut history, deadlines.iter().copied());
        seen.extend(deadlines.iter().map(|&cut| step(&mut binding, &history, cut)));
    }
    let expected: Vec<_> = std::iter::once(None).chain((1..20).map(|i| Some(i * 20))).collect();
    assert_eq!(seen, expected);
    assert_eq!(binding.counters.overrun_total, 0);
}

#[test]
fn an_unread_eviction_that_a_retained_sample_supersedes_is_no_loss() {
    // Issue #222: a queue of 10, so a history of 11, and a 100 Hz topic.
    for first in FIRST_SEQUENCES {
        let (mut history, mut binding) = latest_from(11, first);
        push_ms(&mut history, every_10_ms(10, 100));
        assert_eq!(step(&mut binding, &history, 100), Some(90));
        // Evicts 100, which the step at 100 left unread; 190 supersedes it at 200.
        push_ms(&mut history, every_10_ms(110, 210));
        assert_eq!(step(&mut binding, &history, 200), Some(190));
        assert_eq!(binding.counters.overrun_total, 0, "first {first}");
    }
}

#[test]
fn many_evictions_in_one_interval_are_no_loss_when_the_step_selects_a_retained_sample() {
    let (mut history, mut binding) = latest_on(3);
    // The first step: 10..60 are evicted before any step read them; 90 supersedes them.
    push_ms(&mut history, every_10_ms(10, 90));
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    assert_eq!(binding.lost_since_capture, 0);
    // 100..160 are evicted; 190 supersedes them.
    push_ms(&mut history, every_10_ms(100, 190));
    assert_eq!(step(&mut binding, &history, 200), Some(190));
    assert_eq!(binding.lost_since_capture, 0);
    // Nothing new: the step holds 190.
    assert_eq!(step(&mut binding, &history, 300), Some(190));
    assert_eq!(binding.counters.overrun_total, 0);
}

#[test]
fn evicting_the_sample_a_step_is_due_is_a_loss() {
    for first in FIRST_SEQUENCES {
        let (mut history, mut binding) = latest_from(3, first);
        push_ms(&mut history, every_10_ms(10, 90));
        assert_eq!(step(&mut binding, &history, 100), Some(90));
        // 190, the newest sample before 200, is evicted with every unread one before it, and
        // every retained sample is stamped at or after 200.
        push_ms(&mut history, every_10_ms(100, 220));
        assert_eq!(step(&mut binding, &history, 200), None);
        assert_eq!(binding.lost_since_capture, 10, "100..190 were never read, first {first}");
        assert_eq!(step(&mut binding, &history, 300), Some(220));
        assert_eq!(binding.lost_since_capture, 0, "a loss is counted once");
        assert_eq!(binding.counters.overrun_total, 10);
    }
}

#[test]
fn an_eviction_with_no_retained_sample_before_the_cut_is_a_loss_whatever_its_stamp() {
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, every_10_ms(10, 90));
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    // 205 is evicted. The capture at 200 does not know the next deadline, so it cannot
    // tell whether 235 supersedes 205 there: it counts the loss. This errs towards a loss
    // only when more samples than the history holds are stamped from the cut through the
    // newest, here 205..235 in a history of 3.
    push_ms(&mut history, [205, 215, 225, 235]);
    assert_eq!(step(&mut binding, &history, 200), None);
    assert_eq!(binding.lost_since_capture, 1);
    assert_eq!(step(&mut binding, &history, 300), Some(235));
}

#[test]
fn a_retained_sample_a_reader_rejected_supersedes_no_eviction() {
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, every_10_ms(10, 90));
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    // Retains 170, 180 and 190; 100..160 are evicted.
    push_ms(&mut history, every_10_ms(100, 190));
    let retained: Vec<u64> = history.samples().iter().map(|sample| sample.sequence).collect();
    // With 190 rejected the step selects 180, which still supersedes every eviction.
    let mut partly = binding.clone();
    let mut partly_rejected = history.clone();
    assert!(partly_rejected.reject(retained[2]));
    assert_eq!(step(&mut partly, &partly_rejected, 200), Some(180));
    assert_eq!(partly.lost_since_capture, 0);
    // With all three rejected the step would have taken 160, which is gone.
    for sequence in retained {
        assert!(history.reject(sequence));
    }
    assert_eq!(step(&mut binding, &history, 200), None);
    assert_eq!(binding.lost_since_capture, 7);
}

#[test]
fn a_latest_binding_on_host_time_counts_no_eviction() {
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, every_10_ms(10, 90));
    binding.capture(&history, LATEST, 1_000 * MS);
    push_ms(&mut history, every_10_ms(100, 220));
    binding.capture(&history, LATEST, 2_000 * MS);
    assert_eq!(binding.samples.last().map(|sample| sample.framework_sent_nanos / MS), Some(220));
    assert_eq!(binding.lost_since_capture, 0);
    assert_eq!(binding.counters.overrun_total, 0);
}

/// The step at 100 takes 90; 180 and 190 arrive, and the step at 200 takes 190, which a
/// reader then rejects as undecodable: by the step itself through
/// [`BindingCapture::reject`] when `own`, else by another reader of the history. Returns
/// the history and the binding after the step at 200.
fn reject_the_sample_the_step_at_200_took(
    depth: usize,
    own: bool,
) -> (CycleHistory, BindingCapture) {
    let (mut history, mut binding) = latest_on(depth);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    push_ms(&mut history, [180, 190]);
    assert_eq!(step(&mut binding, &history, 200), Some(190));
    assert_eq!(binding.lost_since_capture, 0);
    let taken = binding.samples[0].sequence;
    assert!(history.reject(taken));
    if own {
        binding.reject(&history, taken);
    }
    (history, binding)
}

#[test]
fn an_eviction_counts_when_a_reader_rejects_the_sample_that_superseded_it() {
    for own in [true, false] {
        // Faithful: the history keeps 180, which the step at 300 takes.
        let (history, mut faithful) = reject_the_sample_the_step_at_200_took(8, own);
        assert_eq!(step(&mut faithful, &history, 300), Some(180), "own {own}");
        assert_eq!(faithful.counters.overrun_total, 0, "own {own}");
        // A history of one evicted 180 before the step at 200: it is lost.
        let (history, mut lossy) = reject_the_sample_the_step_at_200_took(1, own);
        assert_eq!(step(&mut lossy, &history, 300), None, "own {own}");
        assert_eq!(lossy.counters.overrun_total, 1, "own {own}");
    }
}

#[test]
fn an_eviction_counts_when_the_rejected_superseding_sample_is_evicted_before_the_next_step() {
    let (mut history, mut faithful) = reject_the_sample_the_step_at_200_took(8, false);
    push_ms(&mut history, [305]);
    assert_eq!(step(&mut faithful, &history, 300), Some(180));
    // The drain evicts 190 and with it the history's record of its rejection.
    let (mut history, mut lossy) = reject_the_sample_the_step_at_200_took(1, false);
    push_ms(&mut history, [305]);
    assert!(!history.is_rejected(lossy.held().unwrap().sequence));
    assert_eq!(step(&mut lossy, &history, 300), None);
    // 180, and 190 too: the capture cannot tell an evicted rejected sample from another.
    assert_eq!(lossy.lost_since_capture, 2);
}

#[test]
fn a_passed_sample_evicted_after_its_step_is_lost_unless_the_binding_holds_it() {
    // At 200 the history holds 90, 180 and 190: the step takes 190 and passes 180, which
    // a drain then evicts with 190 retained.
    let (mut history, mut faithful) = reject_the_sample_the_step_at_200_took(8, false);
    push_ms(&mut history, [300, 305]);
    assert_eq!(step(&mut faithful, &history, 300), Some(180));
    // The step's own rejection falls back to 180 at once, and the binding holds it.
    let (mut history, mut own) = reject_the_sample_the_step_at_200_took(3, true);
    assert_eq!(own.held().map(|held| held.framework_sent_nanos / MS), Some(180));
    push_ms(&mut history, [300, 305]);
    assert_eq!(step(&mut own, &history, 300), None);
    assert_eq!(own.held().map(|held| held.framework_sent_nanos / MS), Some(180));
    assert_eq!(own.lost_since_capture, 0);
    // Another reader's rejection leaves the binding holding 190: 180 is lost.
    let (mut history, mut other) = reject_the_sample_the_step_at_200_took(3, false);
    push_ms(&mut history, [300, 305]);
    assert_eq!(step(&mut other, &history, 300), None);
    assert_eq!(other.lost_since_capture, 1);
}

#[test]
fn a_superseding_sample_evicted_without_a_rejection_keeps_its_evictions_uncounted() {
    let (mut history, mut binding) = latest_on(2);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    // 170 is evicted; 190 supersedes it and 180.
    push_ms(&mut history, [170, 180, 190]);
    assert_eq!(step(&mut binding, &history, 200), Some(190));
    // 180 and 190 are evicted, 190 unrejected: no step can take 170 or 180 again.
    push_ms(&mut history, [305, 315]);
    assert_eq!(step(&mut binding, &history, 300), None);
    assert_eq!(binding.lost_since_capture, 0);
    assert_eq!(binding.counters.overrun_total, 0);
}

#[test]
fn two_publishers_out_of_stamp_order_supersede_by_arrival() {
    // Selection is by arrival: the newest arrival before the cut supersedes every
    // eviction, whatever the stamps of the two publishers.
    for depth in [3, 16] {
        let (mut history, mut binding) = latest_on(depth);
        push_ms(&mut history, [90]);
        assert_eq!(step(&mut binding, &history, 100), Some(90));
        push_ms(&mut history, [150, 120, 190, 160]);
        assert_eq!(step(&mut binding, &history, 200), Some(160), "depth {depth}");
        assert_eq!(binding.lost_since_capture, 0, "depth {depth}");
    }
}

#[test]
fn several_deadlines_after_one_drain_count_an_eviction_once() {
    // One drain, then the steps at 160, 180, 190 and 200.
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    push_ms(&mut history, every_10_ms(110, 190));
    // 150, the newest sample before 160, is gone with 110..160.
    assert_eq!(step(&mut binding, &history, 160), None);
    assert_eq!(binding.lost_since_capture, 6);
    assert_eq!(step(&mut binding, &history, 180), Some(170));
    assert_eq!(step(&mut binding, &history, 190), Some(180));
    assert_eq!(step(&mut binding, &history, 200), Some(190));
    assert_eq!(binding.lost_since_capture, 0);
    assert_eq!(binding.counters.overrun_total, 6);

    // The same drain, first stepped at 180: 170 supersedes every eviction.
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    push_ms(&mut history, every_10_ms(110, 190));
    let taken: Vec<Option<u64>> =
        [180, 190, 200].iter().map(|cut| step(&mut binding, &history, *cut)).collect();
    assert_eq!(taken, [Some(170), Some(180), Some(190)]);
    assert_eq!(binding.counters.overrun_total, 0);
}

#[test]
fn a_latest_and_a_queued_binding_on_one_history_count_their_own_losses() {
    let queued_options =
        BindingOptions { mode: CaptureMode::Queued, max_samples_per_iteration: 4, ..LATEST };
    let (mut history, mut latest) = latest_on(3);
    let mut queued = BindingCapture::new(&history, CaptureMode::Queued, 4).unwrap();
    push_ms(&mut history, [80, 90]);
    let cut = CaptureClock::Replay { cut_nanos: 100 * MS };
    queued.capture_on(&history, queued_options, cut);
    assert_eq!(step(&mut latest, &history, 100), Some(90));
    // 110..160 are evicted: the queued binding read none of them, the latest one needs
    // only 190.
    push_ms(&mut history, every_10_ms(110, 190));
    let cut = CaptureClock::Replay { cut_nanos: 200 * MS };
    queued.capture_on(&history, queued_options, cut);
    assert_eq!(step(&mut latest, &history, 200), Some(190));
    assert_eq!(queued.lost_since_capture, 6);
    assert_eq!(latest.lost_since_capture, 0);
}

/// 90 is taken at 100. Then 250, from a publisher that stamps ahead of the clock, and
/// 150 arrive: the step at 200 takes 150, the newest arrival before the cut, and passes
/// 250. A reader rejects 150: the step itself through [`BindingCapture::reject`] when
/// `own`, else another reader of the history.
fn passed_ahead_then_rejected(own: bool, first: u64) -> (CycleHistory, BindingCapture) {
    let (mut history, mut binding) = latest_from(4, first);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    push_ms(&mut history, [250, 150]);
    assert_eq!(step(&mut binding, &history, 200), Some(150));
    let taken = binding.samples[0].sequence;
    assert!(history.reject(taken));
    if own {
        binding.reject(&history, taken);
    }
    (history, binding)
}

#[test]
fn a_sample_passed_for_one_a_reader_rejected_counts_when_it_is_evicted() {
    for first in FIRST_SEQUENCES {
        for own in [false, true] {
            let (mut history, mut binding) = passed_ahead_then_rejected(own, first);
            // 90, 250 and 150 are evicted, and nothing retained is before 300.
            push_ms(&mut history, [305, 315, 325, 335]);
            assert_eq!(step(&mut binding, &history, 300), None, "own {own}, first {first}");
            // 250, which was due at 300, and the rejected 150: an evicted sample that may
            // have been rejected counts.
            assert_eq!(binding.lost_since_capture, 2, "own {own}, first {first}");
        }
    }
}

#[test]
fn the_samples_two_steps_passed_all_count_when_both_selections_were_rejected() {
    let (mut history, mut binding) = passed_ahead_then_rejected(false, 0);
    push_ms(&mut history, [260, 210]);
    assert_eq!(step(&mut binding, &history, 220), Some(210));
    assert!(history.reject(binding.samples[0].sequence));
    push_ms(&mut history, [305, 315, 325, 335]);
    assert_eq!(step(&mut binding, &history, 300), None);
    assert_eq!(binding.lost_since_capture, 4, "250, 150, 260 and 210");
}

#[test]
fn a_step_that_falls_back_to_an_older_sample_keeps_the_passed_one_counted() {
    for own in [false, true] {
        let (mut history, mut binding) = passed_ahead_then_rejected(own, 0);
        // At 210, 150 is rejected and 250 not admitted yet: the step takes 90 again.
        assert_eq!(step(&mut binding, &history, 210), Some(90), "own {own}");
        push_ms(&mut history, [305, 315, 325, 335]);
        // 250 was the value due at 300 and is gone with 90 and 150.
        assert_eq!(step(&mut binding, &history, 300), None, "own {own}");
        assert_eq!(binding.lost_since_capture, 2, "own {own}: 250 and the rejected 150");
    }
}

#[test]
fn a_fallback_before_the_first_passed_sample_keeps_the_passed_one_counted() {
    let (mut history, mut binding) = latest_on(5);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    // 105 and 110 in order, then 250 stamped ahead of the clock, then 150.
    push_ms(&mut history, [105, 110, 250, 150]);
    assert_eq!(step(&mut binding, &history, 200), Some(150));
    let taken = binding.samples[0].sequence;
    assert!(history.reject(taken));
    // 150 is rejected and 250 not admitted at 210: the step falls back to 110.
    assert_eq!(step(&mut binding, &history, 210), Some(110));
    // 90, 105, 110 and 250 are evicted; the rejected 150 stays.
    push_ms(&mut history, [305, 315, 325, 335]);
    let retained: Vec<u64> =
        history.samples().iter().map(|sample| sample.framework_sent_nanos / MS).collect();
    assert_eq!(retained, [150, 305, 315, 325, 335]);
    // 250 was the value due at 300.
    assert_eq!(step(&mut binding, &history, 300), None);
    assert_eq!(binding.lost_since_capture, 1, "250 is lost; the binding holds 110 for good");
}

/// A capture on the host clock, which admits every retained sample.
fn host_capture(binding: &mut BindingCapture, history: &CycleHistory) -> Option<u64> {
    binding.capture_on(history, LATEST, CaptureClock::Host { steady_nanos: 1_000_000 * MS });
    binding.samples.last().map(|sample| sample.framework_sent_nanos / MS)
}

#[test]
fn a_host_capture_between_replay_steps_keeps_a_due_loss_counted() {
    // A host capture holds 500, which no cut has admitted: that is no value for good.
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, [10]);
    assert_eq!(step(&mut binding, &history, 100), Some(10));
    push_ms(&mut history, [50, 500]);
    assert_eq!(host_capture(&mut binding, &history), Some(500));
    push_ms(&mut history, [510, 520, 530]);
    assert_eq!(step(&mut binding, &history, 200), None);
    // 50 was due at 200; 500, not due yet, counts with it (a capture that selects
    // nothing counts evicted samples stamped after its cut).
    assert_eq!(binding.lost_since_capture, 2);
    // Without the host capture the count is the same.
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, [10]);
    assert_eq!(step(&mut binding, &history, 100), Some(10));
    push_ms(&mut history, [50, 500, 510, 520, 530]);
    assert_eq!(step(&mut binding, &history, 200), None);
    assert_eq!(binding.lost_since_capture, 2);
}

#[test]
fn the_first_capture_counts_nothing_from_before_the_binding() {
    let mut history = CycleHistory::with_initial_sequence(3, u64::MAX - 5).unwrap();
    push_ms(&mut history, (10..=90).step_by(10));
    let mut binding = BindingCapture::new(&history, CaptureMode::Latest, 1).unwrap();
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    assert_eq!(binding.lost_since_capture, 0);
    // On an empty history at sequence 0, the cursor's predecessor is u64::MAX.
    let (mut history, mut binding) = latest_on(2);
    push_ms(&mut history, [210, 220, 230]);
    assert_eq!(step(&mut binding, &history, 200), None);
    assert_eq!(binding.lost_since_capture, 1, "210, stamped after the cut, counts");
}

#[test]
fn selecting_the_same_sample_again_keeps_the_passed_run() {
    let (mut history, mut binding) = latest_on(3);
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut binding, &history, 100), Some(90));
    push_ms(&mut history, [110, 120, 300]);
    for cut in [200, 210, 220] {
        assert_eq!(step(&mut binding, &history, cut), Some(120), "cut {cut}");
    }
    // 120 is evicted unrejected: 110 is superseded for good.
    push_ms(&mut history, [310, 320]);
    assert_eq!(step(&mut binding, &history, 290), None);
    assert_eq!(binding.counters.overrun_total, 0);
}

#[test]
fn two_publishers_out_of_stamp_order_count_the_due_sample_in_every_rejection_order() {
    // Arrival 90, 250 (stamped ahead), 150, 160: the step at 200 takes 160 and passes
    // 250 and 150. Then 160 and 150 are rejected, by the step or by another reader, with
    // a step at 210 between or not, and everything is evicted. Due at 300: 250.
    for first_own in [false, true] {
        for second_own in [false, true] {
            for step_between in [false, true] {
                let case = format!("{first_own} {second_own} {step_between}");
                let (mut history, mut binding) = latest_on(4);
                push_ms(&mut history, [90]);
                assert_eq!(step(&mut binding, &history, 100), Some(90));
                push_ms(&mut history, [250, 150, 160]);
                assert_eq!(step(&mut binding, &history, 200), Some(160));
                let s160 = binding.samples[0].sequence;
                let s150 = s160 - 1;
                assert!(history.reject(s160));
                if first_own {
                    binding.reject(&history, s160);
                }
                if step_between {
                    assert_eq!(step(&mut binding, &history, 210), Some(150), "{case}");
                }
                assert!(history.reject(s150));
                // A step's own rejection reaches only a sample it holds.
                let holds_150 = binding.held().is_some_and(|held| held.sequence == s150);
                if second_own && holds_150 {
                    binding.reject(&history, s150);
                }
                push_ms(&mut history, [305, 315, 325, 335]);
                assert_eq!(step(&mut binding, &history, 300), None, "{case}");
                assert!(binding.lost_since_capture >= 1, "{case}: 250 is gone");
            }
        }
    }
}

#[test]
fn a_queued_co_reader_rejecting_the_latest_selection_keeps_the_loss_counted() {
    let queued_options =
        BindingOptions { mode: CaptureMode::Queued, max_samples_per_iteration: 8, ..LATEST };
    let (mut history, mut latest) = latest_on(3);
    let mut queued = BindingCapture::new(&history, CaptureMode::Queued, 8).unwrap();
    push_ms(&mut history, [90]);
    assert_eq!(step(&mut latest, &history, 100), Some(90));
    push_ms(&mut history, [180, 190]);
    queued.capture_on(&history, queued_options, CaptureClock::Replay { cut_nanos: 200 * MS });
    assert_eq!(step(&mut latest, &history, 200), Some(190));
    assert!(history.reject(latest.samples[0].sequence));
    push_ms(&mut history, [305, 315]);
    assert_eq!(step(&mut latest, &history, 300), None);
    // 180 was due at 300 and is gone; the rejected 190 is still retained.
    assert_eq!(latest.lost_since_capture, 1);
}
