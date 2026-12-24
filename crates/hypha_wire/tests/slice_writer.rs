//! The bytes the slice writer puts on the wire, held against bytes written out by hand.
//! That every value reads back, and that a write which does not fit changes nothing, are
//! properties: `wire_properties.rs`.

use hypha_wire::codec::{CodecError, Reader};
use hypha_wire::ros_time::{RosDuration, RosTime};
use hypha_wire::slice_writer::SliceWriter;

#[test]
fn every_scalar_matches_ground_truth_bytes() {
    let mut buffer = [0_u8; 44];
    let mut writer = SliceWriter::new(&mut buffer);
    writer.write_bool(true).expect("true fits");
    writer.write_bool(false).expect("false fits");
    writer.write_u8(0xab).expect("u8 fits");
    writer.write_i8(-5).expect("i8 fits");
    writer.write_u16(0x1234).expect("u16 fits");
    writer.write_i16(-1234).expect("i16 fits");
    writer.write_u32(0x1234_5678).expect("u32 fits");
    writer.write_i32(-123_456).expect("i32 fits");
    writer.write_u64(0x0123_4567_89ab_cdef).expect("u64 fits");
    writer.write_i64(-1_234_567_890).expect("i64 fits");
    writer.write_f32(3.5).expect("f32 fits");
    writer.write_f64(-7.25).expect("f64 fits");
    assert!(writer.is_full());
    let expected = [
        0x01, 0x00, 0xab, 0xfb, 0x34, 0x12, 0x2e, 0xfb, 0x78, 0x56, 0x34, 0x12, 0xc0, 0x1d, 0xfe,
        0xff, 0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01, 0x2e, 0xfd, 0x69, 0xb6, 0xff, 0xff,
        0xff, 0xff, 0x00, 0x00, 0x60, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1d, 0xc0,
    ];
    assert_eq!(buffer, expected);
}

#[test]
fn a_message_matches_ground_truth_bytes() {
    let mut buffer = [0_u8; 45];
    let mut writer = SliceWriter::new(&mut buffer);
    writer.write_u32(1).expect("sequence fits");
    writer.write_time(10, 20).expect("stamp fits");
    writer.write_str("base").expect("frame id fits");
    writer.write_array_len(1).expect("array length fits");
    writer.write_f32(1.5).expect("its value fits");
    writer.write_duration(-1, -2).expect("duration fits");
    writer.write_str("").expect("an empty string fits");
    writer.write_array_len(0).expect("an empty array fits");
    writer.write_bytes(&[]).expect("no bytes fit");
    writer.write_bytes(&[0xaa]).expect("a fixed array fits");
    assert!(writer.is_full());
    let expected = [
        0x01, 0x00, 0x00, 0x00, // sequence
        0x0a, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, // stamp
        0x04, 0x00, 0x00, 0x00, 0x62, 0x61, 0x73, 0x65, // "base"
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x3f, // [1.5]
        0xff, 0xff, 0xff, 0xff, 0xfe, 0xff, 0xff, 0xff, // duration
        0x00, 0x00, 0x00, 0x00, // ""
        0x00, 0x00, 0x00, 0x00, // []
        0xaa, // a fixed array has no count
    ];
    assert_eq!(buffer, expected);
}

/// The writer counts as it goes, and a write that does not fit takes nothing: a shorter one
/// still fits after it.
#[test]
fn a_write_that_does_not_fit_leaves_the_writer_as_it_was() {
    let mut buffer = [0_u8; 10];
    let mut writer = SliceWriter::new(&mut buffer);
    writer.write_u32(42).expect("the first write fits");
    let too_long = |needed| Err(CodecError::Truncated { needed, available: 6 });
    assert_eq!(writer.write_u64(100), too_long(8));
    assert_eq!(writer.write_string(b"hello"), too_long(9));
    assert_eq!(RosTime::new(2, 3).encode(&mut writer), too_long(8));
    assert_eq!(RosDuration::new(-1, -2).encode(&mut writer), too_long(8));
    assert_eq!((writer.written(), writer.remaining(), writer.is_full()), (4, 6, false));
    writer.write_u16(500).expect("a shorter write fits");
    assert_eq!((writer.written(), writer.remaining()), (6, 4));
    assert_eq!(buffer, [42, 0, 0, 0, 0xf4, 0x01, 0, 0, 0, 0]);
}

#[test]
fn an_array_past_its_u32_count_is_refused() {
    let mut buffer = [0_u8; 8];
    let mut writer = SliceWriter::new(&mut buffer);
    let len = usize::try_from(u32::MAX).expect("a u32 fits in a usize") + 1;
    assert_eq!(writer.write_array_len(len), Err(CodecError::ArrayTooLong { len }));
    assert_eq!(writer.written(), 0);
}

#[test]
fn a_time_and_a_duration_read_back_as_written() {
    let mut buffer = [0_u8; 16];
    let mut writer = SliceWriter::new(&mut buffer);
    RosTime::new(2, 3).encode(&mut writer).expect("time fits");
    RosDuration::new(-1, -2).encode(&mut writer).expect("duration fits");
    let mut reader = Reader::new(&buffer);
    assert_eq!(RosTime::decode(&mut reader), Ok(RosTime::new(2, 3)));
    assert_eq!(RosDuration::decode(&mut reader), Ok(RosDuration::new(-1, -2)));
    assert!(reader.is_empty());
}
