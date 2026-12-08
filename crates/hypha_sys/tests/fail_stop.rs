//! `fail_stop` writes its reason and aborts the process.

#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use std::os::unix::process::ExitStatusExt as _;

#[test]
fn a_fail_stop_writes_its_reason_and_aborts() {
    if std::env::var_os("HYPHA_FAIL_STOP_PROBE").is_some() {
        hypha_sys::fail_stop("the probe's invariant broke");
    }
    let output = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args(["a_fail_stop_writes_its_reason_and_aborts", "--exact", "--nocapture"])
        .env("HYPHA_FAIL_STOP_PROBE", "1")
        .output()
        .expect("the probe runs");
    assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("hypha: fail-stop: the probe's invariant broke"), "{stderr}");
}
