//! The host's monotonic clock, and the CPU clock of another process.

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

/// The CPU time all threads of the process `pid` have used, ended threads included. `None`
/// when no such process can be read, and for a `pid` that names no single process.
#[cfg(target_os = "linux")]
#[must_use]
pub fn process_cpu_time(pid: i32) -> Option<std::time::Duration> {
    // `PID_MAX_LIMIT` of Linux. A clock id drops the high bits of a larger number and names
    // another process: `i32::MAX` would be this one, as 0 would.
    const MAX_PID: i32 = 1 << 22;
    if !(1..=MAX_PID).contains(&pid) {
        return None;
    }
    let mut clock: libc::clockid_t = 0;
    // SAFETY: `clock` is writable for one `clockid_t`.
    if unsafe { libc::clock_getcpuclockid(pid, &raw mut clock) } != 0 {
        return None;
    }
    let mut used = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `used` is a valid `timespec` for the call to fill.
    if unsafe { libc::clock_gettime(clock, &raw mut used) } != 0 {
        // COVERAGE: only a process that ends between the two calls leads here.
        return None;
    }
    let seconds = u64::try_from(used.tv_sec).ok()?;
    let nanos = u32::try_from(used.tv_nsec).ok()?;
    Some(std::time::Duration::new(seconds, nanos))
}

#[cfg(test)]
mod tests {
    use super::monotonic_nanos;
    #[cfg(target_os = "linux")]
    use super::process_cpu_time;

    #[test]
    fn the_monotonic_clock_does_not_go_back() {
        let first = monotonic_nanos();
        assert!(first > 0);
        assert!(monotonic_nanos() >= first);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call clock_getcpuclockid")]
    fn a_process_has_a_cpu_time_and_a_pid_that_is_none_has_not() {
        let own = i32::try_from(std::process::id()).expect("a pid");
        assert!(process_cpu_time(own).is_some());
        // Linux numbers its processes below 4194304.
        for none in [0, -1, 4_194_304, i32::MAX] {
            assert_eq!(process_cpu_time(none), None, "pid {none}");
        }
    }
}
