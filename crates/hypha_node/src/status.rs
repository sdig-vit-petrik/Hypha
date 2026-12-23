//! What a call reports back.

use hypha_core::port::PortError;

/// Why a safe call of this crate failed: one variant per status code but 0 (`Ok`).
///
/// Each variant has the number of its status, so `error as i32` is the status code too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Status code 1.
    InvalidArgument = 1,
    /// Status code 2.
    InvalidTopic = 2,
    /// Status code 3.
    PoolExhausted = 3,
    /// Status code 8.
    BorrowLimit = 8,
    /// Status code 4.
    TooLarge = 4,
    /// Status code 5.
    Disconnected = 5,
    /// Status code 6.
    Backend = 6,
    /// Status code 7.
    Panic = 7,
    /// Status code 9.
    InvalidFrame = 9,
    /// Status code 10.
    InvalidOperation = 10,
    /// Status code 11.
    NotAvailable = 11,
    /// Status code 12.
    InvalidSchema = 12,
    /// Status code 13.
    ResourceLimit = 13,
    /// Status code 15.
    CorruptPayload = 15,
    /// Status code 16.
    SequenceGap = 16,
    // Status code 17 is unused: it was `QosMismatch` (#650).
    /// Status code 18.
    Timeout = 18,
    /// Status code 20.
    InvalidState = 20,
    /// Status code 22.
    ClockRewound = 22,
    /// Status code 23.
    ApplicationFailed = 23,
    /// Status code 24.
    LoanLimit = 24,
}

impl Error {
    /// The error a status code stands for: `Backend` for a code that names no error.
    pub(crate) const fn from_code(code: i32) -> Self {
        match code {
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

/// What the caller of a work item answers the run loop (#283). The pull ABI gives
/// `Continue` for `HYPHA_STATUS_OK` and `Fail` for any other status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallbackAction {
    /// Go on with the run.
    Continue,
    /// Go on, after a failure the run survives; the failure is counted.
    ContinueAfter(Error),
    /// Stop the run and report a requested stop.
    Stop,
    /// Stop as requested, after a failure; the failure is counted.
    StopAfter(Error),
    /// Stop the run and report its failure with this error.
    Fail(Error),
}

impl CallbackAction {
    /// The failure the answer reports, counted whatever the run does next.
    #[must_use]
    pub const fn failure(self) -> Option<Error> {
        match self {
            Self::Continue | Self::Stop => None,
            Self::ContinueAfter(error) | Self::StopAfter(error) | Self::Fail(error) => Some(error),
        }
    }

    /// Whether the run goes on after this answer, with or without a failure.
    #[must_use]
    pub const fn continues(self) -> bool {
        matches!(self, Self::Continue | Self::ContinueAfter(_))
    }

    /// Whether a step that answered this sends its outputs: only a clean continue does. A
    /// step that failed, stopped, or continued after a failure sends none (FSR-38).
    #[must_use]
    pub const fn sends_outputs(self) -> bool {
        matches!(self, Self::Continue)
    }
}

impl From<hypha_core::frame_validation::FrameRejection> for Error {
    /// The error a subscriber answers for a frame it refused.
    fn from(rejection: hypha_core::frame_validation::FrameRejection) -> Self {
        use hypha_core::frame_validation::FrameRejection;
        match rejection {
            FrameRejection::InvalidFrame => Self::InvalidFrame,
            FrameRejection::CorruptPayload => Self::CorruptPayload,
            FrameRejection::SchemaMismatch => Self::InvalidSchema,
            FrameRejection::Sequence => Self::SequenceGap,
        }
    }
}

impl From<PortError> for Error {
    fn from(cause: PortError) -> Self {
        match cause {
            PortError::PoolExhausted => Self::PoolExhausted,
            PortError::BorrowLimit => Self::BorrowLimit,
            PortError::LoanLimit => Self::LoanLimit,
            PortError::TooLarge { .. } => Self::TooLarge,
            PortError::Disconnected => Self::Disconnected,
            PortError::NotAvailable => Self::NotAvailable,
            PortError::ResourceLimit => Self::ResourceLimit,
            PortError::InvalidTopic => Self::InvalidTopic,
            PortError::Timeout => Self::Timeout,
            PortError::Backend(_) => Self::Backend,
            PortError::InvalidState => Self::InvalidState,
            PortError::InvalidArgument | PortError::InvalidDomain => Self::InvalidArgument,
            PortError::Callback { status, .. } => Self::from_code(status),
        }
    }
}

impl Error {
    /// The error a status code stands for: `None` for `Ok`, `Backend` for a code that names
    /// no status.
    #[must_use]
    pub const fn from_status_code(code: i32) -> Option<Self> {
        if code == 0 { None } else { Some(Self::from_code(code)) }
    }

    /// What the error means, in a few words a person reads.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid argument",
            Self::InvalidTopic => "invalid topic",
            Self::PoolExhausted => "no free buffer",
            Self::BorrowLimit => "too many received samples held",
            Self::TooLarge => "too large",
            Self::Disconnected => "disconnected",
            Self::Backend => "transport failure",
            Self::Panic => "callback threw",
            Self::InvalidFrame => "not an hypha frame",
            Self::InvalidOperation => "delivery styles mixed on one subscriber",
            Self::NotAvailable => "not available",
            Self::InvalidSchema => "invalid schema",
            Self::ResourceLimit => "resource limit",
            Self::CorruptPayload => "corrupt payload",
            Self::SequenceGap => "a sample was lost, repeated or out of order",
            Self::Timeout => "timeout",
            Self::InvalidState => "invalid state",
            Self::ClockRewound => "the clock went back",
            Self::ApplicationFailed => "the application failed the run",
            Self::LoanLimit => "every loan of the publisher is held",
        }
    }
}

impl std::fmt::Display for Error {
    /// The description and the status code, as in "invalid state (status 20)".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (status {})", self.describe(), *self as i32)
    }
}

impl std::error::Error for Error {}

impl From<hypha_cycle::CycleError> for Error {
    fn from(cause: hypha_cycle::CycleError) -> Self {
        match cause {
            hypha_cycle::CycleError::InvalidArgument => Self::InvalidArgument,
            hypha_cycle::CycleError::ResourceLimit => Self::ResourceLimit,
            hypha_cycle::CycleError::TooLarge => Self::TooLarge,
        }
    }
}

#[cfg(test)]
mod error_code_tests {
    use hypha_core::port::PortError;

    use super::Error;

    const EVERY_ERROR: [Error; 20] = [
        Error::InvalidArgument,
        Error::InvalidTopic,
        Error::PoolExhausted,
        Error::BorrowLimit,
        Error::TooLarge,
        Error::Disconnected,
        Error::Backend,
        Error::Panic,
        Error::InvalidFrame,
        Error::InvalidOperation,
        Error::NotAvailable,
        Error::InvalidSchema,
        Error::ResourceLimit,
        Error::CorruptPayload,
        Error::SequenceGap,
        Error::Timeout,
        Error::InvalidState,
        Error::ClockRewound,
        Error::ApplicationFailed,
        Error::LoanLimit,
    ];

    #[test]
    fn an_error_cast_to_a_number_reads_back_as_itself() {
        for error in EVERY_ERROR {
            assert_eq!(Error::from_code(error as i32), error, "{error:?}");
            assert_eq!(Error::from_status_code(error as i32), Some(error), "{error:?}");
        }
        assert_eq!(Error::from_status_code(0), None);
        assert_eq!(Error::from_status_code(14), Some(Error::Backend));
    }

    #[test]
    fn every_error_describes_itself_and_every_answer_reports_its_failure() {
        use super::CallbackAction;
        for error in EVERY_ERROR {
            assert!(!error.describe().is_empty(), "{error:?}");
            let text = error.to_string();
            assert!(text.ends_with(&format!("(status {})", error as i32)), "{text}");
            assert_eq!(CallbackAction::Fail(error).failure(), Some(error));
            assert_eq!(CallbackAction::StopAfter(error).failure(), Some(error));
            assert_eq!(CallbackAction::ContinueAfter(error).failure(), Some(error));
        }
        assert_eq!(CallbackAction::Continue.failure(), None);
        assert_eq!(CallbackAction::Stop.failure(), None);
    }

    #[test]
    fn every_frame_rejection_has_its_error() {
        use hypha_core::frame_validation::FrameRejection::{
            CorruptPayload, InvalidFrame, SchemaMismatch, Sequence,
        };
        let cases = [
            (InvalidFrame, Error::InvalidFrame),
            (CorruptPayload, Error::CorruptPayload),
            (SchemaMismatch, Error::InvalidSchema),
            (Sequence, Error::SequenceGap),
        ];
        for (rejection, error) in cases {
            assert_eq!(Error::from(rejection), error, "{rejection:?}");
        }
    }

    #[test]
    fn every_transport_error_has_its_status() {
        let cases = [
            (PortError::PoolExhausted, Error::PoolExhausted),
            (PortError::BorrowLimit, Error::BorrowLimit),
            (PortError::LoanLimit, Error::LoanLimit),
            (PortError::TooLarge { requested: 9, limit: 8 }, Error::TooLarge),
            (PortError::Disconnected, Error::Disconnected),
            (PortError::NotAvailable, Error::NotAvailable),
            (PortError::ResourceLimit, Error::ResourceLimit),
            (PortError::InvalidTopic, Error::InvalidTopic),
            (PortError::Timeout, Error::Timeout),
            (PortError::Backend(3), Error::Backend),
            (PortError::InvalidState, Error::InvalidState),
            (PortError::InvalidArgument, Error::InvalidArgument),
            (PortError::InvalidDomain, Error::InvalidArgument),
            (PortError::Callback { attachment: 3, status: 20 }, Error::InvalidState),
        ];
        for (cause, expected) in cases {
            assert_eq!(Error::from(cause), expected, "{cause:?}");
        }
    }
}
