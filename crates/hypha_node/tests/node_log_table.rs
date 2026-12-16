//! The `[log]` table of a parameter file at node creation: what refuses the node after the file
//! loaded, and what the table makes of the sink. The log engine is process-wide, so each test needs a process of its own (nextest).
//! A table that fails to load is tested in `config_framework_values.rs`.
#![cfg(test)]

use std::sync::Arc;

use hypha_node::safe::{self, Error, HyphaNode};
use hypha_node::timeline::HostOnly;
use hypha_testkit::unique_name;

/// A parameter file holding `text`, in a directory of its own that the test removes.
struct ParameterFile {
    directory: std::path::PathBuf,
}

impl ParameterFile {
    fn new(label: &str) -> Self {
        let directory = std::env::temp_dir().join(unique_name(label));
        std::fs::create_dir_all(&directory).expect("the fixture directory");
        Self { directory }
    }

    /// Write `text` as `name` and return its path.
    fn write(&self, name: &str, text: &str) -> String {
        let path = self.directory.join(name);
        std::fs::write(&path, text).expect("the parameter file");
        path.to_str().expect("a UTF-8 path").to_owned()
    }
}

impl Drop for ParameterFile {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.directory).unwrap_or_default();
    }
}

/// A node of `name` on host time from the file at `parameters`.
fn create(name: &str, parameters: &str) -> Result<Arc<HyphaNode>, Error> {
    safe::node_create(&HostOnly, &unique_name(name), Some(parameters), None)
}

fn sink_table(path: &str) -> String {
    format!("[log]\nconsole = false\n[log.sink.main]\npath = \"{path}\"\nlevel = \"info\"\n")
}

#[test]
fn a_log_sink_that_cannot_be_opened_refuses_the_node_with_an_invalid_argument() {
    let files = ParameterFile::new("log_sink_unopened");
    // The table is valid, so the file loads; the sink's path names a directory.
    std::fs::create_dir(files.directory.join("occupied")).expect("a directory");
    let parameters = files.write("p.toml", &sink_table("occupied"));
    let refused =
        safe::node_create(&HostOnly, &unique_name("log_sink"), Some(&parameters), None).map(drop);
    assert_eq!(refused, Err(Error::InvalidArgument));
}

#[test]
fn a_log_table_that_differs_from_the_process_one_refuses_the_node_with_an_invalid_state() {
    let files = ParameterFile::new("log_table_differs");
    let first = files.write("a.toml", &sink_table("a.log"));
    let second = files.write("b.toml", &sink_table("b.log"));
    let node = safe::node_create(&HostOnly, &unique_name("log_first"), Some(&first), None)
        .expect("a node");
    let refused =
        safe::node_create(&HostOnly, &unique_name("log_second"), Some(&second), None).map(drop);
    safe::node_destroy(&node);
    assert_eq!(refused, Err(Error::InvalidState));
}

#[test]
fn a_file_without_a_log_table_keeps_the_configuration() {
    let files = ParameterFile::new("log_absent");
    let with_log = files.write("a.toml", &sink_table("kept.log"));
    let without_log = files.write("b.toml", "gain = 1.0\n");
    let first = create("log_first", &with_log).expect("a node");
    let second = create("log_second", &without_log).expect("a node");
    log::warn!(target: "hypha", "kept marker");
    safe::node_destroy(&second);
    safe::node_destroy(&first);
    let text = std::fs::read_to_string(files.directory.join("kept.log")).expect("the sink file");
    assert!(text.contains("kept marker"), "sink file: {text}");
}

#[test]
fn a_failed_node_creation_leaves_the_configuration_unchanged() {
    let files = ParameterFile::new("log_failed");
    let failing = files.write("p.toml", &format!("node.name = 5\n{}", sink_table("never.log")));
    assert_eq!(create("log_failed", &failing).map(drop), Err(Error::InvalidArgument));
    // The configuration did not change: a different table is still accepted.
    let other = files.write("o.toml", &sink_table("other.log"));
    let node = create("log_other", &other).expect("a node");
    safe::node_destroy(&node);
}

/// The line a node on simulated time writes once per process.
const SIM_TIME_WARNING: &str =
    "simulated time is on (HYPHA_USE_SIM_TIME): this node follows /clock";

#[test]
fn a_sim_time_node_writes_the_warning_once_after_the_log_table() {
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
    let files = ParameterFile::new("log_sim_warning");
    let file = files.write("p.toml", &sink_table("out.log"));
    let on_replay = |name: &str| {
        safe::node_create(hypha_replay::source(), &unique_name(name), Some(&file), None)
            .expect("a node")
    };
    let (first, second) = (on_replay("sim_first"), on_replay("sim_second"));
    safe::node_destroy(&second);
    safe::node_destroy(&first);
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    let text = std::fs::read_to_string(files.directory.join("out.log")).unwrap_or_default();
    let warnings: Vec<&str> = text.lines().filter(|line| line.contains(SIM_TIME_WARNING)).collect();
    assert_eq!(warnings.len(), 1, "sink file: {text}");
    let expected_tail = format!("[WARN] [hypha] {SIM_TIME_WARNING}");
    assert!(warnings.iter().all(|line| line.ends_with(&expected_tail)), "lines: {warnings:?}");
}

#[test]
fn a_log_path_expands_its_environment_references() {
    let files = ParameterFile::new("log_env");
    let variable = "HYPHA_TEST_LOG_DIR_K2";
    hypha_testkit::set_env(variable, files.directory.to_str().expect("a UTF-8 path"));
    let file = files.write("p.toml", &sink_table("${HYPHA_TEST_LOG_DIR_K2}/n.log"));
    let node = create("log_env", &file);
    hypha_testkit::remove_env(variable);
    let node = node.expect("a node");
    log::warn!(target: "hypha", "expanded marker");
    let text = std::fs::read_to_string(files.directory.join("n.log")).unwrap_or_default();
    assert!(text.contains("expanded marker"), "sink file: {text}");
    let literal = files.directory.join("${HYPHA_TEST_LOG_DIR_K2}");
    assert!(!literal.exists(), "a directory named after the reference was created");
    safe::node_destroy(&node);
}

#[test]
fn a_log_path_with_an_empty_variable_stops_node_creation() {
    let files = ParameterFile::new("log_env_empty");
    hypha_testkit::set_env("HYPHA_TEST_LOG_EMPTY_K2", "");
    let file = files.write("p.toml", &sink_table("${HYPHA_TEST_LOG_EMPTY_K2}/n.log"));
    let refused = create("log_env_empty", &file).map(drop);
    hypha_testkit::remove_env("HYPHA_TEST_LOG_EMPTY_K2");
    assert_eq!(refused, Err(Error::InvalidArgument));
    let opened = std::fs::read_dir(&files.directory).map_or(0, Iterator::count);
    assert_eq!(opened, 1, "only the parameter file exists in {}", files.directory.display());
}

#[test]
fn a_log_sink_path_in_an_included_file_resolves_against_that_file() {
    let files = ParameterFile::new("log_sink_include");
    std::fs::create_dir_all(files.directory.join("logs")).expect("the include directory");
    files.write("logs/a.toml", &sink_table("out.log"));
    let root = files.write("p.toml", "include = [\"logs/a.toml\"]\n");
    let node = create("log_include", &root).expect("a node");
    log::warn!(target: "hypha", "include marker");
    let text = std::fs::read_to_string(files.directory.join("logs/out.log")).unwrap_or_default();
    assert!(text.contains("include marker"), "sink file: {text}");
    assert!(!files.directory.join("out.log").exists(), "the sink opened beside the root file");
    safe::node_destroy(&node);
}

#[test]
fn an_override_writes_one_debug_line() {
    let files = ParameterFile::new("log_override");
    let base = files.write("base.toml", "rate_hz = 50\n");
    let table = "[log]\nconsole = false\n[log.sink.main]\npath = \"out.log\"\nlevel = \"debug\"\n";
    let root = files.write("p.toml", &format!("include = [\"base.toml\"]\nrate_hz = 20\n{table}"));
    let node = create("log_override", &root).expect("a node");
    safe::node_destroy(&node);
    let sink = std::fs::read_to_string(files.directory.join("out.log")).unwrap_or_default();
    let expected = format!("[DEBUG] [hypha] hypha: rate_hz from {root} overrides {base}");
    let matching = sink.lines().filter(|line| line.ends_with(&expected)).count();
    assert_eq!(matching, 1, "sink file: {sink}");
}
