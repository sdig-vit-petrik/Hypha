//! The C conversion of the supervision keys of an input port table.
//!
//! The rules live in `hypha_runtime::port_limits`.

use hypha_runtime::port_limits::PortError;

use crate::cycle::HyphaSupervisionLimits;
use crate::status::Error;

impl From<hypha_cycle::SupervisionLimits> for HyphaSupervisionLimits {
    /// The port table reads a limit of one hour at most, so it fits an `i64`; a larger
    /// value saturates rather than wraps.
    fn from(limits: hypha_cycle::SupervisionLimits) -> Self {
        Self {
            silence_nanos: i64::try_from(limits.silence_nanos).unwrap_or(i64::MAX),
            stagnation_nanos: i64::try_from(limits.stagnation_nanos).unwrap_or(i64::MAX),
        }
    }
}

/// The status and the detail text that a refused port table reports.
pub(crate) fn refusal(error: PortError) -> (Error, String) {
    let status = match error {
        PortError::Missing(_) => Error::NotAvailable,
        PortError::Invalid(_) => Error::InvalidArgument,
    };
    (status, error.message().to_owned())
}
