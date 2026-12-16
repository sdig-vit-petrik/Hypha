#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! A handled signal does not end a bounded run early. The other run reasons are tested over
//! the safe functions in `hypha_node/tests/runtime/waitset_runs.rs`.

mod common;
use crate::common::create_node;
use crate::common::pull::run_idle;
use crate::common::replay::create_waitset;
use crate::common::unique;

use std::ptr;
use std::time::Duration;

use hypha_ffi::waitset::*;
use hypha_ffi::*;

extern "C" fn ignore_signal(_signal: libc::c_int) {}

/// Install `ignore_signal` for `SIGUSR1` without `SA_RESTART`, so the wait
/// returns with `EINTR` as it does for a real handled signal.
fn install_handled_signal() {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = ignore_signal as *const () as usize;
    action.sa_flags = 0;
    unsafe { libc::sigemptyset(&raw mut action.sa_mask) };
    let status = unsafe { libc::sigaction(libc::SIGUSR1, &raw const action, ptr::null_mut()) };
    assert_eq!(status, 0, "install the signal handler");
}

#[test]
fn a_handled_signal_does_not_end_a_bounded_run_early() {
    install_handled_signal();
    let node = create_node(&unique("run_reason_signal"));
    let waitset = unsafe { create_waitset(node) };
    let target = unsafe { libc::pthread_self() };
    let sender = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        unsafe { libc::pthread_kill(target, libc::SIGUSR1) };
    });

    let report = unsafe { run_idle(waitset, 300_000_000) };
    sender.join().expect("signal sender");

    // The reason, not the elapsed time, shows the run ended at its deadline (#64).
    assert_eq!(report.reason, RunReason::Deadline);
    assert_eq!(report.status, HyphaStatus::Ok as i32);
    unsafe { crate::common::destroy_node(node) };
}
