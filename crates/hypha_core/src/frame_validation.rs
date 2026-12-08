//! Transport-independent frame acceptance state.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_wire::frame::{FrameHeader, ParseError, ParsedFrame, TopicCode, verify};
use hypha_wire::integrity::{FirstFrame, SequenceValidator};

/// Why a subscriber refused one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameRejection {
    /// The frame layout or validator state is invalid.
    InvalidFrame,
    /// The frame checksum does not match its bytes.
    CorruptPayload,
    /// The frame names another schema than the stream it arrived on.
    SchemaMismatch,
    /// The sender sequence was not newer than the last one accepted.
    Sequence,
}

impl core::fmt::Display for FrameRejection {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        out.write_str(match self {
            Self::InvalidFrame => "invalid frame",
            Self::CorruptPayload => "CRC mismatch",
            Self::SchemaMismatch => "schema mismatch",
            Self::Sequence => "sequence not newer than the last accepted (duplicate or reordered)",
        })
    }
}

/// One snapshot of frame rejection counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameValidationStats {
    /// Invalid frame layouts or validator state failures.
    pub invalid_frame: u64,
    /// Checksum failures.
    pub corrupt_payload: u64,
    /// Schema expectation failures.
    pub schema_mismatch: u64,
    /// Duplicate or reordered sender sequences.
    pub sequence_gap: u64,
}

#[derive(Debug, Default)]
struct RejectionCounters {
    invalid_frame: AtomicU64,
    corrupt_payload: AtomicU64,
    schema_mismatch: AtomicU64,
    sequence_gap: AtomicU64,
}

/// Validates frames for one subscription.
#[derive(Debug)]
pub struct FrameValidator {
    expected_schema_hash: Option<u64>,
    sequences: Mutex<SequenceValidator>,
    missing_sequences: AtomicU64,
    sent_before_first: AtomicU64,
    counters: RejectionCounters,
}

impl FrameValidator {
    /// Create a validator for one subscription contract.
    #[must_use]
    pub fn new(expected_schema_hash: Option<u64>) -> Self {
        Self {
            expected_schema_hash,
            sequences: Mutex::new(SequenceValidator::default()),
            missing_sequences: AtomicU64::new(0),
            sent_before_first: AtomicU64::new(0),
            counters: RejectionCounters::default(),
        }
    }

    /// Validate one sample that arrived on `topic`, its header and payload, from a publisher
    /// that may have existed before the subscription. `Ok` carries the transport send time
    /// of the accepted frame. The send time is not judged here: a stale or future stamp is
    /// for input supervision (`hypha_cycle`).
    ///
    /// # Errors
    /// Returns the first rule that refuses the frame.
    pub fn validate(
        &self,
        topic: TopicCode,
        header: &FrameHeader,
        payload: &[u8],
    ) -> Result<u64, FrameRejection> {
        self.validate_with(topic, header, payload, || false)
            .map(|frame| frame.transport_sent_nanos())
    }

    /// Validate once and return the borrowed frame.
    ///
    /// `came_after` says whether the frame's publisher came after the subscription, so that
    /// every frame it sent was owed to it: the frames before its first accepted one are then
    /// counted as missing ([`FirstFrame::Owed`]). It is called only for the first frame of a
    /// publisher the validator does not track, and never once its table forgot one.
    ///
    /// # Errors
    /// Returns the first rule that refuses the frame.
    pub fn validate_with<'a>(
        &self,
        topic: TopicCode,
        header: &FrameHeader,
        payload: &'a [u8],
        came_after: impl FnOnce() -> bool,
    ) -> Result<ParsedFrame<'a>, FrameRejection> {
        let frame = match verify(topic, header, payload) {
            Ok(frame) => frame,
            // A payload_len past the slice cannot be checked: a corrupt frame, as a bad CRC.
            Err(ParseError::CrcMismatch | ParseError::LengthMismatch) => {
                self.counters.corrupt_payload.fetch_add(1, Ordering::Relaxed);
                return Err(FrameRejection::CorruptPayload);
            }
            Err(_) => {
                self.counters.invalid_frame.fetch_add(1, Ordering::Relaxed);
                return Err(FrameRejection::InvalidFrame);
            }
        };

        let schema_mismatch =
            self.expected_schema_hash.is_some_and(|expected| frame.schema_hash() != expected);
        if schema_mismatch {
            self.counters.schema_mismatch.fetch_add(1, Ordering::Relaxed);
            return Err(FrameRejection::SchemaMismatch);
        }

        let mut sequences = crate::locked(&self.sequences);
        let is_first = !sequences.tracks(frame.publisher_id());
        let first = if is_first && !sequences.forgot_a_publisher() && came_after() {
            FirstFrame::Owed
        } else if frame.latched() {
            FirstFrame::Latched
        } else {
            FirstFrame::Unknown
        };
        if sequences.accept_as(frame.publisher_id(), frame.sequence(), first) {
            self.missing_sequences.store(sequences.missing_sequences(), Ordering::Release);
            self.sent_before_first.store(sequences.sent_before_first(), Ordering::Release);
            return Ok(frame);
        }
        self.counters.sequence_gap.fetch_add(1, Ordering::Relaxed);
        Err(FrameRejection::Sequence)
    }

    /// Read all rejection counters at one instant.
    #[must_use]
    pub fn stats(&self) -> FrameValidationStats {
        FrameValidationStats {
            invalid_frame: self.counters.invalid_frame.load(Ordering::Acquire),
            corrupt_payload: self.counters.corrupt_payload.load(Ordering::Acquire),
            schema_mismatch: self.counters.schema_mismatch.load(Ordering::Acquire),
            sequence_gap: self.counters.sequence_gap.load(Ordering::Acquire),
        }
    }

    /// Frames the publishers of this subscription sent before the first one accepted from
    /// each (see [`SequenceValidator::sent_before_first`]).
    #[must_use]
    pub fn sent_before_first(&self) -> u64 {
        self.sent_before_first.load(Ordering::Acquire)
    }

    /// Total missing sequence values across accepted forward frames.
    #[must_use]
    pub fn missing_sequences(&self) -> u64 {
        self.missing_sequences.load(Ordering::Acquire)
    }
}
