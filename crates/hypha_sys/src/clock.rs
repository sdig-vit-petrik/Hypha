//! The host's monotonic clock, and on Linux a timer that expires at a time on it.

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

#[cfg(target_os = "linux")]
pub use linux::MonotonicTimer;

#[cfg(target_os = "linux")]
mod linux {
    use std::io;
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

    const NANOS_PER_SECOND: i64 = 1_000_000_000;

    /// A non-blocking `timerfd` on `CLOCK_MONOTONIC` that turns readable at an absolute
    /// time, once.
    #[derive(Debug)]
    pub struct MonotonicTimer {
        fd: OwnedFd,
    }

    impl MonotonicTimer {
        /// A disarmed timer, closed on exec.
        ///
        /// # Errors
        /// The error of `timerfd_create`.
        pub fn new() -> io::Result<Self> {
            let flags = libc::TFD_CLOEXEC | libc::TFD_NONBLOCK;
            // SAFETY: `timerfd_create` takes a clock and flags and returns a new descriptor
            // or -1.
            let raw = unsafe { libc::timerfd_create(libc::CLOCK_MONOTONIC, flags) };
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `raw` is a new descriptor that nothing else owns.
            Ok(Self { fd: unsafe { OwnedFd::from_raw_fd(raw) } })
        }

        /// Expire at `nanos` on `CLOCK_MONOTONIC`, or never with `None`. A time at or before
        /// the clock's origin has passed: the timer expires at once. Setting the timer
        /// also clears an expiry that nobody read.
        ///
        /// # Errors
        /// The error of `timerfd_settime`.
        pub fn set(&self, nanos: Option<i64>) -> io::Result<()> {
            let value = libc::itimerspec {
                it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
                it_value: nanos.map_or(libc::timespec { tv_sec: 0, tv_nsec: 0 }, expiry),
            };
            // SAFETY: the descriptor is a timerfd this value owns; `value` is a valid
            // `itimerspec`, and a null old value asks for none.
            let status = unsafe {
                libc::timerfd_settime(
                    self.fd.as_raw_fd(),
                    libc::TFD_TIMER_ABSTIME,
                    &raw const value,
                    std::ptr::null_mut(),
                )
            };
            if status < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        /// Whether the timer expired since it was last set or read; reading clears it.
        ///
        /// # Errors
        /// The error of `read`, except `EAGAIN`, which means not expired.
        pub fn take_expiry(&self) -> io::Result<bool> {
            let mut count = [0_u8; 8];
            // SAFETY: `count` is writable for its full length.
            let read =
                unsafe { libc::read(self.fd.as_raw_fd(), count.as_mut_ptr().cast(), count.len()) };
            if read >= 0 {
                return Ok(true);
            }
            let cause = io::Error::last_os_error();
            if cause.kind() == io::ErrorKind::WouldBlock {
                return Ok(false);
            }
            Err(cause)
        }
    }

    impl AsFd for MonotonicTimer {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.fd.as_fd()
        }
    }

    impl AsRawFd for MonotonicTimer {
        fn as_raw_fd(&self) -> RawFd {
            self.fd.as_raw_fd()
        }
    }

    /// `nanos` as an absolute expiry, never zero, since zero disarms the timer.
    pub(super) fn expiry(nanos: i64) -> libc::timespec {
        let nanos = nanos.max(1);
        libc::timespec { tv_sec: nanos / NANOS_PER_SECOND, tv_nsec: nanos % NANOS_PER_SECOND }
    }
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

    #[cfg(target_os = "linux")]
    #[test]
    fn an_expiry_is_never_zero() {
        use super::linux::expiry;
        for passed in [i64::MIN, -1, 0] {
            let at = expiry(passed);
            assert_eq!((at.tv_sec, at.tv_nsec), (0, 1));
        }
        let last = expiry(i64::MAX);
        assert_eq!((last.tv_sec, last.tv_nsec), (9_223_372_036, 854_775_807));
    }
}
