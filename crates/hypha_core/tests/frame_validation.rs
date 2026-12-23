//! Frame validation behavior.

use hypha_core::frame_validation::{FrameRejection, FrameValidationStats, FrameValidator};
use hypha_wire::frame::{FrameHeader, FrameMetadata, TopicCode, seal};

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

/// Each defect is refused for its own reason and counted there only, and the refused frame
/// takes no sequence: the sound frame of the same sequence is accepted after it.
#[test]
fn a_defective_frame_is_refused_and_counted_for_its_defect() {
    use FrameRejection::{CorruptPayload, InvalidFrame, SchemaMismatch};
    let sound = frame(11, 1, 900);
    let with = |change: fn(&mut FrameHeader)| {
        let mut header = frame(11, 1, 900);
        change(&mut header);
        header
    };
    let elsewhere = TopicCode::of("/another/topic");
    let cases = [
        ("a foreign magic", topic(), with(|f| f.magic ^= 1), PAYLOAD, InvalidFrame),
        ("another payload byte", topic(), sound, b"y", CorruptPayload),
        ("another sequence", topic(), with(|f| f.metadata.sequence ^= 1), PAYLOAD, CorruptPayload),
        ("another flag", topic(), with(|f| f.flags ^= 1), PAYLOAD, CorruptPayload),
        ("a length past the slice", topic(), with(|f| f.payload_len = 2), PAYLOAD, CorruptPayload),
        ("sealed for another topic", elsewhere, sound, PAYLOAD, CorruptPayload),
        ("another schema", topic(), frame(12, 1, 900), PAYLOAD, SchemaMismatch),
    ];
    for (case, topic_code, header, payload, rejection) in cases {
        let validator = FrameValidator::new(Some(11));
        assert_eq!(validator.validate(topic_code, &header, payload), Err(rejection), "{case}");
        let counted = FrameValidationStats {
            invalid_frame: u64::from(rejection == InvalidFrame),
            corrupt_payload: u64::from(rejection == CorruptPayload),
            schema_mismatch: u64::from(rejection == SchemaMismatch),
            not_newer: 0,
        };
        assert_eq!(validator.stats(), counted, "{case}");
        assert_eq!(validator.validate(topic(), &sound, PAYLOAD), Ok(900), "{case}");
    }
}

#[test]
fn a_validator_without_a_schema_accepts_any_and_reads_only_the_length_of_the_frame() {
    let validator = FrameValidator::new(None);
    assert_eq!(validator.validate(topic(), &frame(12, 1, 900), PAYLOAD), Ok(900));
    assert_eq!(validator.validate(topic(), &frame(11, 2, 900), b"x and more"), Ok(900));
}

/// A send time later than any clock, and one long past, are both accepted: staleness is for
/// input supervision. Only the sequence decides what is newer, also past its maximum.
#[test]
fn the_sequence_and_not_the_send_time_decides_what_is_newer() {
    let validator = FrameValidator::new(Some(11));
    for (sequence, sent) in [(u64::MAX - 1, u64::MAX), (u64::MAX, 0), (0, 950)] {
        assert_eq!(validator.validate(topic(), &frame(11, sequence, sent), PAYLOAD), Ok(sent));
    }
    for sequence in [0, u64::MAX] {
        assert_eq!(
            validator.validate(topic(), &frame(11, sequence, 951), PAYLOAD),
            Err(FrameRejection::Sequence)
        );
    }
    assert_eq!(validator.stats(), FrameValidationStats { not_newer: 2, ..Default::default() });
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
fn topic() -> TopicCode {
    TopicCode::of("/test")
}
