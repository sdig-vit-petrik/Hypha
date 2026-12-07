#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The logging C ABI: argument checks and fault counting.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;

use std::ptr;

use hypha_ffi::*;

/// The `log.*` counters, read through the process-wide metrics call (a null node).
struct Health {
    lines_written: u64,
    rejected_lines: u64,
}

fn health() -> Health {
    let log = |name: &str| common::node_metric(ptr::null(), name).expect("a log metric");
    Health { lines_written: log("log.lines_written"), rejected_lines: log("log.rejected_lines") }
}

fn register(name: &str) -> HyphaLogModule {
    let mut id: HyphaLogModule = 0;
    let status =
        unsafe { hypha_log_module_register(name.as_ptr().cast(), name.len(), &raw mut id) };
    assert_eq!(status, HyphaStatus::Ok);
    id
}

const INFO: u32 = HyphaLogLevel::Info as u32;

#[test]
fn register_refuses_invalid_names() {
    for name in ["", "bad name", "bad-name", "\u{e9}"] {
        let mut id: HyphaLogModule = 0;
        let status =
            unsafe { hypha_log_module_register(name.as_ptr().cast(), name.len(), &raw mut id) };
        assert_eq!(status, HyphaStatus::InvalidArgument, "name {name:?}");
    }
}

#[test]
fn enabled_follows_the_default_level() {
    let module = register("log_boundary/level");
    assert_eq!(hypha_log_enabled(module, INFO), 1);
    assert_eq!(hypha_log_enabled(module, HyphaLogLevel::Debug as u32), 1);
    assert_eq!(hypha_log_enabled(module, HyphaLogLevel::Trace as u32), 0);
    assert_eq!(hypha_log_enabled(module, HyphaLogLevel::Off as u32), 0);
    assert_eq!(hypha_log_enabled(module, 99), 0);
    assert_eq!(hypha_log_enabled(u32::MAX, INFO), 0);
}

#[test]
fn write_counts_lines_written() {
    let module = register("log_boundary/write");
    let before = health().lines_written;
    unsafe { hypha_log_write(module, INFO, b"hello\n".as_ptr().cast(), 6) };
    unsafe { hypha_log_write(module, INFO, b"\xff\xfe".as_ptr().cast(), 2) };
    assert_eq!(health().lines_written, before + 2);
}

#[test]
fn write_counts_rejected_lines() {
    let module = register("log_boundary/reject");
    let text = b"x".as_ptr().cast();
    let before = health().rejected_lines;
    unsafe { hypha_log_write(u32::MAX, INFO, text, 1) };
    assert_eq!(health().rejected_lines, before + 1, "unknown module");
    unsafe { hypha_log_write(module, 99, text, 1) };
    assert_eq!(health().rejected_lines, before + 2, "invalid level");
    unsafe { hypha_log_write(module, HyphaLogLevel::Off as u32, text, 1) };
    assert_eq!(health().rejected_lines, before + 3, "level off");
    unsafe { hypha_log_write(module, INFO, ptr::null(), 4) };
    assert_eq!(health().rejected_lines, before + 4, "null text with length");
}

#[test]
fn write_accepts_null_text_with_zero_length() {
    let module = register("log_boundary/empty");
    let before = health().rejected_lines;
    unsafe { hypha_log_write(module, INFO, ptr::null(), 0) };
    assert_eq!(health().rejected_lines, before);
}

/// Runs in its own process under nextest: the module table is process-wide.
#[test]
fn module_register_past_256_is_refused_with_a_reason() {
    let mut id: HyphaLogModule = 7;
    let mut name = String::new();
    let mut status = HyphaStatus::Ok;
    for index in 0..300_u32 {
        name = format!("abi_fill_{index}");
        id = 7;
        status =
            unsafe { hypha_log_module_register(name.as_ptr().cast(), name.len(), &raw mut id) };
        if status != HyphaStatus::Ok {
            break;
        }
    }
    assert_eq!(status, HyphaStatus::ResourceLimit, "a new name past the limit is refused");
    assert_eq!(id, 7, "a refusal leaves `out` untouched");
    let mut reason = [0_u8; 256];
    let mut len = 0_usize;
    let read = unsafe { hypha_last_error(reason.as_mut_ptr().cast(), reason.len(), &raw mut len) };
    assert_eq!(read, HyphaStatus::Ok);
    let reason = std::str::from_utf8(reason.get(..len).expect("a length in range")).expect("utf-8");
    assert!(reason.contains("256 modules") && reason.contains(&name), "{reason}");
    assert_eq!(register("abi_fill_0"), register("abi_fill_0"), "a known name still resolves");
    let name = "bad name";
    let status =
        unsafe { hypha_log_module_register(name.as_ptr().cast(), name.len(), &raw mut id) };
    assert_eq!(status, HyphaStatus::InvalidArgument);
}
