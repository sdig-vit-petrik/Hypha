//! A time on the Unix epoch prints as a UTC date with milliseconds.

use hypha_time::Time;

#[test]
fn a_time_prints_as_its_utc_date_with_the_milliseconds_cut_off() {
    let rows = [
        (0, "1970-01-01T00:00:00.000Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
        (951_782_400_000_000_000, "2000-02-29T00:00:00.000Z"),
        (1_709_164_799_999_999_999, "2024-02-28T23:59:59.999Z"),
        (1_791_234_567_123_456_789, "2026-10-05T21:09:27.123Z"),
        (i64::MAX, "2262-04-11T23:47:16.854Z"),
        (i64::MIN, "1677-09-21T00:12:43.145Z"),
    ];
    for (nanos, text) in rows {
        assert_eq!(Time::from_nanos(nanos).utc().to_string(), text, "{nanos}");
    }
}
