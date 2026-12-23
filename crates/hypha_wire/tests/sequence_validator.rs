//! Sequence validator coverage.

use core::num::NonZeroUsize;

use hypha_wire::integrity::{FirstFrame, MAX_TRACKED_PUBLISHERS, SequenceValidator, next_sequence};

/// A sequence is accepted when it is newer than the last accepted one by less than half the
/// range, so also across the wrap. What is skipped is missing; a refused frame counts nothing.
#[test]
fn a_newer_sequence_is_accepted_and_the_ones_it_skips_are_missing() {
    const HALF: u64 = 1 << 63;
    const MAX: u64 = u64::MAX;
    // (each sequence and whether it is accepted, the missing ones)
    let cases: [(&[(u64, bool)], u64); 5] = [
        (&[(0, true), (1, true), (1, false), (0, false), (2, true)], 0),
        (&[(10, true), (13, true), (13, false), (14, true)], 2),
        (&[(MAX - 1, true), (MAX, true), (0, true), (0, false), (MAX, false)], 0),
        (&[(MAX - 1, true), (1, true), (2, true)], 2),
        (&[(10, true), (10 + HALF, false), (10 + HALF - 1, true)], HALF - 2),
    ];
    for (sequences, missing) in cases {
        let mut validator = SequenceValidator::new();
        for &(sequence, accepted) in sequences {
            assert_eq!(validator.accept(1, sequence), accepted, "{sequence} of {sequences:?}");
        }
        assert_eq!(validator.missing_sequences(), missing, "{sequences:?}");
    }
}

#[test]
fn tracks_publishers_independently() {
    let mut validator = SequenceValidator::new();
    assert!(!validator.tracks(1));
    assert!(validator.accept(1, 4));
    assert!(validator.tracks(1) && !validator.tracks(2));
    assert!(validator.accept(2, 4));
    assert!(!validator.accept(1, 3));
    assert!(validator.accept(2, 5));
}

#[test]
fn a_receiver_accepts_every_sequence_a_sender_sends_across_the_wrap() {
    let mut validator = SequenceValidator::new();
    let mut sequence = u64::MAX - 3;
    for _ in 0..8 {
        sequence = next_sequence(sequence);
        assert!(validator.accept(1, sequence), "sequence {sequence} was refused");
    }
    assert_eq!(sequence, 4);
}

fn capacity(publishers: usize) -> NonZeroUsize {
    NonZeroUsize::new(publishers).unwrap_or(NonZeroUsize::MIN)
}

#[test]
fn a_full_validator_forgets_the_publisher_that_sent_least_recently() {
    let mut validator = SequenceValidator::with_capacity(capacity(2));
    assert!(validator.accept(1, 5));
    assert!(validator.accept(2, 5));
    assert!(validator.accept(1, 6), "publisher 2 is now the least recent");
    assert!(!validator.forgot_a_publisher());

    assert!(validator.accept(3, 1));
    assert!(validator.forgot_a_publisher());

    assert!(!validator.accept(1, 6), "publisher 1 is still tracked, so this is a duplicate");
    assert!(validator.accept(2, 1), "publisher 2 was forgotten, so this is its first frame");
}

#[test]
fn a_refused_frame_does_not_keep_a_publisher_tracked() {
    let mut validator = SequenceValidator::with_capacity(capacity(2));
    assert!(validator.accept(1, 5));
    assert!(validator.accept(2, 5));
    assert!(!validator.accept(1, 5), "a duplicate is not a sign of life");

    assert!(validator.accept(3, 1));

    assert!(validator.accept(1, 1), "publisher 1 sent least recently and was forgotten");
}

#[test]
#[cfg_attr(miri, ignore = "a scale test: years of restarts take Miri more than ten minutes")]
fn publishers_that_restart_for_years_keep_the_table_bounded() {
    let mut validator = SequenceValidator::new();
    let restarts = MAX_TRACKED_PUBLISHERS.saturating_add(1_000);
    for publisher_id in 0..restarts {
        assert!(validator.accept(u64::try_from(publisher_id).unwrap_or(u64::MAX), 1));
    }

    // The newest publishers are still tracked: a repeat of their first frame is a duplicate.
    let newest = u64::try_from(restarts.saturating_sub(1)).unwrap_or(u64::MAX);
    assert!(!validator.accept(newest, 1));
    let oldest_kept =
        u64::try_from(restarts.saturating_sub(MAX_TRACKED_PUBLISHERS)).unwrap_or(u64::MAX);
    assert!(!validator.accept(oldest_kept, 1));
    // The oldest were forgotten, so the table stayed bounded.
    assert!(validator.accept(0, 1));
}

/// #247: the first frame of a publisher has sequence 1. What came before the first accepted
/// one is lost only when the publisher came after the subscriber.
#[test]
fn what_came_before_a_first_frame_is_lost_only_when_it_was_owed() {
    let cases = [
        // (what the first frame is, its sequence, missing, sent before the first)
        (FirstFrame::Owed, 1, 0, 0),
        (FirstFrame::Owed, 4, 3, 0),
        (FirstFrame::Unknown, 1, 0, 0),
        (FirstFrame::Unknown, 41, 0, 40),
        (FirstFrame::Latched, 5, 0, 0),
    ];
    for (first, sequence, missing, sent_before) in cases {
        let mut validator = SequenceValidator::new();
        assert!(validator.accept_as(1, sequence, first));
        assert!(validator.accept_as(1, sequence + 3, first), "a gap after it is missing");
        let counted = (validator.missing_sequences(), validator.sent_before_first());
        assert_eq!(counted, (missing + 2, sent_before), "{first:?} {sequence}");
    }
}

#[test]
fn a_forgotten_publisher_is_never_owed_its_frames_again() {
    // A full table forgets publisher 1; its next frame is a first frame again, and what came
    // before it was seen, so nothing is owed from then on.
    let mut validator = SequenceValidator::with_capacity(NonZeroUsize::MIN);
    assert!(validator.accept_as(1, 1, FirstFrame::Owed));
    assert!(validator.accept_as(2, 1, FirstFrame::Owed));
    assert!(validator.accept_as(1, 5, FirstFrame::Owed));
    assert_eq!(validator.missing_sequences(), 0, "{validator:?}");
}
