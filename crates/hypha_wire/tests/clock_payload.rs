//! A `rosgraph_msgs/Clock` payload: exactly one `time`, nanoseconds below one second.

use hypha_wire::ros_time::{ClockOutOfRange, RosTime, check_clock_value};

#[test]
fn a_clock_payload_decodes_to_its_time_and_nanoseconds() {
    let payload = [2, 0, 0, 0, 64, 66, 15, 0];
    let time = RosTime::decode_clock(&payload);
    assert_eq!(time, Some(RosTime::new(2, 1_000_000)));
    assert_eq!(time.map(RosTime::as_nanos), Some(2_001_000_000));
}

#[test]
fn a_clock_value_is_what_a_payload_can_carry() {
    let last = i64::from(u32::MAX) * 1_000_000_000 + 999_999_999;
    assert_eq!(RosTime::new(u32::MAX, 999_999_999).as_nanos(), last.unsigned_abs());
    assert_eq!((check_clock_value(0), check_clock_value(last)), (Ok(()), Ok(())));
    for outside in [-1, last + 1] {
        assert_eq!(check_clock_value(outside), Err(ClockOutOfRange(outside)));
    }
    assert_eq!(
        ClockOutOfRange(-1).to_string(),
        "the start clock value -1 ns is outside what /clock carries: 0 s up to, not including, \
         4294967296 s"
    );
}

#[test]
fn a_clock_payload_of_another_length_or_with_a_second_of_nanoseconds_is_refused() {
    let one_second = [0, 0, 0, 0, 0, 202, 154, 59];
    let just_below = [0, 0, 0, 0, 255, 201, 154, 59];
    for refused in [&[][..], &[0; 7], &[0; 9], &one_second] {
        assert_eq!(RosTime::decode_clock(refused), None, "{refused:?}");
    }
    assert_eq!(RosTime::decode_clock(&just_below), Some(RosTime::new(0, 999_999_999)));
}
