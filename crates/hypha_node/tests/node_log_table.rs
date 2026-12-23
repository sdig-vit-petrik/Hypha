//! The `[log]` table of a parameter file at node creation: what refuses the node after the file
//! loaded. The log engine is process-wide, so each test needs a process of its own (nextest).
//! A table that fails to load is tested in `config_framework_values.rs`.
#![cfg(test)]

use hypha_node::safe::{self, Error};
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
