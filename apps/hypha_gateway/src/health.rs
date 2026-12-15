//! One check of the gateway's health report, as `diagnostic_msgs/DiagnosticStatus` has it.

/// The severity of a check. `Error` and `Stale` mark the gateway node degraded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    /// The check holds.
    Ok = 0,
    /// The check holds, with a remark.
    Warn = 1,
    /// The check failed.
    Error = 2,
    /// The checked input is silent or stagnant.
    Stale = 3,
}

/// One named check with its severity and a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// The name, such as `gateway/routes` or `bridge/udp`.
    pub name: String,
    /// The severity.
    pub level: Level,
    /// The message: the state and the counts behind it.
    pub message: String,
}

impl Check {
    /// A check `name` of `level` with `message`.
    pub fn new(name: impl Into<String>, level: Level, message: impl Into<String>) -> Self {
        Self { name: name.into(), level, message: message.into() }
    }
}
