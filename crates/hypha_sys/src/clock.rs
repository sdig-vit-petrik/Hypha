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
                // COVERAGE: `timerfd_create` fails only when the process or the host is out of
                // descriptors or memory; the caller then gets that OS error from `new`.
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
                // COVERAGE: the descriptor is an open timerfd and `expiry` always builds a valid
                // `itimerspec`, so `timerfd_settime` cannot fail; an error would reach the caller.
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
            match cause.kind() {
                io::ErrorKind::WouldBlock => Ok(false),
                // COVERAGE: a non-blocking timerfd read of 8 bytes ends only in a count or
                // EAGAIN, so any other error is a kernel fault; the caller then gets it.
                _ => Err(cause),
            }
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

#[cfg(all(test, target_os = "linux"))]
#[expect(clippy::expect_used, reason = "a failed call is a test failure")]
mod timer_tests {
    use std::os::fd::{AsFd as _, AsRawFd as _};

    use super::MonotonicTimer;

    /// Block until `timer` has expired.
    fn wait_readable(timer: &MonotonicTimer) {
        let mut poll = libc::pollfd { fd: timer.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: `poll` lives on this stack frame for the whole call, the count is one, and
        // a negative timeout waits without limit.
        let result = unsafe { libc::poll(&raw mut poll, 1, -1) };
        assert_eq!(result, 1, "the timer is readable");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call timerfd_create")]
    fn a_timer_expires_once_and_setting_it_clears_an_expiry_nobody_read() {
        let timer = MonotonicTimer::new().expect("timerfd");
        assert!(!timer.take_expiry().expect("read"), "a new timer is disarmed");
        // A time at or before the origin has passed: the timer expires at once.
        timer.set(Some(0)).expect("arm");
        wait_readable(&timer);
        assert!(timer.take_expiry().expect("read"), "expired");
        assert!(!timer.take_expiry().expect("read"), "reading clears the expiry");
        timer.set(Some(0)).expect("arm");
        wait_readable(&timer);
        timer.set(None).expect("disarm");
        assert!(!timer.take_expiry().expect("read"), "setting clears the unread expiry");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call timerfd_create")]
    fn both_descriptor_views_of_a_timer_name_the_same_descriptor() {
        let timer = MonotonicTimer::new().expect("timerfd");
        assert_eq!(timer.as_fd().as_raw_fd(), timer.as_raw_fd());
    }
}
