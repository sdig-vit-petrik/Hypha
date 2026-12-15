//! The host's monotonic clock.

/// Nanoseconds since the origin of `CLOCK_MONOTONIC`, saturated at the ends of `i64`.
///
/// The origin is the system's, the same for every process of the host.
#[must_use]
pub fn monotonic_nanos() -> i64 {
    let mut reading = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `reading` is a valid `timespec` for the call to fill. `CLOCK_MONOTONIC`
    // exists on every supported system, so the call cannot fail.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut reading) };
    let seconds = i128::from(reading.tv_sec);
    let nanos = i128::from(reading.tv_nsec);
    let total = seconds.saturating_mul(1_000_000_000).saturating_add(nanos);
    let saturated_at = if total.is_negative() { i64::MIN } else { i64::MAX };
    i64::try_from(total).unwrap_or(saturated_at)
}

#[cfg(test)]
mod tests {
    use super::monotonic_nanos;

    #[test]
    fn the_monotonic_clock_does_not_go_back() {
        let first = monotonic_nanos();
        assert!(first > 0);
        assert!(monotonic_nanos() >= first);
    }
}
