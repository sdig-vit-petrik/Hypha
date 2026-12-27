//! The `[log]` table of a parameter file at node creation: what refuses the node after the file
//! loaded, and what the report tick of a node writes to its sink. The log engine is process-wide,
//! so each test needs a process of its own (nextest).
//! A table that fails to load is tested in `config_framework_values.rs`.
#![cfg(test)]

use hypha_node::safe::{self, Error, SetLevel, StateLevel};
use hypha_node::timeline::HostOnly;
use hypha_testkit::{TempDir, unique_name};

/// Write `text` as the parameter file `name` and return its path.
fn write(directory: &TempDir, name: &str, text: &str) -> String {
    directory.write(name, text).to_str().expect("a UTF-8 path").to_owned()
}

fn sink_table(path: &str) -> String {
    format!("[log]\nconsole = false\n[log.sink.main]\npath = \"{path}\"\nlevel = \"info\"\n")
}

#[test]
fn a_log_sink_that_cannot_be_opened_refuses_the_node_with_an_invalid_argument() {
    let files = TempDir::new("log_sink_unopened");
    // The table is valid, so the file loads; the sink's path names a directory.
    std::fs::create_dir(files.path().join("occupied")).expect("a directory");
    let parameters = write(&files, "p.toml", &sink_table("occupied"));
    let refused =
        safe::node_create(&HostOnly, &unique_name("log_sink"), Some(&parameters), None).map(drop);
    assert_eq!(refused, Err(Error::InvalidArgument));
}

#[test]
fn a_log_table_that_differs_from_the_process_one_refuses_the_node_with_an_invalid_state() {
    let files = TempDir::new("log_table_differs");
    let first = write(&files, "a.toml", &sink_table("a.log"));
    let second = write(&files, "b.toml", &sink_table("b.log"));
    let node = safe::node_create(&HostOnly, &unique_name("log_first"), Some(&first), None)
        .expect("a node");
    let refused =
        safe::node_create(&HostOnly, &unique_name("log_second"), Some(&second), None).map(drop);
    safe::node_destroy(&node);
    assert_eq!(refused, Err(Error::InvalidState));
}

#[test]
fn the_report_tick_logs_a_state_and_a_check_once_per_change() {
    let files = TempDir::new("log_tick");
    let parameters = write(&files, "p.toml", &sink_table("tick.log"));
    let node = safe::node_create(&HostOnly, &unique_name("log_tick"), Some(&parameters), None)
        .expect("a node");
    let declaration = safe::CheckDeclaration {
        name: "gnss/fix".to_owned(),
        description: "receiver holds a fix".to_owned(),
        freshness: safe::Freshness::Holds,
        cycle: String::new(),
    };
    let check = safe::node_check_declare(&node, declaration).expect("a check");
    // Two ticks after each change: the second has nothing new to say.
    let state = |level, reason: &str| {
        safe::node_set_state(&node, level, reason).expect("a node without a cycle");
        safe::node_checks_tick(&node);
        safe::node_checks_tick(&node);
    };
    state(StateLevel::Waiting, "a start is WAITING, with a check that is not set");
    state(StateLevel::Ready, "");
    safe::node_check_set(&node, check, SetLevel::Error, "no fix").expect("set");
    state(StateLevel::Degraded, "3 satellites");
    state(StateLevel::Degraded, "a new reason of the same state");
    state(StateLevel::Waiting, "no fix yet");
    safe::node_destroy(&node);

    let text = std::fs::read_to_string(files.path().join("tick.log")).expect("the sink");
    let said: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once("hypha: ").map(|(_, said)| said))
        .filter(|said| said.starts_with("the node is ") || said.starts_with("check "))
        .collect();
    let expected = [
        "the node is READY",
        "the node is DEGRADED: 3 satellites",
        "check 'gnss/fix': ERROR no fix",
        "the node is WAITING: no fix yet",
    ];
    assert_eq!(said, expected, "{text}");
}
