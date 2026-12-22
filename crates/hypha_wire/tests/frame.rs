//! Sealing and verifying one frame: the integrity code covers the topic, the whole header and
//! the payload, and is mandatory. The same over arbitrary frames: `frame_properties.rs`.

use hypha_wire::frame::{
    FLAG_LATCHED, FRAME_MAGIC, FrameHeader, FrameMetadata, ParseError, ParsedFrame, TopicCode,
    seal, seal_with_payload_crc, verify,
};

const METADATA: FrameMetadata = FrameMetadata {
    schema_hash: 0x0123_4567_89AB_CDEF,
    publisher_id: 2,
    sequence: 3,
    transport_sent_nanos: 4,
    framework_sent_nanos: 5,
};

#[test]
fn a_sealed_header_verifies_against_its_payload() {
    let header = seal(topic(), METADATA, 0, b"hello");
    assert_eq!(header.magic, FRAME_MAGIC);
    let parsed = verify(topic(), &header, b"hello").expect("a sealed frame verifies");
    assert_eq!(parsed.schema_hash(), METADATA.schema_hash);
    assert_eq!(parsed.publisher_id(), 2);
    assert_eq!(parsed.sequence(), 3);
    assert_eq!(parsed.transport_sent_nanos(), 4);
    assert_eq!(parsed.framework_sent_nanos(), 5);
    assert_eq!(parsed.payload(), b"hello");
    assert!(!parsed.latched());
}

#[test]
fn a_change_anywhere_in_a_frame_is_refused() {
    let sealed = seal(topic(), METADATA, 0, b"hello");
    let changes: [fn(&mut FrameHeader); 9] = [
        |header| header.flags ^= FLAG_LATCHED,
        |header| header.metadata.schema_hash ^= 1,
        |header| header.metadata.publisher_id ^= 1,
        |header| header.metadata.sequence ^= 1,
        |header| header.metadata.transport_sent_nanos ^= 1,
        |header| header.metadata.framework_sent_nanos ^= 1,
        |header| header.payload_len -= 1,
        |header| header.crc ^= 1,
        |header| header.crc = 0,
    ];
    for change in changes {
        let mut header = sealed;
        change(&mut header);
        assert_eq!(verify(topic(), &header, b"hello"), Err(ParseError::CrcMismatch), "{header:?}");
    }
    for index in 0..5 {
        let mut payload = *b"hello";
        payload[index] ^= 0x80;
        let refused = verify(topic(), &sealed, &payload);
        assert_eq!(refused, Err(ParseError::CrcMismatch), "payload byte {index}");
    }
    let foreign = FrameHeader { magic: FRAME_MAGIC ^ 1, ..sealed };
    assert_eq!(verify(topic(), &foreign, b"hello"), Err(ParseError::UnsupportedMagic));
}

/// [`ParsedFrame::accepted`] reads a header that was verified before, and does not check it.
#[test]
fn an_accepted_frame_is_read_without_its_integrity_code() {
    let mut header = seal(topic(), METADATA, 0, b"abc");
    let verified = verify(topic(), &header, b"abc").expect("a sealed frame verifies");
    assert_eq!(ParsedFrame::accepted(&header, b"abc"), verified);
    header.crc ^= 1;
    assert_eq!(ParsedFrame::accepted(&header, b"abc"), verified);
}

#[test]
fn a_frame_sealed_for_one_topic_fails_its_crc_on_another() {
    let pose = TopicCode::of("/robot/pose");
    let command = TopicCode::of("/robot/command");
    let header = seal(pose, METADATA, 0, b"hello");
    assert!(verify(pose, &header, b"hello").is_ok());
    assert_eq!(verify(command, &header, b"hello").unwrap_err(), ParseError::CrcMismatch);
}

#[test]
fn the_topic_code_follows_every_byte_of_the_name() {
    let code = TopicCode::of("/a/b");
    assert_eq!(code, TopicCode::of("/a/b"));
    for other in ["/a/c", "/a/b/", "a/b", "/A/b", ""] {
        assert_ne!(code, TopicCode::of(other), "{other}");
    }
}

#[test]
fn a_frame_of_0_1_0_is_refused_by_its_crc() {
    // 0.1.0 sealed the same layout with a CRC that starts from 0, not the topic code.
    let mut header = seal(topic(), METADATA, 0, b"hello");
    let m = METADATA;
    let mut crc = crc32c::crc32c(&header.magic.to_le_bytes());
    crc = crc32c::crc32c_append(crc, &header.flags.to_le_bytes());
    for field in
        [m.schema_hash, m.publisher_id, m.sequence, m.transport_sent_nanos, m.framework_sent_nanos]
    {
        crc = crc32c::crc32c_append(crc, &field.to_le_bytes());
    }
    header.crc = crc32c::crc32c_append(crc, b"hello");
    assert_eq!(verify(topic(), &header, b"hello").unwrap_err(), ParseError::CrcMismatch);
}

/// The topic every frame of this file is sealed for.
fn topic() -> TopicCode {
    TopicCode::of("/test")
}

/// The `wire_frame` fuzz seeds are `IOX7` frames sealed for `/test`: they reach the accepting
/// path of the target, and a layout change that forgets them fails here.
#[test]
fn the_fuzz_seed_frames_verify() {
    let seeds =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wire_frame");
    for (name, payload_len) in [("seed-sealed", 5_usize), ("seed-latched-empty", 0)] {
        let bytes = std::fs::read(seeds.join(name)).expect("seed");
        let (head, slice) = bytes.split_at(56);
        let word = |at: usize| {
            u32::from_le_bytes(head.get(at..at + 4).expect("u32").try_into().expect("4 bytes"))
        };
        let long = |at: usize| {
            u64::from_le_bytes(head.get(at..at + 8).expect("u64").try_into().expect("8 bytes"))
        };
        let header = FrameHeader {
            magic: word(0),
            flags: word(4),
            metadata: FrameMetadata {
                schema_hash: long(8),
                publisher_id: long(16),
                sequence: long(24),
                transport_sent_nanos: long(32),
                framework_sent_nanos: long(40),
            },
            crc: word(48),
            payload_len: word(52),
        };
        assert_eq!(header.magic, FRAME_MAGIC, "{name}");
        let parsed = verify(TopicCode::of("/test"), &header, slice).expect("the seed verifies");
        assert_eq!(parsed.payload().len(), payload_len, "{name}");
    }
}

/// The stored header: 56 bytes, every field little-endian at its offset, read back as
/// written. Bytes too short for a field read it as zero, which `verify` refuses.
#[test]
fn a_stored_header_reads_back_and_a_short_one_does_not_verify() {
    let header = seal(topic(), METADATA, FLAG_LATCHED, b"abc");
    let mut stored = [0xFF_u8; FrameHeader::ENCODED_LEN + 8];
    header.write_to(&mut stored);
    assert_eq!(stored[FrameHeader::ENCODED_LEN..], [0xFF; 8], "nothing past the header");
    assert_eq!(stored[..4], FRAME_MAGIC.to_le_bytes());
    assert_eq!(stored[4..8], FLAG_LATCHED.to_le_bytes());
    assert_eq!(stored[8..16], METADATA.schema_hash.to_le_bytes());
    assert_eq!(stored[40..48], METADATA.framework_sent_nanos.to_le_bytes());
    assert_eq!(stored[48..52], header.crc.to_le_bytes());
    assert_eq!(stored[52..56], 3_u32.to_le_bytes());
    assert_eq!(FrameHeader::read_from(&stored), header);

    for len in [0, 3, 10, 50, 55] {
        let (front, _) = stored.split_at(len);
        let short = FrameHeader::read_from(front);
        assert_eq!(short.payload_len, 0, "{len} bytes hold no payload length");
        assert!(verify(topic(), &short, b"abc").is_err(), "{len} bytes do not verify");
        let mut out = [0_u8; 56];
        let (front, back) = out.split_at_mut(len);
        header.write_to(front);
        assert!(back.iter().all(|byte| *byte == 0), "a write never passes {len} bytes");
    }
}

#[test]
fn seal_with_payload_crc_matches_seal_for_all_lengths_and_flags() {
    let payload: Vec<u8> =
        (0_usize..4097).map(|i| u8::try_from((i * 19 + 3) & 0xFF).unwrap_or(0)).collect();
    for flags in [0_u32, FLAG_LATCHED] {
        for len in [0_usize, 1, 7, 52, 64, 513, 4097] {
            let slice = &payload[..len];
            let expected = seal(topic(), METADATA, flags, slice);
            let actual =
                seal_with_payload_crc(topic(), METADATA, flags, len, crc32c::crc32c(slice));
            assert_eq!(actual, expected, "flags={flags} len={len}");
            assert!(verify(topic(), &actual, slice).is_ok());
        }
    }
}
