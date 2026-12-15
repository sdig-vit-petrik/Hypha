//! The user this process runs as.

/// The effective user id of this process.
#[must_use]
pub fn effective_uid() -> u32 {
    // SAFETY: `geteuid` has no precondition and cannot fail.
    unsafe { libc::geteuid() }
}
