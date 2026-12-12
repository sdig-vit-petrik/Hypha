//! A C++ node and a Rust node end with the same exit code for the same failure (#703).
//! The C++ node `run_node_exit_code_node` is built by `CMake` into `build/`; the Rust side is
//! `hypha_sdk::lifecycle::end`, which a Rust application calls.
#![cfg(test)]

use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::Duration;

use hypha_sdk::lifecycle::{Failure, Outcome, Phase, RunError, end};

const NODE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../build/crates/hypha-cxx/run_node_exit_code_node");
const WAIT_LIMIT: Duration = Duration::from_secs(30);

/// Kills the node if the test panics before it has been waited for.
struct Node(Child);

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The exit code of the C++ node run on `parameters` (a file that is not written when `None`).
fn cpp_exit_code(case: &str, parameters: Option<&str>) -> i32 {
    let path = std::env::temp_dir().join(format!("exit_class_{case}_{}.toml", std::process::id()));
    let _ = std::fs::remove_file(&path);
    if let Some(text) = parameters {
        std::fs::write(&path, text).expect("write the parameter file");
    }
    assert!(
        PathBuf::from(NODE).is_file(),
        "the C++ node is not built at {NODE}; run: cmake --build build --target run_node_exit_code_node"
    );
    let mut node = Node(Command::new(NODE).arg(&path).spawn().expect("start the C++ node"));
    let mut exit = None;
    hypha_testkit::wait_until(WAIT_LIMIT, || {
        exit = node.0.try_wait().expect("poll the C++ node");
        exit.is_some()
    });
    let _ = std::fs::remove_file(&path);
    exit.expect("the C++ node ends").code().expect("the C++ node exits, it is not killed")
}

/// The code a Rust node exits with, where `end` says it exits.
fn rust_exit_code(phase: Phase, failure: Failure, status: Result<(), RunError>) -> i32 {
    match end(phase, failure, status, "") {
        Outcome::Exit(exit) => exit.code(),
        Outcome::Restart => panic!("{failure:?} in {phase:?} restarts"),
    }
}

#[test]
fn a_cpp_node_and_a_rust_node_exit_alike_for_the_same_failure() {
    // Each row: the case, the parameter file, and what ended it, for `end`.
    let stop = "[k8]\nending = \"stop\"\n";
    let rows = [
        // A parameter file that does not exist: refused while the configuration loads.
        ("missing", None, Phase::ConfigurationLoading, Failure::ConfigError, Ok(())),
        // A key nobody reads: an error escapes the configuration check.
        (
            "unread",
            Some("[k8]\nending = \"stop\"\ntypo_key = 1\n"),
            Phase::ConfigurationCheck,
            Failure::Exception,
            Ok(()),
        ),
        // A timer callback that throws: the run ends failed.
        (
            "throw",
            Some("[k8]\nending = \"throw\"\n"),
            Phase::Run,
            Failure::RunEnded,
            Err(RunError::ApplicationFailed),
        ),
        // A stop from a timer callback.
        ("clean", Some(stop), Phase::Run, Failure::RunEnded, Ok(())),
    ];
    for (case, parameters, phase, failure, status) in rows {
        let rust = rust_exit_code(phase, failure, status);
        assert_eq!(cpp_exit_code(case, parameters), rust, "case {case}");
    }
}
