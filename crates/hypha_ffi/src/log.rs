//! The bridge adapters of `hypha_log`.

use crate::bridge::{LogModule, Status};
use hypha_log::{Level, LogError, ModuleId};
use hypha_node::status::Error;

/// Register a module by name; the same name gives the same identifier. Once 256 modules
/// (`default` included) exist, a new name is `ResourceLimit`, and the refusal is logged. A name
/// has 1 to 64 bytes from `A-Z`, `a-z`, `0-9`, `_` and `/`; any other, and bytes that are not
/// UTF-8, are `InvalidArgument`.
pub(crate) fn log_module_register(name: &[u8]) -> LogModule {
    let refused =
        |error: Error, reason: String| LogModule { status: Status::refused(error, reason), id: 0 };
    let Ok(name) = std::str::from_utf8(name) else {
        return refused(
            Error::InvalidArgument,
            "log_module_register: the name is not UTF-8".into(),
        );
    };
    match hypha_log::register_module(name) {
        Ok(ModuleId(id)) => LogModule { status: Status::ok(), id },
        Err(LogError::ResourceLimit) => {
            let reason =
                format!("log_module_register: the engine has 256 modules; refused \"{name}\"");
            log::error!(target: "hypha", "hypha: {reason}");
            refused(Error::ResourceLimit, reason)
        }
        Err(_) => refused(
            Error::InvalidArgument,
            format!("log_module_register: \"{name}\" is not a valid module name"),
        ),
    }
}

/// Whether a line at `level` (a `HyphaLogLevel` value) reaches at least one target. An unknown
/// module and an unknown level read as disabled: `log_write` is the call that refuses such a
/// line and counts it. Lock-free, and it allocates nothing: it runs before every log line.
pub(crate) fn log_enabled(module: u32, level: u32) -> bool {
    Level::from_raw(level).is_some_and(|level| hypha_log::enabled(ModuleId(module), level))
}

/// Write one line at `level`, a `HyphaLogLevel` value. The text need not be UTF-8; a message
/// above 16 KiB is cut. An unknown `level` is `InvalidArgument`. Every other line is `Ok`, also
/// one that no target takes (an unknown module, the level off). A refused line is counted.
pub(crate) fn log_write(module: u32, level: u32, text: &[u8]) -> Status {
    let Some(level) = Level::from_raw(level) else {
        hypha_log::count_rejected_line();
        return Status::refused(Error::InvalidArgument, "log_write: the level is unknown");
    };
    hypha_log::write(ModuleId(module), level, text);
    Status::ok()
}

#[cfg(test)]
mod tests {
    use super::{Error, log_enabled, log_module_register, log_write};
    use crate::value_types::HyphaLogLevel;
    use hypha_log::health;

    const OK: i32 = 0;
    const INVALID: i32 = Error::InvalidArgument as i32;
    const INFO: u32 = HyphaLogLevel::Info as u32;

    fn register(name: &str) -> u32 {
        let registered = log_module_register(name.as_bytes());
        assert_eq!(registered.status.code, OK, "{}", registered.status.reason);
        registered.id
    }

    #[test]
    fn register_refuses_invalid_names_and_bytes_that_are_not_utf8() {
        for name in [&b""[..], b"bad name", b"bad-name", "\u{e9}".as_bytes(), b"\xff\xfe"] {
            let registered = log_module_register(name);
            assert_eq!(registered.status.code, INVALID, "name {name:?}");
            assert!(!registered.status.reason.is_empty(), "name {name:?}");
            assert_eq!(registered.id, 0, "a refusal gives no module");
        }
    }

    #[test]
    fn enabled_follows_the_default_level_and_is_false_for_what_is_unknown() {
        let module = register("log_adapter/level");
        assert!(log_enabled(module, INFO));
        assert!(log_enabled(module, HyphaLogLevel::Debug as u32));
        assert!(!log_enabled(module, HyphaLogLevel::Trace as u32));
        assert!(!log_enabled(module, HyphaLogLevel::Off as u32));
        assert!(!log_enabled(u32::MAX, INFO), "an unknown module reads as disabled");
        assert!(!log_enabled(module, 99), "an unknown level reads as disabled");
    }

    #[test]
    fn write_counts_lines_written_whatever_their_bytes() {
        let module = register("log_adapter/write");
        let before = health().lines_written;
        assert_eq!(log_write(module, INFO, b"hello\n").code, OK);
        assert_eq!(log_write(module, INFO, b"\xff\xfe").code, OK);
        assert_eq!(health().lines_written.saturating_sub(before), 2);
    }

    #[test]
    fn write_counts_rejected_lines_and_refuses_an_unknown_level() {
        let module = register("log_adapter/reject");
        let before = health().rejected_lines;
        let rejected = || health().rejected_lines.saturating_sub(before);
        assert_eq!(log_write(u32::MAX, INFO, b"x").code, OK);
        assert_eq!(rejected(), 1, "unknown module");
        let refused = log_write(module, 99, b"x");
        assert_eq!(refused.code, INVALID);
        assert!(refused.reason.contains("log_write"), "{}", refused.reason);
        assert_eq!(rejected(), 2, "invalid level");
        assert_eq!(log_write(module, HyphaLogLevel::Off as u32, b"x").code, OK);
        assert_eq!(rejected(), 3, "level off");
        assert_eq!(log_write(module, INFO, b"").code, OK, "an empty line is a line");
        assert_eq!(rejected(), 3);
    }

    /// Runs in its own process under nextest: the module table is process-wide.
    #[test]
    fn module_register_past_256_is_refused_with_a_reason() {
        let mut registered = log_module_register(b"adapter_fill_start");
        let mut name = String::new();
        for index in 0..300_u32 {
            name = format!("adapter_fill_{index}");
            registered = log_module_register(name.as_bytes());
            if registered.status.code != OK {
                break;
            }
        }
        assert_eq!(registered.status.code, Error::ResourceLimit as i32, "past the limit");
        assert_eq!(registered.id, 0, "a refusal gives no module");
        assert!(registered.status.reason.contains("256 modules"), "{}", registered.status.reason);
        assert!(registered.status.reason.contains(&name), "{}", registered.status.reason);
        assert_eq!(register("adapter_fill_0"), register("adapter_fill_0"), "a known name resolves");
        assert_eq!(log_module_register(b"bad name").status.code, INVALID);
    }
}
