//! Helpers shared by the integration tests of this crate.

pub(crate) mod sealed_send;

#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
pub(crate) mod two_schemas;

/// The log capture of the unit tests: see the file.
#[allow(dead_code, reason = "each test binary uses only some of the shared helpers")]
#[path = "../../src/test_log.rs"]
pub(crate) mod test_log;
