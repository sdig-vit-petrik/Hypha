//! Records of the `log` crate reach the engine, and the module level decides.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod support;

use hypha_log::{commit, install, prepare};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::{TestResult, in_own_process, log_table, parameter_file, temp_dir};

/// Commit a file sink at trace, with `extra` appended to the `[log]` table, and install
/// the facade.
fn commit_file_sink(dir: &Path, extra: &str) -> TestResult {
    let source = format!(
        "[log]\nlevel = \"debug\"\nconsole = false\n\
         [log.sink.a]\npath = \"out.log\"\nlevel = \"trace\"\n{extra}"
    );
    let prepared = prepare(&log_table(&source)?, &parameter_file(dir))
        .map_err(|error| format!("{error:?}"))?;
    commit(prepared).expect("commit");
    install();
    Ok(())
}

#[test]
fn a_log_record_reaches_a_sink_only_at_the_module_level() -> TestResult {
    in_own_process(
        "a_log_record_reaches_a_sink_only_at_the_module_level",
        a_log_record_reaches_a_sink_only_at_the_module_level_body,
    )
}

fn a_log_record_reaches_a_sink_only_at_the_module_level_body() -> TestResult {
    let dir = temp_dir("log_facade")?;
    commit_file_sink(&dir, "")?;
    install();

    log::warn!(target: "hypha/test_facade", "facade warning");
    log::trace!(target: "hypha/test_facade", "facade trace below the module level");
    log::warn!(target: "other_crate::service", "origin with a module path");

    let content = std::fs::read_to_string(dir.join("out.log"))?;
    assert!(
        content.contains("[WARN] [hypha/test_facade] facade warning\n"),
        "warning missing from sink: {content}"
    );
    assert!(!content.contains("facade trace"), "trace passed the module level: {content}");
    assert!(
        content.contains("[WARN] [other_crate/service] origin with a module path\n"),
        "module path was not mapped to an engine name: {content}"
    );
    // A caller that asks first gets the same answer the record gets (#193).
    let asks = |level| log::Metadata::builder().level(level).target("hypha/test_facade").build();
    assert!(log::logger().enabled(&asks(log::Level::Warn)));
    assert!(!log::logger().enabled(&asks(log::Level::Trace)));
    log::logger().flush();
    Ok(())
}

#[test]
fn a_third_party_debug_record_is_dropped_by_default() -> TestResult {
    in_own_process(
        "a_third_party_debug_record_is_dropped_by_default",
        a_third_party_debug_record_is_dropped_by_default_body,
    )
}

fn a_third_party_debug_record_is_dropped_by_default_body() -> TestResult {
    let dir = temp_dir("log_facade_third_party_debug")?;
    commit_file_sink(&dir, "")?;

    log::debug!(target: "hypha/control", "control line");
    log::debug!(target: "tungstenite::protocol", "third party debug");

    let content = std::fs::read_to_string(dir.join("out.log"))?;
    assert!(content.contains("control line"), "control line missing: {content}");
    assert!(!content.contains("third party debug"), "third-party debug passed: {content}");
    Ok(())
}

#[test]
fn a_third_party_warning_is_kept() -> TestResult {
    in_own_process("a_third_party_warning_is_kept", a_third_party_warning_is_kept_body)
}

fn a_third_party_warning_is_kept_body() -> TestResult {
    let dir = temp_dir("log_facade_third_party_warning")?;
    commit_file_sink(&dir, "")?;

    log::warn!(target: "tungstenite::protocol", "third party warning");

    let content = std::fs::read_to_string(dir.join("out.log"))?;
    assert!(
        content.contains("[WARN] [tungstenite/protocol] third party warning\n"),
        "third-party warning missing: {content}"
    );
    Ok(())
}

#[test]
fn a_configured_third_party_module_keeps_its_level() -> TestResult {
    in_own_process(
        "a_configured_third_party_module_keeps_its_level",
        a_configured_third_party_module_keeps_its_level_body,
    )
}

fn a_configured_third_party_module_keeps_its_level_body() -> TestResult {
    let dir = temp_dir("log_facade_configured_third_party")?;
    commit_file_sink(&dir, "[log.module.\"tungstenite/protocol\"]\nlevel = \"debug\"\n")?;

    log::debug!(target: "tungstenite::protocol", "configured third party debug");

    let content = std::fs::read_to_string(dir.join("out.log"))?;
    assert!(
        content.contains("[DEBUG] [tungstenite/protocol] configured third party debug\n"),
        "configured third-party debug missing: {content}"
    );
    Ok(())
}

#[test]
fn a_hypha_debug_record_is_kept() -> TestResult {
    in_own_process("a_hypha_debug_record_is_kept", a_hypha_debug_record_is_kept_body)
}

fn a_hypha_debug_record_is_kept_body() -> TestResult {
    let dir = temp_dir("log_facade_hypha_debug")?;
    commit_file_sink(&dir, "")?;

    log::debug!(target: "hypha/transport", "hypha debug");

    let content = std::fs::read_to_string(dir.join("out.log"))?;
    assert!(
        content.contains("[DEBUG] [hypha/transport] hypha debug\n"),
        "hypha debug missing: {content}"
    );
    Ok(())
}

/// A logger that a process installs before hypha and that counts its records.
struct OtherLogger {
    records: AtomicUsize,
}

impl log::Log for OtherLogger {
    fn enabled(&self, _metadata: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, _record: &log::Record<'_>) {
        self.records.fetch_add(1, Ordering::SeqCst);
    }

    fn flush(&self) {}
}

static OTHER: OtherLogger = OtherLogger { records: AtomicUsize::new(0) };

const OTHER_LOGGER_CHILD: &str = "HYPHA_LOG_FACADE_OTHER_LOGGER_CHILD";
const OTHER_LOGGER_TEST: &str =
    "another_logger_that_owns_the_log_crate_is_named_once_on_standard_error";

#[test]
#[cfg_attr(miri, ignore = "the console reopens fd 2 non-blocking, which Miri cannot")]
fn another_logger_that_owns_the_log_crate_is_named_once_on_standard_error() -> TestResult {
    if std::env::var_os(OTHER_LOGGER_CHILD).is_some() {
        log::set_logger(&OTHER).map_err(|error| format!("{error}"))?;
        log::set_max_level(log::LevelFilter::Trace);
        install();
        install();
        log::warn!(target: "hypha/other_logger", "a record for the logger that owns the crate");
        assert_eq!(OTHER.records.load(Ordering::SeqCst), 1, "hypha lines use the other logger");
        return Ok(());
    }
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", OTHER_LOGGER_TEST, "--nocapture", "--test-threads", "1"])
        .env(OTHER_LOGGER_CHILD, "1")
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "the child failed: {:?}\n{stderr}", output.status);
    let told = stderr.lines().filter(|line| line.contains("another logger owns the log crate"));
    assert_eq!(told.count(), 1, "named once, although `install` ran twice: {stderr}");
    assert!(stderr.contains("[WARN] [hypha] hypha: another logger owns the log crate"), "{stderr}");
    Ok(())
}
