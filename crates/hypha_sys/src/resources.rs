//! The open-file limit of this process, and the user it runs as.

use std::io;

/// A resource limit of this process; `None` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    /// The soft limit, the one enforced.
    pub current: Option<u64>,
    /// The hard limit, the most the soft limit may be raised to.
    pub maximum: Option<u64>,
}

/// The open-file limit (`RLIMIT_NOFILE`) of this process.
///
/// # Errors
/// The error of `getrlimit`.
pub fn open_file_limit() -> io::Result<Limit> {
    let mut raw = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `raw` is a valid `rlimit` for the call to fill.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut raw) } != 0 {
        // COVERAGE: `RLIMIT_NOFILE` exists on every supported system and `raw` is a live
        // local, so `getrlimit` cannot fail; an error would reach the caller.
        return Err(io::Error::last_os_error());
    }
    let finite = |value: libc::rlim_t| (value != libc::RLIM_INFINITY).then_some(value);
    Ok(Limit { current: finite(raw.rlim_cur), maximum: finite(raw.rlim_max) })
}

/// Set the open-file limit (`RLIMIT_NOFILE`) of this process.
///
/// # Errors
/// The error of `setrlimit`.
pub fn set_open_file_limit(limit: Limit) -> io::Result<()> {
    let raw = libc::rlimit {
        rlim_cur: limit.current.unwrap_or(libc::RLIM_INFINITY),
        rlim_max: limit.maximum.unwrap_or(libc::RLIM_INFINITY),
    };
    // SAFETY: `raw` is a valid `rlimit`.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const raw) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The effective user id of this process.
#[must_use]
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` has no precondition and cannot fail.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed call is a test failure")]
mod tests {
    use super::{Limit, open_file_limit, set_open_file_limit};

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call getrlimit")]
    fn setting_the_open_file_limit_it_holds_keeps_it() {
        let limit = open_file_limit().expect("getrlimit");
        assert!(limit.current.is_none_or(|soft| limit.maximum.is_none_or(|hard| soft <= hard)));
        set_open_file_limit(limit).expect("setrlimit");
        assert_eq!(open_file_limit().expect("getrlimit"), limit);
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call getrlimit")]
    fn a_soft_limit_above_the_hard_limit_is_refused_and_changes_nothing() {
        let before = open_file_limit().expect("getrlimit");
        let inverted = Limit { current: Some(64), maximum: Some(32) };
        let error = set_open_file_limit(inverted).expect_err("soft above hard");
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
        assert_eq!(open_file_limit().expect("getrlimit"), before);
    }
}
