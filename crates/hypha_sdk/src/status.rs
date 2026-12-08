//! Turning a refusal of the runtime into the crate's error string.

use crate::ffi;

/// One error message that names what failed and why, as in
/// "cannot detach: invalid state (status 20)".
pub(crate) fn named_error(what: impl std::fmt::Display, error: ffi::Error) -> String {
    format!("{what}: {error}")
}

/// [`named_error`] for a status code of the C ABI's numbering; `Ok` reads as `Backend`,
/// since a failure is reported.
pub(crate) fn status_error(what: &str, status: i32) -> String {
    named_error(what, ffi::Error::from_status_code(status).unwrap_or(ffi::Error::Backend))
}
