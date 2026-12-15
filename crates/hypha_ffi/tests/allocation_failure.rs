#![cfg(test)]
//! An allocation that fails inside the library aborts the process (AoU-29, FM-53): no
//! allocator or handler of the library replaces the Rust default, and nothing unwinds.
//!
//! This test binary owns a global allocator that can fail; it needs `unsafe`, which only
//! the C boundary crate may use.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::os::unix::process::ExitStatusExt as _;

/// Fails every allocation of the thread that has failing switched on.
struct FailingAllocator;

thread_local! {
    static FAILING: Cell<bool> = const { Cell::new(false) };
}

fn failing() -> bool {
    FAILING.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: every call forwards to the system allocator with the same arguments, or returns
// null, which `GlobalAlloc` allows for a failed allocation.
unsafe impl GlobalAlloc for FailingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if failing() {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System` with `layout`: this allocator never returns
        // any other non-null pointer.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if failing() {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller's contract for `realloc` is passed on unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: FailingAllocator = FailingAllocator;

const PROBE: &str = "HYPHA_ALLOCATION_FAILURE_PROBE";
const TEST: &str = "an_allocation_that_fails_inside_the_library_aborts_the_process";

#[test]
#[cfg_attr(miri, ignore = "spawns a second process, which Miri cannot")]
fn an_allocation_that_fails_inside_the_library_aborts_the_process() {
    if std::env::var_os(PROBE).is_some() {
        FAILING.with(|on| on.set(true));
        // A refused call leaves a reason that names the call, which allocates.
        // SAFETY: a null pointer is a refusal this function documents.
        let status = unsafe { hypha_ffi::hypha_param_validate_nonempty(std::ptr::null(), 0) };
        FAILING.with(|on| on.set(false));
        panic!("the call returned {status:?} although its allocation failed");
    }
    let output = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args([TEST, "--exact", "--nocapture"])
        .env(PROBE, "1")
        .output()
        .expect("the probe runs");
    assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("memory allocation of"), "{stderr}");
}
