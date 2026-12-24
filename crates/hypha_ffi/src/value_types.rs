//! The other `#[repr(C)]` values of the C ABI: configuration values and their results, node
//! checks, log levels and the report of a run.

use std::os::raw::c_char;
use std::ptr;

use hypha_node::waitset::HyphaAttachmentId;

/// Numeric configuration constraints. A range includes both endpoints.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HyphaNumberConstraint {
    /// Refuse NaN and infinity.
    Finite = 0,
    /// Require a finite value greater than zero.
    Positive = 1,
    /// Require a finite value between finite, ordered bounds.
    Range = 2,
    /// Require a finite value of at least zero.
    NonNegative = 3,
    /// Require a finite value less than zero.
    Negative = 4,
    /// Require a finite value of at most zero.
    NonPositive = 5,
}

/// A configured value as it is stored. Only the field named by `kind` is
/// meaningful; the others are zero or null. `text` is not NUL-terminated and
/// borrows the configuration until it is destroyed (`hypha_config_destroy`, or
/// `hypha_node_destroy` for a node's own configuration).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HyphaConfigValue {
    /// One of `HYPHA_CONFIG_VALUE_*`.
    pub kind: u32,
    /// 0 or 1 when `kind` is `HYPHA_CONFIG_VALUE_BOOL`, else 0.
    pub bool_value: u8,
    /// The whole number when `kind` is `HYPHA_CONFIG_VALUE_INT`, else 0.
    pub int_value: i64,
    /// The number when `kind` is `HYPHA_CONFIG_VALUE_FLOAT`, else 0.
    pub float_value: f64,
    /// The bytes when `kind` is `HYPHA_CONFIG_VALUE_TEXT`, else null.
    pub text: *const c_char,
    /// The byte length of `text`, else 0.
    pub text_len: usize,
}

impl HyphaConfigValue {
    /// A value of `kind` with every field zero or null.
    #[must_use]
    pub const fn empty(kind: u32) -> Self {
        Self { kind, bool_value: 0, int_value: 0, float_value: 0.0, text: ptr::null(), text_len: 0 }
    }
}

/// One check declaration as the C ABI passes it: borrowed for the call that receives it and
/// copied before that call returns. A null pointer is allowed only for a length of zero.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaCheckDeclaration {
    /// `sizeof(HyphaCheckDeclaration)`; any other value is refused.
    pub size: u32,
    /// The name bytes: UTF-8, not NUL-terminated, 1 to 128 bytes of `[a-z0-9_/]`.
    pub name: *const c_char,
    /// The byte count of `name`.
    pub name_len: usize,
    /// What is checked: UTF-8, not NUL-terminated, at most 128 bytes; empty allowed.
    pub description: *const c_char,
    /// The byte count of `description`.
    pub description_len: usize,
    /// 0 every step of `cycle`, 1 silence of `silence_nanos`, 2 holds.
    pub freshness: u8,
    /// The cycle an every-step check counts: UTF-8, not NUL-terminated; empty for another rule.
    pub cycle: *const c_char,
    /// The byte count of `cycle`.
    pub cycle_len: usize,
    /// The span of a silence check, above zero; 0 for another rule.
    pub silence_nanos: i64,
}

/// The severity of a line. The functions take the level as a plain `u32`, so
/// an invalid value from C is counted and never undefined behaviour.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HyphaLogLevel {
    /// Finest detail.
    Trace = 0,
    /// Detail for a developer.
    Debug = 1,
    /// Normal events.
    Info = 2,
    /// A fault that the node survives.
    Warn = 3,
    /// A fault that stops one operation.
    Error = 4,
    /// A fault that stops the node.
    Fatal = 5,
    /// No line has this level. As a threshold it passes nothing.
    Off = 6,
}

/// The identifier of a registered module.
pub type HyphaLogModule = u32;

/// The outcome of one run.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaWaitSetRunReport {
    /// One of the `HYPHA_RUN_REASON_*` values.
    pub reason: u32,
    /// An [`HyphaStatus`] value. Zero when the run stopped as requested.
    pub status: i32,
    /// The registration the failure belongs to. Zero when it belongs to none.
    pub attachment: HyphaAttachmentId,
    /// Callbacks that ran longer than their budget: `[log] slow_callback_ms`, else the period
    /// of a timer or a cycle, else 10 ms. Each source is logged at most once per second.
    pub slow_callbacks: u64,
}

impl From<hypha_node::waitset::HyphaWaitSetRunReport> for HyphaWaitSetRunReport {
    fn from(report: hypha_node::waitset::HyphaWaitSetRunReport) -> Self {
        Self {
            reason: report.reason,
            status: report.status,
            attachment: report.attachment,
            slow_callbacks: report.slow_callbacks,
        }
    }
}
