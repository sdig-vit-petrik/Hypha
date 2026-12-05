#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! A run started from a callback of the run that is dispatching it is refused with
//! `InvalidState` and leaves the outer run as it was.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::{attach, create_node, unique};

use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use hypha_ffi::waitset::*;
use hypha_ffi::*;

/// The `WaitSet` the callback runs again, and the status that run returned.
struct Nested {
    waitset: *mut HyphaWaitSet,
    inner: Mutex<Option<HyphaStatus>>,
}

extern "C" fn run_again(_missed: u64, context: *mut c_void) -> HyphaCallbackResult {
    let nested = unsafe { &*context.cast::<Nested>() };
    let mut report =
        HyphaWaitSetRunReport { reason: 9, status: 9, attachment: 9, slow_callbacks: 9 };
    let status = unsafe { hypha_waitset_run(nested.waitset, 0, &raw mut report) };
    *nested.inner.lock().expect("the status slot") = Some(status);
    HyphaCallbackResult { action: HYPHA_ACTION_STOP, status: 0 }
}

#[test]
fn a_callback_cannot_start_a_run_of_its_own_waitset() {
    let node = create_node(&unique("nested_run"));
    let mut waitset = ptr::null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(node, &raw mut waitset) }, HyphaStatus::Ok);
    let nested = Nested { waitset, inner: Mutex::new(None) };
    let mut timer = 0;
    let attached = unsafe {
        hypha_waitset_attach(
            waitset,
            &attach::timer(
                1_000_000,
                Some(run_again),
                ptr::from_ref(&nested).cast_mut().cast(),
                None,
            ),
            &raw mut timer,
        )
    };
    assert_eq!(attached, HyphaStatus::Ok);

    let mut report =
        HyphaWaitSetRunReport { reason: 9, status: 9, attachment: 9, slow_callbacks: 9 };
    // The callback stops the run, so the unbounded limit ends at its first call.
    assert_eq!(unsafe { hypha_waitset_run(waitset, 0, &raw mut report) }, HyphaStatus::Ok);
    assert_eq!(report.reason, HYPHA_RUN_REASON_STOPPED);
    assert_eq!(*nested.inner.lock().expect("the status slot"), Some(HyphaStatus::InvalidState));
    unsafe { hypha_node_destroy(node) };
}
