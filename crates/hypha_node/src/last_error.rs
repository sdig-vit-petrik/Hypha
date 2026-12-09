//! The reason of the last refusal on the calling thread.
//!
//! The record is per thread. Every exported call except `hypha_last_error` and
//! `hypha_abi_revision` clears it on entry, and a call that returns a status other than `Ok`
//! leaves a reason in it: the specific one, or a generic one that names the call and the
//! status.

use std::cell::RefCell;

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Forget the recorded reason.
pub fn clear() {
    LAST_ERROR.with_borrow_mut(String::clear);
}

/// Log `reason` as an error, record it for `hypha_last_error`, and return `status`.
pub fn refuse<S>(status: S, reason: &str) -> S {
    log::error!(target: "hypha", "hypha: {reason}");
    LAST_ERROR.with_borrow_mut(|last| {
        last.clear();
        last.push_str(reason);
    });
    status
}

/// Record `reason()` unless this thread already holds a reason, and log nothing. For the
/// generic reason of a refusal that named none of its own.
pub fn record_if_empty(reason: impl FnOnce() -> String) {
    LAST_ERROR.with_borrow_mut(|last| {
        if last.is_empty() {
            *last = reason();
        }
    });
}

/// The reason of the last refusal on this thread, empty when the last call on it succeeded
/// (every call clears the record on entry).
#[must_use]
pub fn last_error() -> String {
    LAST_ERROR.with_borrow(String::clone)
}
