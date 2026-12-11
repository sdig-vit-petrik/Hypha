//! The exit code of the `hypha_ros_bridge` process: the classes of a node (#703). A supervisor
//! restarts on 70 and never on 78.

use std::process::Command;

fn exit_code(args: &[&str]) -> Option<i32> {
    // A binary that does not start gives no code, which no test expects.
    Command::new(env!("CARGO_BIN_EXE_hypha_ros_bridge")).args(args).output().ok()?.status.code()
}

#[test]
fn a_clean_end_exits_0() {
    assert_eq!(exit_code(&["--help"]), Some(0));
}

#[test]
fn a_malformed_command_line_exits_2() {
    assert_eq!(exit_code(&["--no-such-flag"]), Some(2));
    assert_eq!(exit_code(&["--master-uri"]), Some(2));
}

#[test]
fn a_refused_value_exits_78_so_it_is_not_restarted() {
    assert_eq!(exit_code(&["--node-name", ""]), Some(78));
    assert_eq!(exit_code(&["--master-uri", ""]), Some(78));
}
