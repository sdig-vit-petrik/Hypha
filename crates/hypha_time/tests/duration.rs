//! Behaviour and boundary tests for Duration.

use hypha_time::{Duration, Time};

#[test]
fn each_unit_has_its_scale_and_keeps_the_sign() {
    for sign in [1, -1] {
        assert_eq!(Duration::from_nanos(sign * 250).nanos(), sign * 250);
        assert_eq!(Duration::from_micros(sign * 500).nanos(), sign * 500_000);
        assert_eq!(Duration::from_millis(sign * 1_500).nanos(), sign * 1_500_000_000);
        assert_eq!(Duration::from_secs(sign * 2).nanos(), sign * 2_000_000_000);
    }
}

#[test]
fn zero_is_neither_positive_nor_negative() {
    // Each row: the nanoseconds, whether they are zero, whether they are positive.
    let rows = [(0, true, false), (1, false, true), (-1, false, false), (i64::MIN, false, false)];
    for (nanos, zero, positive) in rows {
        let span = Duration::from_nanos(nanos);
        assert_eq!((span.is_zero(), span.is_positive()), (zero, positive), "{nanos}");
    }
}

#[test]
fn from_std_round_trip_and_saturation() {
    let span = Duration::from_std(core::time::Duration::from_millis(250));
    assert_eq!(span.nanos(), 250_000_000);

    let max_std = core::time::Duration::MAX;
    let clamped = Duration::from_std(max_std);
    assert_eq!(clamped.nanos(), i64::MAX);

    let just_above_limit = core::time::Duration::from_nanos((i64::MAX as u64) + 1);
    assert_eq!(Duration::from_std(just_above_limit).nanos(), i64::MAX);

    let exact_limit = core::time::Duration::from_nanos(i64::MAX as u64);
    assert_eq!(Duration::from_std(exact_limit).nanos(), i64::MAX);
}

#[test]
fn arithmetic_and_assignment_operators() {
    let hundred = Duration::from_millis(100);
    assert_eq!((hundred + Duration::from_millis(400)).nanos(), Duration::from_millis(500).nanos());
    assert_eq!(
        (Duration::from_secs(1) - Duration::from_millis(250)).nanos(),
        Duration::from_millis(750).nanos()
    );

    let mut span = Duration::from_secs(1);
    span += Duration::from_millis(500);
    assert_eq!(span.nanos(), Duration::from_millis(1_500).nanos());
    span -= Duration::from_secs(1);
    assert_eq!(span.nanos(), Duration::from_millis(500).nanos());
}

#[test]
fn arithmetic_saturates_consistently() {
    let huge = Duration::from_nanos(i64::MAX);
    assert_eq!((huge + Duration::from_nanos(1)).nanos(), i64::MAX);
    assert_eq!((-huge - huge).nanos(), i64::MIN);

    let min_dur = Duration::from_nanos(i64::MIN);
    assert_eq!((min_dur - Duration::from_nanos(1)).nanos(), i64::MIN);
    assert_eq!((-min_dur).nanos(), i64::MAX);

    assert_eq!(Duration::from_micros(i64::MAX).nanos(), i64::MAX);
    assert_eq!(Duration::from_micros(i64::MIN).nanos(), i64::MIN);
    assert_eq!(Duration::from_millis(i64::MAX).nanos(), i64::MAX);
    assert_eq!(Duration::from_millis(i64::MIN).nanos(), i64::MIN);
    assert_eq!(Duration::from_secs(i64::MAX).nanos(), i64::MAX);
    assert_eq!(Duration::from_secs(i64::MIN).nanos(), i64::MIN);
}

#[test]
fn duration_display_formatting() {
    assert_eq!(Duration::from_nanos(1_500_000_000).to_string(), "1.500000000");
    assert_eq!(Duration::from_nanos(1).to_string(), "0.000000001");
    assert_eq!(Duration::from_nanos(0).to_string(), "0.000000000");
    assert_eq!(Duration::from_nanos(-1).to_string(), "-0.000000001");
    assert_eq!(Duration::from_nanos(-1_500_000_000).to_string(), "-1.500000000");

    let min_rendered = Duration::from_nanos(i64::MIN).to_string();
    assert_eq!(min_rendered, "-9223372036.854775808");
    let max_rendered = Duration::from_nanos(i64::MAX).to_string();
    assert_eq!(max_rendered, "9223372036.854775807");
}

/// The seconds are the double nearest the exact value, as in the C++ SDK
/// (`secondsFromNanos`). Up to 2^53 ns one division gives it; the first row is one bit off
/// when the whole seconds and the rest are added. Past 2^53 ns the sum gives it, and the
/// division would round twice (#704).
#[test]
fn seconds_are_the_double_nearest_the_exact_value() {
    let rows = [
        (1_006_768_467_i64, 1.006_768_467_f64),
        (12_500_000_000, 12.5),
        (3_604_358_849_273_050_034, 3_604_358_849.273_05),
    ];
    for (nanos, nearest) in rows {
        assert_eq!(Duration::from_nanos(nanos).seconds().to_bits(), nearest.to_bits(), "{nanos}");
        assert_eq!(Duration::from_nanos(-nanos).seconds().to_bits(), (-nearest).to_bits());
        assert_eq!(Time::from_nanos(nanos).seconds().to_bits(), nearest.to_bits());
    }
}
