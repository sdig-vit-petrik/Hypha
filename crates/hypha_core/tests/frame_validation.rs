//! Frame validation behavior.

use hypha_core::frame_validation::{FrameRejection, FrameValidator};
use hypha_wire::frame::{FrameHeader, FrameMetadata, seal};

const PAYLOAD: &[u8] = b"x";

fn frame(schema_hash: u64, sequence: u64, sent: u64) -> FrameHeader {
    let metadata = FrameMetadata {
        schema_hash,
        publisher_id: 7,
        sequence,
        transport_sent_nanos: sent,
        framework_sent_nanos: sent,
    };
    seal(topic(), metadata, 0, PAYLOAD)
}

#[test]
fn accepts_matching_schema_and_increasing_sequence_and_returns_the_send_time() {
    let validator = FrameValidator::new(Some(11));
    assert_eq!(validator.validate(topic(), &frame(11, 1, 900), PAYLOAD), Ok(900));
    assert_eq!(validator.validate(topic(), &frame(11, 2, 950), PAYLOAD), Ok(950));
    assert_eq!(validator.stats().schema_mismatch, 0);
}

#[test]
fn rejects_schema_mismatch_and_counts_it() {
    let validator = FrameValidator::new(Some(11));
    assert_eq!(
        validator.validate(topic(), &frame(12, 1, 900), PAYLOAD),
        Err(FrameRejection::SchemaMismatch)
    );
    assert_eq!(validator.stats().schema_mismatch, 1);
}

#[test]
fn zero_expectation_accepts_any_schema() {
    let validator = FrameValidator::new(None);
    assert_eq!(validator.validate(topic(), &frame(12, 1, 900), PAYLOAD), Ok(900));
}

#[test]
fn judges_no_send_time_and_rejects_a_reordered_sequence() {
    let validator = FrameValidator::new(Some(11));
    // A send time later than any clock, and one long past, are both accepted: staleness is
    // for input supervision.
    assert_eq!(validator.validate(topic(), &frame(11, 1, u64::MAX), PAYLOAD), Ok(u64::MAX));
    assert_eq!(validator.validate(topic(), &frame(11, 2, 0), PAYLOAD), Ok(0));
    assert_eq!(validator.validate(topic(), &frame(11, 3, 950), PAYLOAD), Ok(950));
    assert_eq!(
        validator.validate(topic(), &frame(11, 3, 951), PAYLOAD),
        Err(FrameRejection::Sequence)
    );
    assert_eq!(validator.stats().sequence_gap, 1);
}

#[test]
fn rejects_a_foreign_magic_as_an_invalid_frame() {
    let validator = FrameValidator::new(None);
    let mut foreign = frame(11, 1, 900);
    foreign.magic ^= 1;
    assert_eq!(validator.validate(topic(), &foreign, PAYLOAD), Err(FrameRejection::InvalidFrame));
    assert_eq!(validator.stats().invalid_frame, 1);
}

/// A frame that claims more bytes than its slice carries is a corrupt frame; one whose
/// slice is longer than its `payload_len` is its first `payload_len` bytes.
#[test]
fn a_payload_len_past_the_slice_is_corrupt_and_a_longer_slice_is_its_first_bytes() {
    let validator = FrameValidator::new(None);
    let mut claims_more = frame(11, 1, 900);
    claims_more.payload_len = 2;
    assert_eq!(
        validator.validate(topic(), &claims_more, PAYLOAD),
        Err(FrameRejection::CorruptPayload)
    );
    assert_eq!(validator.stats().corrupt_payload, 1);
    assert_eq!(validator.validate(topic(), &frame(11, 2, 900), b"x and more"), Ok(900));
}

#[test]
fn a_corrupt_payload_byte_is_refused_as_corrupt() {
    let validator = FrameValidator::new(None);
    assert_eq!(
        validator.validate(topic(), &frame(11, 1, 900), b"y"),
        Err(FrameRejection::CorruptPayload)
    );
    assert_eq!(validator.stats().corrupt_payload, 1);
}

#[test]
fn a_corrupt_header_field_is_refused_as_corrupt() {
    let validator = FrameValidator::new(None);
    let mut corrupt = frame(11, 1, 900);
    corrupt.metadata.sequence ^= 1;
    assert_eq!(validator.validate(topic(), &corrupt, PAYLOAD), Err(FrameRejection::CorruptPayload));
    let mut flipped = frame(11, 1, 900);
    flipped.flags ^= 1;
    assert_eq!(validator.validate(topic(), &flipped, PAYLOAD), Err(FrameRejection::CorruptPayload));
    let stats = validator.stats();
    assert_eq!(stats.invalid_frame, 0);
    assert_eq!(stats.corrupt_payload, 2);
}

#[test]
fn a_sequence_that_wraps_past_its_maximum_is_accepted_as_the_next_one() {
    let validator = FrameValidator::new(Some(11));
    assert_eq!(validator.validate(topic(), &frame(11, u64::MAX, 900), PAYLOAD), Ok(900));
    assert_eq!(validator.validate(topic(), &frame(11, 0, 950), PAYLOAD), Ok(950));
    assert_eq!(validator.stats().sequence_gap, 0);
}

#[test]
fn the_missing_sequence_snapshot_tracks_accepted_gaps_and_wraps() {
    let validator = FrameValidator::new(None);
    assert_eq!(validator.missing_sequences(), 0);
    for (sequence, missing) in [(u64::MAX - 2, 0), (1, 3), (5, 6)] {
        assert!(validator.validate(topic(), &frame(11, sequence, 0), PAYLOAD).is_ok());
        assert_eq!(validator.missing_sequences(), missing);
    }
    assert_eq!(
        validator.validate(topic(), &frame(11, 5, 0), PAYLOAD),
        Err(FrameRejection::Sequence)
    );
    assert_eq!(validator.missing_sequences(), 6);
}

#[test]
fn the_first_frames_of_a_publisher_that_came_after_the_subscription_are_missing() {
    // #247: a first frame of 4 from a publisher that came after the subscription lost 1 to 3.
    let validator = FrameValidator::new(None);
    let came_after = validator.validate_with(topic(), &frame(11, 4, 0), PAYLOAD, || true);
    assert!(came_after.is_ok());
    assert_eq!((validator.missing_sequences(), validator.sent_before_first()), (3, 0));
    // Asked only of a publisher the validator does not track yet.
    let asked = core::cell::Cell::new(0);
    let ask = || {
        asked.set(asked.get() + 1);
        true
    };
    assert!(validator.validate_with(topic(), &frame(11, 5, 0), PAYLOAD, ask).is_ok());
    assert_eq!((asked.get(), validator.missing_sequences()), (0, 3));
    // The same first frame from a publisher that may have sent before is a late joiner's.
    let late = FrameValidator::new(None);
    assert!(late.validate(topic(), &frame(11, 4, 0), PAYLOAD).is_ok());
    assert_eq!((late.missing_sequences(), late.sent_before_first()), (0, 3));
}

#[test]
fn a_frame_sealed_for_another_topic_is_refused_as_corrupt_and_counted() {
    let validator = FrameValidator::new(Some(11));
    let elsewhere = hypha_wire::frame::TopicCode::of("/another/topic");
    assert_eq!(
        validator.validate(elsewhere, &frame(11, 1, 900), PAYLOAD),
        Err(FrameRejection::CorruptPayload)
    );
    assert_eq!(validator.stats().corrupt_payload, 1);
    // The refused frame took no sequence: the same frame is accepted on its own topic.
    assert_eq!(validator.validate(topic(), &frame(11, 1, 900), PAYLOAD), Ok(900));
}

#[test]
fn each_rejection_names_its_reason_in_plain_words() {
    let rows = [
        (FrameRejection::InvalidFrame, "invalid frame"),
        (FrameRejection::CorruptPayload, "CRC mismatch"),
        (FrameRejection::SchemaMismatch, "schema mismatch"),
        (
            FrameRejection::Sequence,
            "sequence not newer than the last accepted (duplicate or reordered)",
        ),
    ];
    for (rejection, text) in rows {
        assert_eq!(rejection.to_string(), text);
    }
}

/// The topic every frame of this file is sealed for.
fn topic() -> hypha_wire::frame::TopicCode {
    hypha_wire::frame::TopicCode::of("/test")
}
