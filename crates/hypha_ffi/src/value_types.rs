//! The other `#[repr(C)]` values of the C ABI: node checks, log levels and the report of a run.

use std::os::raw::c_char;

use hypha_node::waitset::HyphaAttachmentId;

/// One check as the C ABI passes it: borrowed for the call that receives it and copied
/// before that call returns. A null pointer is allowed only for a length of zero.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaNodeCheck {
    /// The name bytes: UTF-8, not NUL-terminated, 1 to `MAX_NAME_BYTES` (128) bytes.
    pub name: *const c_char,
    /// The byte count of `name`.
    pub name_len: usize,
    /// 0 `OK`, 1 `WARN`, 2 `ERROR`, 3 `STALE`, the levels of `diagnostic_msgs`.
    pub level: u8,
    /// The message bytes: UTF-8, not NUL-terminated; empty allowed. At most 256 bytes: a
    /// longer message is cut, at a character boundary, and ends in `...`.
    pub message: *const c_char,
    /// The byte count of `message`.
    pub message_len: usize,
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
    /// Callbacks that ran longer than 10 ms of host monotonic time. Each is logged at
    /// most once per 1 s warning interval.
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
