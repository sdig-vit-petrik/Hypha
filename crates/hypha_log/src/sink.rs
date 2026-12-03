//! The log sink: where the lines of a library built without the engine go.
//!
//! A library that holds no engine installs [`install_sink`] as the logger of the `log`
//! crate. Each record then goes to the sink that [`set_sink`] registered: one function,
//! set once per process, for example the engine of another library. Until a sink is set,
//! a line at `warn` or above is written to standard error and the others are dropped.
//! The sink keeps no lock and creates no thread.

use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Level, LogError};

/// What receives each line: its level, the target of its `log` record, and its text.
pub type Sink = Box<dyn Fn(Level, &str, &str) + Send + Sync>;

/// The sink of the process and the lowest level it takes.
static SINK: OnceLock<(Sink, Level)> = OnceLock::new();

/// Makes [`install_sink`] run its body once per process.
static INSTALLED: OnceLock<()> = OnceLock::new();

/// Lines that reached neither a sink nor standard error. Wraps.
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// The logger that the `log` crate calls. It keeps no state.
struct Forwarder;

static FORWARDER: Forwarder = Forwarder;

/// Give every later line at `threshold` or above to `sink`. One process has one sink.
///
/// # Errors
/// `InvalidState` when a sink is already set; the first one stays.
pub fn set_sink(sink: Sink, threshold: Level) -> Result<(), LogError> {
    SINK.set((sink, threshold))
        .map_err(|_| LogError::InvalidState("the process already has a log sink".to_owned()))
}

/// Lines at `warn` or above that standard error refused while no sink was set. Wraps.
#[must_use]
pub fn dropped_lines() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

/// The lowest level that goes anywhere: the sink's, or `warn` while none is set.
fn threshold() -> Level {
    SINK.get().map_or(Level::Warn, |(_, threshold)| *threshold)
}

impl log::Log for Forwarder {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        Level::from_log(metadata.level()) >= threshold()
    }

    fn log(&self, record: &log::Record<'_>) {
        let level = Level::from_log(record.level());
        if level < threshold() {
            return;
        }
        let text = record.args().to_string();
        if let Some((sink, _)) = SINK.get() {
            sink(level, record.target(), &text);
        } else if writeln!(
            std::io::stderr().lock(),
            "[{}] [{}] {text}",
            level.label(),
            record.target()
        )
        .is_err()
        {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) {}
}

/// Route the `log` crate to the sink. Later calls do nothing, and a logger that another
/// crate installed first stays.
pub fn install_sink() {
    INSTALLED.get_or_init(|| {
        if log::set_logger(&FORWARDER).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use log::Log as _;

    use super::*;

    fn record(level: log::Level, forwarder: &Forwarder) {
        forwarder.log(
            &log::Record::builder()
                .level(level)
                .target("hypha/test")
                .args(format_args!("a line"))
                .build(),
        );
    }

    fn enabled(level: log::Level) -> bool {
        FORWARDER.enabled(&log::Metadata::builder().level(level).target("hypha/test").build())
    }

    /// One process has one sink, so one test holds every case: the threshold before a
    /// sink, the one sink, and which lines reach it.
    #[test]
    fn the_one_sink_receives_the_lines_at_its_threshold_and_above() {
        assert!(enabled(log::Level::Warn), "without a sink, warn and above are written");
        assert!(!enabled(log::Level::Info), "without a sink, info and below are dropped");

        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&lines);
        let sink: Sink = Box::new(move |level, target, text| {
            if let Ok(mut lines) = seen.lock() {
                lines.push((level, target.to_owned(), text.to_owned()));
            }
        });
        assert_eq!(set_sink(sink, Level::Info), Ok(()));
        let second = set_sink(Box::new(|_, _, _| {}), Level::Trace);
        assert!(matches!(second, Err(LogError::InvalidState(_))), "the first sink stays");

        assert!(enabled(log::Level::Info));
        assert!(!enabled(log::Level::Debug));
        record(log::Level::Debug, &FORWARDER);
        record(log::Level::Info, &FORWARDER);
        record(log::Level::Error, &FORWARDER);
        let lines = lines.lock().map(|lines| lines.clone()).unwrap_or_default();
        assert_eq!(
            lines,
            [
                (Level::Info, "hypha/test".to_owned(), "a line".to_owned()),
                (Level::Error, "hypha/test".to_owned(), "a line".to_owned()),
            ]
        );
        assert_eq!(dropped_lines(), 0);
    }
}
