#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! `hypha_lifecycle_end`: argument checks, the restart flag and the exit codes it writes.

mod common;

use std::ptr;

use hypha_ffi::*;

const RUN: u32 = HyphaLifecyclePhase::Run as u32;
const SETUP: u32 = HyphaLifecyclePhase::Setup as u32;
const RUN_ENDED: u32 = HyphaLifecycleFailure::RunEnded as u32;
const EXCEPTION: u32 = HyphaLifecycleFailure::Exception as u32;
const OK: i32 = HyphaStatus::Ok as i32;

/// The status of one call and the two values it wrote (`-1` and `9` when it wrote none).
fn end(phase: u32, failure: u32, status: i32, what: &str) -> (HyphaStatus, i32, u8) {
    let (mut exit, mut restart) = (-1_i32, 9_u8);
    let status = unsafe {
        hypha_lifecycle_end(
            phase,
            failure,
            status,
            what.as_ptr().cast(),
            what.len(),
            &raw mut exit,
            &raw mut restart,
        )
    };
    (status, exit, restart)
}

#[test]
fn a_run_that_ended_is_clean_a_restart_or_a_failure_by_its_status() {
    let rewound = HyphaStatus::ClockRewound as i32;
    let failed = HyphaStatus::ApplicationFailed as i32;
    let rows = [
        (OK, HYPHA_EXIT_CLEAN, 0),
        (rewound, HYPHA_EXIT_RUNTIME, 1),
        (failed, HYPHA_EXIT_RUNTIME, 0),
    ];
    for (status, exit, restart) in rows {
        assert_eq!(end(RUN, RUN_ENDED, status, ""), (HyphaStatus::Ok, exit, restart), "{status}");
    }
}

#[test]
fn an_escaped_error_exits_by_its_phase() {
    let configuration = HyphaLifecycleFailure::ConfigError as u32;
    assert_eq!(
        end(SETUP, configuration, OK, "bad"),
        (HyphaStatus::Ok, HYPHA_EXIT_CONFIGURATION, 0)
    );
    assert_eq!(end(SETUP, EXCEPTION, OK, "bad"), (HyphaStatus::Ok, HYPHA_EXIT_RUNTIME, 0));
    let usage = HyphaLifecycleFailure::Usage as u32;
    let arguments = HyphaLifecyclePhase::Arguments as u32;
    assert_eq!(end(arguments, usage, OK, ""), (HyphaStatus::Ok, HYPHA_EXIT_USAGE, 0));
}

#[test]
fn an_unknown_phase_failure_or_status_is_refused_and_writes_nothing() {
    let invalid = HyphaStatus::InvalidArgument;
    let rows = [
        (99, RUN_ENDED, OK, "phase 99 is unknown"),
        (RUN, 99, OK, "failure 99 is unknown"),
        (RUN, RUN_ENDED, 99, "status 99 is unknown"),
    ];
    for (phase, failure, status, reason) in rows {
        assert_eq!(end(phase, failure, status, ""), (invalid, -1, 9), "{reason}");
        assert!(common::last_error().contains(reason), "{}", common::last_error());
    }
}

#[test]
fn a_null_pointer_is_refused_except_text_of_length_zero() {
    let invalid = HyphaStatus::InvalidArgument;
    let (mut exit, mut restart) = (-1_i32, 9_u8);
    let call = |what: *const std::os::raw::c_char, len, out_exit, out_restart| unsafe {
        hypha_lifecycle_end(RUN, RUN_ENDED, OK, what, len, out_exit, out_restart)
    };
    assert_eq!(call(ptr::null(), 0, &raw mut exit, &raw mut restart), HyphaStatus::Ok);
    assert_eq!((exit, restart), (HYPHA_EXIT_CLEAN, 0));
    (exit, restart) = (-1, 9);
    assert_eq!(call(ptr::null(), 3, &raw mut exit, &raw mut restart), invalid);
    assert_eq!(call(c"x".as_ptr(), 1, ptr::null_mut(), &raw mut restart), invalid);
    assert_eq!(call(c"x".as_ptr(), 1, &raw mut exit, ptr::null_mut()), invalid);
    assert_eq!((exit, restart), (-1, 9), "a refused call writes nothing");
    assert!(common::last_error().contains("hypha_lifecycle_end"), "{}", common::last_error());
}
