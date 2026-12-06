//! The two kinds of failure: a configuration refused at load or compile time, and one
//! dataset or message refused at run time.

use std::fmt;

/// Why a manifest, a schema or a plan was refused. Each carries the reason as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// Something the configuration names does not exist: a `.msg` file, a route.
    NotFound(String),
    /// The configuration exists and is wrong.
    Invalid(String),
}

impl ConfigError {
    /// The reason, as text.
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            Self::NotFound(reason) | Self::Invalid(reason) => reason,
        }
    }

    /// The same error with `context` before its reason.
    #[must_use]
    pub fn within(self, context: &str) -> Self {
        match self {
            Self::NotFound(reason) => Self::NotFound(format!("{context}: {reason}")),
            Self::Invalid(reason) => Self::Invalid(format!("{context}: {reason}")),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.reason())
    }
}

impl std::error::Error for ConfigError {}

/// An [`ConfigError::Invalid`] from a formatted reason.
pub(crate) fn invalid(reason: impl Into<String>) -> ConfigError {
    ConfigError::Invalid(reason.into())
}

/// Why one translation was refused. Nothing a refused translation wrote is valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslateError {
    /// The input is not the size the route expects.
    SizeMismatch {
        /// The bytes the route expects (the least it accepts, for a minimum length).
        expected: usize,
        /// The bytes given.
        actual: usize,
    },
    /// The input ends inside a field, or a count in it runs past its end.
    Truncated,
    /// The input has bytes after the end of the message.
    TrailingBytes,
    /// The value of the route's field `field` does not fit its target.
    OutOfRange {
        /// The index of the field in the route.
        field: usize,
    },
    /// The dataset's integrity check failed.
    Integrity,
    /// The output buffer holds fewer bytes than the translation writes.
    OutputTooSmall {
        /// The bytes the translation writes.
        needed: usize,
    },
}

impl fmt::Display for TranslateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SizeMismatch { expected, actual } => {
                write!(formatter, "the input holds {actual} bytes, the route expects {expected}")
            }
            Self::Truncated => formatter.write_str("the input ends inside a field"),
            Self::TrailingBytes => formatter.write_str("the input has bytes after the message"),
            Self::OutOfRange { field } => write!(formatter, "field {field} is out of range"),
            Self::Integrity => formatter.write_str("the integrity check failed"),
            Self::OutputTooSmall { needed } => {
                write!(formatter, "the output buffer holds fewer than {needed} bytes")
            }
        }
    }
}

impl std::error::Error for TranslateError {}
