//! The timed wait of a `WaitSet` on its wake-up socket (Linux).

use std::os::fd::{AsRawFd as _, BorrowedFd};
use std::time::Duration;

/// What ended a [`wait_readable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wake {
    /// The descriptor has data to read.
    Readable,
    /// The timeout passed.
    TimedOut,
    /// A signal interrupted the wait.
    Interrupted,
}

/// Wait until `fd` is readable, at most `timeout` (`None`: no limit). The timeout is
/// kept to the nanosecond, not rounded to milliseconds.
///
/// # Errors
/// The failure of `ppoll`, other than an interrupting signal.
pub fn wait_readable(fd: BorrowedFd<'_>, timeout: Option<Duration>) -> std::io::Result<Wake> {
    let mut poll = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let limit = timeout.map(|timeout| libc::timespec {
        tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
        tv_nsec: libc::c_long::from(timeout.subsec_nanos()),
    });
    let limit_pointer = limit.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
    // SAFETY: `poll` and `limit` live on this stack frame for the whole call, the count is
    // one, and a null signal mask keeps the thread's own mask.
    let result = unsafe { libc::ppoll(&raw mut poll, 1, limit_pointer, std::ptr::null()) };
    match result {
        0 => Ok(Wake::TimedOut),
        1.. => Ok(Wake::Readable),
        _ => {
            let cause = std::io::Error::last_os_error();
            if cause.kind() == std::io::ErrorKind::Interrupted {
                Ok(Wake::Interrupted)
            } else {
                // COVERAGE: the descriptor is borrowed, so open, and the pointers are locals;
                // `ppoll` then fails only with ENOMEM, which the caller gets as the error.
                Err(cause)
            }
        }
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use std::os::fd::AsFd as _;
    use std::os::unix::net::UnixDatagram;
    use std::time::Duration;

    use super::{Wake, wait_readable};

    #[test]
    fn a_socket_with_a_datagram_is_readable_and_an_empty_one_times_out() {
        let (sender, receiver) = UnixDatagram::pair().expect("pair");
        let waited = wait_readable(receiver.as_fd(), Some(Duration::ZERO)).expect("wait");
        assert_eq!(waited, Wake::TimedOut);
        sender.send(&[1]).expect("send");
        let waited = wait_readable(receiver.as_fd(), None).expect("wait");
        assert_eq!(waited, Wake::Readable);
    }
}
