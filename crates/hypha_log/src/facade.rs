//! The `log` crate facade: passes each record to the engine.

use std::borrow::Cow;
use std::sync::OnceLock;

use crate::config::valid_module_name;
use crate::{Level, enabled, module_or_default, report};

/// The logger that the `log` crate calls. It keeps no state.
struct Facade;

static FACADE: Facade = Facade;

/// Makes [`install`] run its body once per process.
static INSTALLED: OnceLock<()> = OnceLock::new();

fn level_of(level: log::Level) -> Level {
    match level {
        log::Level::Error => Level::Error,
        log::Level::Warn => Level::Warn,
        log::Level::Info => Level::Info,
        log::Level::Debug => Level::Debug,
        log::Level::Trace => Level::Trace,
    }
}

/// The engine module name for a `log` target: the name itself when the engine accepts
/// it, otherwise its leading identifier path with `::` as `/`, at most 64 bytes
/// (`iceoryx2::service` stays `iceoryx2/service`).
fn module_name(target: &str) -> Cow<'_, str> {
    if valid_module_name(target) {
        return Cow::Borrowed(target);
    }
    let mut chars = target.chars().peekable();
    while chars.next_if(|c| !c.is_ascii_alphanumeric()).is_some() {}
    let mut name = String::new();
    while let Some(c) = chars.next() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '/' {
            name.push(c);
        } else if c == ':' && chars.next_if_eq(&':').is_some() {
            name.push('/');
        } else {
            break;
        }
        if name.len() >= 64 {
            name.truncate(64);
            break;
        }
    }
    Cow::Owned(if name.is_empty() { "default".to_owned() } else { name })
}

/// Whether a record of `module` passes the facade. Hypha and iceoryx2 records always
/// pass; any other crate's at `warn` or above, or when the `[log]` table names its module.
fn admitted(module: &str, level: Level) -> bool {
    module.starts_with("hypha")
        || module.starts_with("iceoryx2")
        || level >= Level::Warn
        || crate::engine::engine().sets_module(module)
}

impl log::Log for Facade {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        let module_name = module_name(metadata.target());
        let level = level_of(metadata.level());
        if !admitted(&module_name, level) {
            return false;
        }
        let Ok(module) = module_or_default(&module_name) else {
            // COVERAGE: `module_name` returns only valid names (1 to 64 bytes of name
            // characters, or `default`), and `module_or_default` fails only for an invalid one.
            return false;
        };
        enabled(module, level)
    }

    fn log(&self, record: &log::Record<'_>) {
        let module_name = module_name(record.target());
        let level = level_of(record.level());
        if admitted(&module_name, level) {
            report(&module_name, level, *record.args());
        }
    }

    fn flush(&self) {}
}

/// Route the `log` crate to the engine. Later calls do nothing. If another logger was
/// installed first, that is reported once as a warning.
pub fn install() {
    INSTALLED.get_or_init(|| {
        if log::set_logger(&FACADE).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        } else if !std::ptr::addr_eq(log::logger(), std::ptr::from_ref::<dyn log::Log>(&FACADE)) {
            report(
                "hypha",
                Level::Warn,
                format_args!("hypha: another logger owns the log crate, so hypha lines use it"),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use log::Log as _;

    use super::{FACADE, admitted, module_name};
    use crate::{Level, config::valid_module_name};

    #[test]
    fn a_log_target_becomes_an_engine_module_name() {
        let long = "a".repeat(70);
        let rows = [
            ("hypha/transport", "hypha/transport"),
            ("iceoryx2::service", "iceoryx2/service"),
            ("::leading", "leading"),
            ("tokio::task::spawn", "tokio/task/spawn"),
            // The first character that is no name character ends the name.
            ("with-dash", "with"),
            ("one:colon", "one"),
            ("end::", "end/"),
            ("a b::c", "a"),
            // No name character at all gives the default module.
            ("", "default"),
            ("---", "default"),
            (":::", "default"),
            // A name is cut at 64 bytes.
            (long.as_str(), long.get(..64).unwrap_or_default()),
        ];
        for (target, name) in rows {
            let found = module_name(target);
            assert_eq!(found, name, "target {target:?}");
            assert!(valid_module_name(&found), "{found:?} is a valid module name");
        }
    }

    #[test]
    fn a_third_party_record_passes_at_warn_or_above_and_a_hypha_record_always() {
        assert!(admitted("hypha/node", Level::Trace));
        assert!(admitted("iceoryx2/service", Level::Trace));
        assert!(admitted("tokio/task", Level::Warn));
        assert!(admitted("tokio/task", Level::Error));
        assert!(!admitted("tokio/task", Level::Info));
        assert!(!admitted("tokio/task", Level::Trace));
    }

    #[test]
    fn a_caller_that_asks_first_is_told_no_for_a_record_the_facade_drops() {
        let asks = |target, level| log::Metadata::builder().target(target).level(level).build();
        assert!(!FACADE.enabled(&asks("tokio::task", log::Level::Info)), "third party, info");
        assert!(FACADE.enabled(&asks("tokio::task", log::Level::Warn)), "third party, warn");
        assert!(FACADE.enabled(&asks("hypha/node", log::Level::Debug)), "hypha, debug");
    }
}
