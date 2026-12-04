//! The safety code is the standard CRC-32C (Castagnoli), pinned three ways: to the
//! published check values, to a frame sealed by the earlier implementation (the `crc32c`
//! crate, 0.6.8), and to that implementation over arbitrary lengths and alignments. A
//! frame of an older build verifies in a newer one and the other way round.
#![expect(clippy::expect_used, reason = "a test stops at a slice outside its own pattern")]

use hypha_wire::crc32c::{Backend, crc32c, crc32c_append, crc32c_with_backend};
use hypha_wire::frame::{FLAG_LATCHED, FrameHeader, FrameMetadata, TopicCode, seal, verify};
use proptest::collection::vec;
use proptest::prelude::*;

/// The check value CRC-32C publishes for the input `123456789`.
const PUBLISHED_CHECK_VALUE: u32 = 0xE306_9283;

const METADATA: FrameMetadata = FrameMetadata {
    schema_hash: 0x0123_4567_89AB_CDEF,
    publisher_id: 2,
    sequence: 3,
    transport_sent_nanos: 4,
    framework_sent_nanos: 5,
};

/// The integrity code of an `IOX7` frame as hypha computed it with `crc32c` 0.6.8: the
/// topic code, then the little-endian magic, flags, metadata and `payload_len`, then the
/// payload.
fn earlier_integrity_code(topic: &str, header: &FrameHeader, payload: &[u8]) -> u32 {
    let m = header.metadata;
    let mut crc =
        crc32c::crc32c_append(crc32c::crc32c(topic.as_bytes()), &header.magic.to_le_bytes());
    crc = crc32c::crc32c_append(crc, &header.flags.to_le_bytes());
    for field in
        [m.schema_hash, m.publisher_id, m.sequence, m.transport_sent_nanos, m.framework_sent_nanos]
    {
        crc = crc32c::crc32c_append(crc, &field.to_le_bytes());
    }
    crc = crc32c::crc32c_append(crc, &header.payload_len.to_le_bytes());
    crc32c::crc32c_append(crc, payload)
}

/// `len` bytes that are not a repeating pattern of a short period.
fn pattern(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_u32;
    (0..len)
        .map(|_| {
            state ^= state.wrapping_shl(13);
            state ^= state.wrapping_shr(17);
            state ^= state.wrapping_shl(5);
            state.to_le_bytes()[0]
        })
        .collect()
}

#[test]
fn crc32c_matches_the_published_check_values() {
    assert_eq!(
        crc32c(b"123456789"),
        PUBLISHED_CHECK_VALUE,
        "the safety code must be the standard CRC-32C (Castagnoli)"
    );
    // RFC 3720, B.4: 32 bytes of zeros, of ones, ascending and descending.
    let ascending: Vec<u8> = (0..32).collect();
    let descending: Vec<u8> = (0..32).rev().collect();
    assert_eq!(crc32c(&[0; 32]), 0x8A91_36AA);
    assert_eq!(crc32c(&[0xFF; 32]), 0x62A8_AB43);
    assert_eq!(crc32c(&ascending), 0x46DD_794E);
    assert_eq!(crc32c(&descending), 0x113F_DB5C);
}

#[test]
fn crc32c_of_no_bytes_is_zero() {
    assert_eq!(crc32c(b""), 0);
}

#[test]
fn crc32c_detects_a_single_flipped_bit() {
    let clean = crc32c(b"safety payload");
    let flipped = crc32c(b"safety payloae");
    assert_ne!(clean, flipped);
}

#[test]
fn crc32c_depends_on_byte_order() {
    assert_ne!(crc32c(b"ab"), crc32c(b"ba"));
}

#[test]
fn every_available_backend_matches_reference_across_thresholds_and_seeds() {
    let mut backends = vec![Backend::Software];
    #[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
    backends.extend([Backend::HardwareCrc, Backend::HardwareFused]);
    #[cfg(all(target_arch = "aarch64", not(miri)))]
    backends.push(Backend::HardwareFusedEor3);

    let data = pattern(32_768 + 64);
    let lengths = [
        0, 1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 63, 64, 127, 128, 191, 255, 256, 257, 320, 511, 512,
        767, 768, 769, 1023, 1024, 1025, 1200, 1536, 2048, 4095, 4096, 4097, 8192, 16_384, 32_768,
    ];
    for backend in backends {
        for &len in &lengths {
            for start in [0_usize, 1, 3, 7] {
                let slice =
                    data.get(start..).and_then(|tail| tail.get(..len)).expect("in the pattern");
                let expected = crc32c::crc32c(slice);
                if let Some(actual) = crc32c_with_backend(backend, 0, slice) {
                    assert_eq!(actual, expected, "{backend:?} len={len} start={start} init=0");
                }
                let seed = 0xA55A_1234_u32;
                let expected_seeded = crc32c::crc32c_append(seed, slice);
                if let Some(actual) = crc32c_with_backend(backend, seed, slice) {
                    assert_eq!(
                        actual, expected_seeded,
                        "{backend:?} len={len} start={start} seeded"
                    );
                }
            }
        }
    }
    // Split concatenation equivalence via `crc32c_append`.
    let split = 1337;
    let whole_slice = data.get(..4096).expect("in the pattern");
    let (head, tail) = whole_slice.split_at(split);
    let whole = crc32c(whole_slice);
    let joined = crc32c_append(crc32c(head), tail);
    assert_eq!(joined, whole);
}

#[test]
#[cfg_attr(miri, ignore = "the pinned frame is 1 MiB: its two codes take Miri most of ten minutes")]
fn a_frame_is_sealed_with_the_code_the_earlier_implementation_gave_it() {
    let topic = "/camera/image_raw";
    let payload = pattern(1024 * 1024 + 3);
    let header = seal(TopicCode::of(topic), METADATA, FLAG_LATCHED, &payload);
    assert_eq!(earlier_integrity_code(topic, &header, &payload), SEALED_BY_0_6_8);
    assert_eq!(header.crc, SEALED_BY_0_6_8);
    assert!(verify(TopicCode::of(topic), &header, &payload).is_ok());
}

/// The integrity code of the frame above, sealed by hypha with `crc32c` 0.6.8 (`develop`
/// `b585a30`, the first `IOX7` frame).
const SEALED_BY_0_6_8: u32 = 0xB163_2C5B;

#[test]
fn the_integrity_code_equals_the_earlier_one_at_every_size_and_alignment() {
    let topic = "/points";
    let bytes = pattern(3 * 8192 * 3 + 64);
    // Every length up to 1 KiB and every start in an 8-byte word, then lengths around the
    // block sizes of both implementations (128 B, 1 KiB, 3 x 256 B, 3 x 8 KiB). Miri
    // interprets every byte: it takes every 61st length below 1 KiB and none of 8 KiB.
    let short_step = if cfg!(miri) { 61 } else { 1 };
    let block_lengths: &[usize] = if cfg!(miri) {
        &[]
    } else {
        &[3 * 8192 - 1, 3 * 8192, 3 * 8192 + 1, 2 * 3 * 8192 + 7, 3 * 3 * 8192 + 9]
    };
    let lengths = (0..=1024)
        .step_by(short_step)
        .chain([3 * 256 - 1, 3 * 256, 3 * 256 + 1, 4095, 4096, 4097])
        .chain(block_lengths.iter().copied());
    for len in lengths {
        for start in 0..8 {
            let payload =
                bytes.get(start..).and_then(|tail| tail.get(..len)).expect("in the pattern");
            let header = seal(TopicCode::of(topic), METADATA, 0, payload);
            assert_eq!(
                header.crc,
                earlier_integrity_code(topic, &header, payload),
                "{len} at {start}"
            );
        }
    }
}

/// The longest payload of the property below: past the 3 x 8 KiB block under a compiler,
/// 4 KiB under Miri, which interprets every generated byte.
const PROPERTY_PAYLOAD_LIMIT: usize = if cfg!(miri) { 4096 } else { 70_000 };

proptest! {
    // Miri interprets every step: a handful of cases still walks each code path.
    #![proptest_config(ProptestConfig::with_cases(if cfg!(miri) { 4 } else { 256 }))]

    #[test]
    fn the_integrity_code_equals_the_earlier_one(
        topic in "/[a-z_/]{0,40}",
        flags in any::<u32>(),
        sequence in any::<u64>(),
        start in 0_usize..64,
        payload in vec(any::<u8>(), 0..PROPERTY_PAYLOAD_LIMIT),
    ) {
        let payload = payload.get(start.min(payload.len())..).unwrap_or_default();
        let metadata = FrameMetadata { sequence, ..METADATA };
        let header = seal(TopicCode::of(&topic), metadata, flags, payload);
        prop_assert_eq!(header.crc, earlier_integrity_code(&topic, &header, payload));
        prop_assert!(verify(TopicCode::of(&topic), &header, payload).is_ok());
    }
}
