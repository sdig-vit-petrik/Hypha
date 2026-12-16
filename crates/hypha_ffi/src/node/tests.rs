//! The adapters of the node: their refusals and what they hand on to `hypha_node`.
use std::process::Command;

use super::{Node, node_create, node_create_from, node_set_checks, node_state};
use crate::bridge::{NodeCheck, NodeCreated, Status};
use crate::config::{config_create, config_unread_keys, node_config};
use hypha_testkit::unique_name;

/// The node of a created call that must have succeeded.
fn adopted(created: NodeCreated) -> Node {
    assert_eq!(created.status.code, 0, "{}", created.status.reason);
    assert!(!created.node.is_null());
    // SAFETY: the call made this pointer with `Box::into_raw` and nothing else holds it.
    *unsafe { Box::from_raw(created.node) }
}

/// A configuration loaded from a file with `gain = 1`, and the file's path.
fn loaded() -> (Box<crate::config::Config>, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!("{}.toml", unique_name("node_shares")));
    std::fs::write(&path, "gain = 1\n").expect("write the parameter file");
    let created = config_create(path.to_str().expect("a UTF-8 path").as_bytes());
    assert_eq!(created.status.code, 0, "{}", created.status.reason);
    // SAFETY: `config_create` made this pointer with `Box::into_raw` and nothing else holds it.
    (unsafe { Box::from_raw(created.config) }, path)
}

/// The stderr of the ignored test `child` of this binary, run as a process of its own with
/// `variables` set: the log engine and the environment are process-wide.
fn child_stderr(child: &str, variables: &[(&str, &str)]) -> String {
    let output = Command::new(std::env::current_exe().expect("this test binary"))
        .args([child, "--exact", "--ignored", "--nocapture", "--test-threads", "1"])
        .envs(variables.iter().copied())
        .output()
        .expect("run the child process");
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "the child's assertions hold: {stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("1 passed"), "the child test ran: {stdout}");
    stderr
}

/// A node created without a parameter file beside a prepared configuration shares it: the
/// C++ SDK's second `Node` of a process relies on this (#208).
#[test]
fn a_node_without_a_file_shares_the_configuration_loaded_from_one() {
    let (config, path) = loaded();
    let node = adopted(node_create_from(unique_name("node_shares").as_bytes(), &config, b""));
    let unread = config_unread_keys(node_config(&node), b"");
    assert_eq!(unread.status.code, 0);
    assert_eq!(unread.text, "gain", "the node holds the file of the configuration");
    drop(node);
    std::fs::remove_file(&path).unwrap_or_default();
}

/// Every refusal of a node's creation names its cause in one error line.
#[test]
fn a_node_name_that_is_not_text_is_refused_with_its_cause() {
    let stderr = child_stderr("node::tests::a_name_that_is_not_text_child", &[]);
    let named = stderr.contains(
        "hypha: node creation refused: the node name or parameter file is not valid text",
    );
    assert!(named, "{stderr}");
}

#[test]
#[ignore = "the child process of a_node_name_that_is_not_text_is_refused_with_its_cause"]
fn a_name_that_is_not_text_child() {
    let created = node_create(&[0xff, 0xfe], b"");
    assert_eq!(created.status.code, hypha_node::safe::Error::InvalidArgument as i32);
    assert!(created.node.is_null());
}

#[test]
fn a_node_creation_refused_for_a_mismatched_configuration_logs_its_cause() {
    let stderr = child_stderr("node::tests::a_mismatched_configuration_child", &[]);
    let named = stderr
        .contains("hypha: node creation refused: the configuration was loaded from '")
        && stderr.contains(".toml', not '/elsewhere/b.toml'");
    assert!(named, "{stderr}");
}

#[test]
#[ignore = "the child process of a_node_creation_refused_for_a_mismatched_configuration_logs_its_cause"]
fn a_mismatched_configuration_child() {
    let (config, path) = loaded();
    let created = node_create_from(b"mismatch_node", &config, b"/elsewhere/b.toml");
    assert_eq!(created.status.code, hypha_node::safe::Error::InvalidArgument as i32);
    assert!(created.node.is_null());
    std::fs::remove_file(&path).unwrap_or_default();
}

const OWNER: u64 = 7;

fn check(name: &[u8], level: u8, message: &[u8]) -> NodeCheck {
    NodeCheck { name: name.to_vec(), level, message: message.to_vec() }
}

fn new_node(label: &str) -> Node {
    adopted(node_create(unique_name(label).as_bytes(), b""))
}

/// The encoded length of the state of `node`.
fn state_len(node: &Node) -> usize {
    let state = node_state(node);
    assert_eq!(state.status.code, 0, "{}", state.status.reason);
    state.bytes.len()
}

fn refused(status: &Status, error: hypha_node::safe::Error) {
    assert_eq!(status.code, error as i32, "{}", status.reason);
}

#[test]
fn an_accepted_set_reaches_the_state_and_an_empty_one_removes_it() {
    let node = new_node("node_checks_set");
    let bare = state_len(&node);

    let device = check(b"Device", 0, b"connected");
    let silent = check(b"Fix", 3, b"");
    let both = [check(b"Device", 0, b"connected"), silent];
    assert_eq!(node_set_checks(&node, OWNER, &both).code, 0);
    let with_checks = state_len(&node);
    assert!(with_checks > bare, "two checks add their bytes to the state");

    let one = [device];
    assert_eq!(node_set_checks(&node, OWNER, &one).code, 0, "a report replaces the owner's set");
    let one_check = state_len(&node);
    assert!(bare < one_check && one_check < with_checks);

    assert_eq!(node_set_checks(&node, OWNER, &[]).code, 0);
    assert_eq!(state_len(&node), bare, "no checks remove the set of the owner");
}

#[test]
fn a_refused_check_changes_nothing_and_carries_its_reason() {
    use hypha_node::safe::Error;

    let node = new_node("node_checks_refused");
    let device = || check(b"Device", 1, b"slow");
    assert_eq!(node_set_checks(&node, OWNER, &[device()]).code, 0);
    let before = state_len(&node);

    let past_stale = [device(), check(b"Device", 4, b"")];
    let status = node_set_checks(&node, OWNER, &past_stale);
    refused(&status, Error::InvalidArgument);
    assert_eq!(status.reason, "check 'Device': level 4 is none of OK, WARN, ERROR, STALE");

    let no_name = [device(), check(b"", 0, b"")];
    let status = node_set_checks(&node, OWNER, &no_name);
    refused(&status, Error::InvalidArgument);
    assert!(
        status.reason.contains("a check has a name of 1 to 128 bytes, not 0"),
        "{}",
        status.reason
    );

    let not_text = [check(&[0xff, 0xfe], 0, b"")];
    let status = node_set_checks(&node, OWNER, &not_text);
    refused(&status, Error::InvalidArgument);
    assert!(status.reason.contains("not UTF-8"), "{}", status.reason);

    let long_name = [check(&[b'n'; 129], 0, b"")];
    refused(&node_set_checks(&node, OWNER, &long_name), Error::InvalidArgument);
    assert_eq!(state_len(&node), before, "a refused call keeps the earlier set");
}

#[test]
fn more_than_sixty_four_checks_in_all_are_too_large_across_owners() {
    use hypha_node::safe::Error;

    let node = new_node("node_checks_limit");
    let one = || check(b"c", 0, b"");
    let many = |count: usize| (0..count).map(|_| one()).collect::<Vec<_>>();
    assert_eq!(node_set_checks(&node, OWNER, &many(64)).code, 0);
    let before = state_len(&node);
    let status = node_set_checks(&node, OWNER + 1, &[one()]);
    refused(&status, Error::TooLarge);
    assert_eq!(status.reason, "a node reports at most 64 checks");
    assert_eq!(state_len(&node), before);
    assert_eq!(node_set_checks(&node, OWNER, &many(63)).code, 0, "the owner's own set is replaced");
    assert_eq!(node_set_checks(&node, OWNER + 1, &[one()]).code, 0);
}

/// A vehicle library has no simulated time: a node that asks for it is not created, and the
/// status says so (`scripts/check-vehicle.sh` runs this test on the vehicle build).
#[cfg(not(feature = "replay"))]
#[test]
fn a_vehicle_node_asked_for_simulated_time_is_not_available() {
    child_stderr(
        "node::tests::a_vehicle_node_on_simulated_time_child",
        &[("HYPHA_USE_SIM_TIME", "1")],
    );
}

/// Run alone it fails: only its parent sets `HYPHA_USE_SIM_TIME`.
#[cfg(not(feature = "replay"))]
#[test]
#[ignore = "the child process of a_vehicle_node_asked_for_simulated_time_is_not_available"]
fn a_vehicle_node_on_simulated_time_child() {
    let created = node_create(b"vehicle_probe", b"");
    assert_eq!(created.status.code, hypha_node::safe::Error::NotAvailable as i32);
    assert!(created.status.reason.contains("simulated time"), "{}", created.status.reason);
    assert!(created.node.is_null());
}
