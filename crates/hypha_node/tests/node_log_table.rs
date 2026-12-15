//! The `[log]` table of a parameter file at node creation: what refuses the node after the file
//! loaded. The log engine is process-wide, so each test needs a process of its own (nextest).
//! A table that fails to load is tested in `config_framework_values.rs`.
#![cfg(test)]

use hypha_node::safe::{self, Error};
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
