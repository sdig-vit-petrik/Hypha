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
