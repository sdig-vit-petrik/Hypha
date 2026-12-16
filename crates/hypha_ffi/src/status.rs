//! The status every C call returns, and its conversions from the errors of `hypha_node`.

use crate::bridge::{Status, Text};
use hypha_core::port::PortError;
use hypha_node::status::Error;

/// What a call reports back.
///
/// Only [`HyphaStatus::Ok`] means an output parameter was filled.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaStatus {
    /// The call succeeded.
    Ok = 0,
    /// A pointer was null, or a length made no sense.
    InvalidArgument = 1,
    /// The topic name was empty or refused.
    InvalidTopic = 2,
    /// No buffer was free. The caller drops this message.
    PoolExhausted = 3,
    /// The subscriber holds its maximum number of received samples.
    BorrowLimit = 8,
    /// The requested buffer is larger than the transport carries.
    TooLarge = 4,
    /// The endpoint is closed.
    Disconnected = 5,
    /// The transport failed for a reason of its own.
    Backend = 6,
    /// A foreign callback threw, or returned this status. The call did nothing.
    Panic = 7,
    /// The received-sample frame is not an hypha frame.
    InvalidFrame = 9,
    /// Owning receive and `WaitSet` dispatch were mixed on one subscriber.
    InvalidOperation = 10,
    /// A required service, schema record, or capability was not available.
    NotAvailable = 11,
    /// A schema record failed parsing, validation, or hash checking.
    InvalidSchema = 12,
    /// An operation was rejected because a fixed resource limit was reached.
    ResourceLimit = 13,
    /// The frame CRC-32C does not match the sample header, payload and topic.
    CorruptPayload = 15,
    /// The frame sequence was not newer than the last one from its publisher.
    SequenceGap = 16,
    // 17 is unused: it was `QosMismatch`, deleted with the endpoint policies (#650).
    /// Monotonic or simulation timeout elapsed.
    Timeout = 18,
    /// Operation invoked in invalid state.
    InvalidState = 20,
    /// A `/clock` sample went below the node's last one: a run of a `WaitSet` on simulated
    /// time ends with it, whatever it dispatches (cycles, plain timers, plain
    /// subscriptions); a command-line tool's node is exempt. The process restarts.
    ClockRewound = 22,
    /// The application asked for its run to fail (`waitset_request_failure`).
    ApplicationFailed = 23,
    /// The publisher's callers already hold all its loans (its loan count). Nothing was
    /// taken from the pool: send or drop a held loan, then ask again.
    LoanLimit = 24,
}

impl HyphaStatus {
    /// Whether `code` is the value of a status, `Ok` included.
    #[must_use]
    pub const fn is_status(code: i32) -> bool {
        // `from_i32` reads a code that names no status as `Backend`, whose own code is 6.
        Self::from_i32(code) as i32 == code
    }

    /// Convert an integer error code back into an [`HyphaStatus`].
    #[must_use]
    pub const fn from_i32(val: i32) -> Self {
        match val {
            0 => Self::Ok,
            1 => Self::InvalidArgument,
            2 => Self::InvalidTopic,
            3 => Self::PoolExhausted,
            4 => Self::TooLarge,
            5 => Self::Disconnected,
            7 => Self::Panic,
            8 => Self::BorrowLimit,
            9 => Self::InvalidFrame,
            10 => Self::InvalidOperation,
            11 => Self::NotAvailable,
            12 => Self::InvalidSchema,
            13 => Self::ResourceLimit,
            15 => Self::CorruptPayload,
            16 => Self::SequenceGap,
            18 => Self::Timeout,
            20 => Self::InvalidState,
            22 => Self::ClockRewound,
            23 => Self::ApplicationFailed,
            24 => Self::LoanLimit,
            _ => Self::Backend,
        }
    }
}

impl From<Error> for HyphaStatus {
    fn from(error: Error) -> Self {
        // `Error` has the number of its status, so the number names the status.
        Self::from_i32(error as i32)
    }
}

impl From<PortError> for HyphaStatus {
    fn from(cause: PortError) -> Self {
        Self::from(Error::from(cause))
    }
}

impl From<HyphaStatus> for Error {
    /// The error a status of a lower layer stands for. A status that is not an error is
    /// `Backend`: the lower layer broke its contract.
    fn from(status: HyphaStatus) -> Self {
        Self::from_status_code(status as i32).unwrap_or(Self::Backend)
    }
}

impl Status {
    /// The result of a call that succeeded.
    pub(crate) const fn ok() -> Self {
        Self { code: 0, reason: String::new() }
    }

    /// The refusal of a call, with `reason`.
    pub(crate) fn refused(error: Error, reason: impl Into<String>) -> Self {
        Self { code: error as i32, reason: reason.into() }
    }

    /// The refusal of a call whose safe function records its reason (`hypha_node::last_error`):
    /// that reason, or `generic` when it recorded none. The caller clears the record before
    /// the call, so a reason of an earlier call is never taken for this one.
    pub(crate) fn recorded(error: Error, generic: &str) -> Self {
        let recorded = hypha_node::last_error::last_error();
        Self::refused(error, if recorded.is_empty() { generic.to_owned() } else { recorded })
    }

    /// `Ok` for an `Ok` result, else the status of its error with `reason`.
    #[cfg(feature = "replay")]
    pub(crate) fn of(result: Result<(), Error>, reason: &str) -> Self {
        result.map_or_else(|error| Self::refused(error, reason), |()| Self::ok())
    }
}

impl Text {
    /// The text a call found.
    pub(crate) fn found(text: String) -> Self {
        Self { status: Status::ok(), text }
    }

    /// A refused call: no text.
    pub(crate) fn refused(status: Status) -> Self {
        Self { status, text: String::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::{Error, HyphaStatus};

    #[test]
    fn an_error_cast_to_a_number_is_the_code_of_its_status() {
        let codes = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 18, 20, 22, 23, 24];
        for code in codes {
            let error = Error::from_status_code(code).expect("a code but 0 is an error");
            assert_eq!(HyphaStatus::from(error) as i32, error as i32, "{error:?}");
            assert_eq!(Error::from(HyphaStatus::from(error)), error, "{error:?}");
        }
        assert_eq!(Error::from(HyphaStatus::Ok), Error::Backend);
    }

    #[test]
    fn a_code_is_a_status_only_when_it_reads_back_as_itself() {
        for code in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 16, 18, 20, 22, 23, 24] {
            assert!(HyphaStatus::is_status(code), "{code}");
        }
        for code in [-1, 14, 17, 19, 21, 25, 999, i32::MIN, i32::MAX] {
            assert!(!HyphaStatus::is_status(code), "{code}");
        }
    }
}
