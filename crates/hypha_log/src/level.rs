//! Severity levels.

/// A severity. A line reaches a target when its level is at or above the
/// level of the module and at or above the level of the target.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Finest detail.
    Trace = 0,
    /// Detail for a developer.
    Debug = 1,
    /// Normal events.
    Info = 2,
    /// A fault that the node can handle.
    Warn = 3,
    /// A fault that the node cannot handle.
    Error = 4,
    /// A fault after which the node cannot continue. It does not stop the process.
    Fatal = 5,
    /// No line. This is a threshold, never the level of a line.
    Off = 6,
}

impl Level {
    /// The level for `name`: `trace`, `debug`, `info`, `warn`, `error`, `fatal` or `off`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Level> {
        match name {
            "trace" => Some(Level::Trace),
            "debug" => Some(Level::Debug),
            "info" => Some(Level::Info),
            "warn" => Some(Level::Warn),
            "error" => Some(Level::Error),
            "fatal" => Some(Level::Fatal),
            "off" => Some(Level::Off),
            _ => None,
        }
    }

    /// The level for a C ABI value, or `None` when the value is out of range.
    #[must_use]
    pub fn from_raw(raw: u32) -> Option<Level> {
        match raw {
            0 => Some(Level::Trace),
            1 => Some(Level::Debug),
            2 => Some(Level::Info),
            3 => Some(Level::Warn),
            4 => Some(Level::Error),
            5 => Some(Level::Fatal),
            6 => Some(Level::Off),
            _ => None,
        }
    }

    /// The upper-case name written in a line.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
            Level::Fatal => "FATAL",
            Level::Off => "OFF",
        }
    }

    /// The ANSI colour of the level field on a terminal.
    pub(crate) fn colour(self) -> &'static str {
        match self {
            Level::Trace => "\x1b[37m",
            Level::Debug => "\x1b[36m",
            Level::Info => "\x1b[32m",
            Level::Warn => "\x1b[33m",
            Level::Error => "\x1b[31m",
            Level::Fatal => "\x1b[1;31m",
            Level::Off => "\x1b[0m",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Level;

    const ALL: [Level; 7] = [
        Level::Trace,
        Level::Debug,
        Level::Info,
        Level::Warn,
        Level::Error,
        Level::Fatal,
        Level::Off,
    ];

    #[test]
    fn each_level_has_its_label_and_its_colour() {
        let rows = [
            (Level::Trace, "TRACE", "\x1b[37m"),
            (Level::Debug, "DEBUG", "\x1b[36m"),
            (Level::Info, "INFO", "\x1b[32m"),
            (Level::Warn, "WARN", "\x1b[33m"),
            (Level::Error, "ERROR", "\x1b[31m"),
            (Level::Fatal, "FATAL", "\x1b[1;31m"),
            (Level::Off, "OFF", "\x1b[0m"),
        ];
        for (level, label, colour) in rows {
            assert_eq!((level.label(), level.colour()), (label, colour), "{level:?}");
        }
    }

    #[test]
    fn a_level_is_found_by_its_name_and_by_its_number_and_by_nothing_else() {
        for (number, level) in (0_u32..).zip(ALL) {
            assert_eq!(Level::from_raw(number), Some(level));
            let name = level.label().to_ascii_lowercase();
            assert_eq!(Level::from_name(&name), Some(level), "{name}");
            assert_eq!(level as u32, number);
        }
        assert_eq!(Level::from_raw(7), None);
        assert_eq!(Level::from_name("INFO"), None, "names are lower case");
        assert_eq!(Level::from_name("err"), None);
    }
}
