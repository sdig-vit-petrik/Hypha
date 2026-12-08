//! A logger for the tests: it keeps every line, so a test can look for the diagnostic it
//! expects. The log macros evaluate their arguments only while a logger takes the line.
//! The unit tests and, through `tests/support`, the integration tests share this file.

use std::sync::{Mutex, MutexGuard, Once};

use log::{Level, LevelFilter, Log, Metadata, Record};

struct Capture;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The lines so far. A test that panicked while it held them has failed already, and
/// nextest runs no other test in its process, so a poisoned lock is a failure too.
#[expect(clippy::expect_used, reason = "a poisoned capture belongs to a failed test")]
fn lines() -> MutexGuard<'static, Vec<String>> {
    LINES.lock().expect("the captured lines")
}

impl Log for Capture {
    fn log(&self, record: &Record<'_>) {
        lines().push(format!("{} {}", record.level(), record.args()));
    }

    // COVERAGE: the log macros check the global level and call only `log`; the trait asks
    // for `enabled` and `flush` all the same.
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }

    fn flush(&self) {}
}

/// Take every line from here on, at every level. One logger serves the process: a test
/// binary that needs another one cannot use this.
pub(crate) fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = log::set_logger(&Capture);
        log::set_max_level(LevelFilter::Trace);
    });
}

/// True when a line of `level` that holds `needle` was logged. A test names its lines by
/// something only it logs, such as its own directory or topic.
pub(crate) fn logged(level: Level, needle: &str) -> bool {
    logged_count(level, needle) > 0
}

/// How many lines of `level` hold `needle`.
pub(crate) fn logged_count(level: Level, needle: &str) -> usize {
    let prefix = level.to_string();
    lines().iter().filter(|line| line.starts_with(&prefix) && line.contains(needle)).count()
}
