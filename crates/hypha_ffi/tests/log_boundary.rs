#![cfg(test)]
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The logging C ABI: argument checks and fault counting.

mod common;

use std::ptr;

use hypha_ffi::*;

use hypha_log::health;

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

/// `hypha_log_enabled` of `level` on `module`: its status and the flag it wrote (9 if none).
fn enabled(module: HyphaLogModule, level: u32) -> (HyphaStatus, u8) {
    let mut out = 9_u8;
    let status = unsafe { hypha_log_enabled(module, level, &raw mut out) };
    (status, out)
}

#[test]
fn enabled_follows_the_default_level_and_refuses_an_unknown_level() {
    let module = register("log_boundary/level");
    let ok = HyphaStatus::Ok;
    assert_eq!(enabled(module, INFO), (ok, 1));
    assert_eq!(enabled(module, HyphaLogLevel::Debug as u32), (ok, 1));
    assert_eq!(enabled(module, HyphaLogLevel::Trace as u32), (ok, 0));
    assert_eq!(enabled(module, HyphaLogLevel::Off as u32), (ok, 0));
    assert_eq!(enabled(u32::MAX, INFO), (ok, 0), "an unknown module reads as disabled");
    assert_eq!(enabled(module, 99), (HyphaStatus::InvalidArgument, 9), "an unknown level");
    let null = unsafe { hypha_log_enabled(module, INFO, ptr::null_mut()) };
    assert_eq!(null, HyphaStatus::InvalidArgument);
}

#[test]
fn a_successful_log_call_leaves_the_last_error_and_a_refused_one_records() {
    let module = register("log_boundary/reason");
    assert_eq!(
        unsafe { hypha_param_validate_nonempty(ptr::null(), 3) },
        HyphaStatus::InvalidArgument
    );
    let reason = common::last_error();
    assert!(!reason.is_empty());
    assert_eq!(enabled(module, INFO).0, HyphaStatus::Ok);
    assert_eq!(unsafe { hypha_log_write(module, INFO, c"x".as_ptr(), 1) }, HyphaStatus::Ok);
    assert_eq!(common::last_error(), reason, "a success leaves the reason");
    assert_eq!(
        unsafe { hypha_log_write(module, 99, c"x".as_ptr(), 1) },
        HyphaStatus::InvalidArgument
    );
    assert!(common::last_error().contains("hypha_log_write"), "a refusal records its reason");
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
fn write_counts_rejected_lines_and_refuses_what_it_cannot_read() {
    let module = register("log_boundary/reject");
    let text = b"x".as_ptr().cast();
    let before = health().rejected_lines;
    let (ok, invalid) = (HyphaStatus::Ok, HyphaStatus::InvalidArgument);
    assert_eq!(unsafe { hypha_log_write(u32::MAX, INFO, text, 1) }, ok);
    assert_eq!(health().rejected_lines, before + 1, "unknown module");
    assert_eq!(unsafe { hypha_log_write(module, 99, text, 1) }, invalid);
    assert_eq!(health().rejected_lines, before + 2, "invalid level");
    assert_eq!(unsafe { hypha_log_write(module, HyphaLogLevel::Off as u32, text, 1) }, ok);
    assert_eq!(health().rejected_lines, before + 3, "level off");
    assert_eq!(unsafe { hypha_log_write(module, INFO, ptr::null(), 4) }, invalid);
    assert_eq!(health().rejected_lines, before + 4, "null text with length");
}

#[test]
fn write_accepts_null_text_with_zero_length() {
    let module = register("log_boundary/empty");
    let before = health().rejected_lines;
    assert_eq!(unsafe { hypha_log_write(module, INFO, ptr::null(), 0) }, HyphaStatus::Ok);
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
    let reason = reason.get(..len).and_then(|bytes| std::str::from_utf8(bytes).ok());
    assert!(reason.is_some_and(|text| text.contains("256 modules") && text.contains(&name)));
    assert_eq!(register("abi_fill_0"), register("abi_fill_0"), "a known name still resolves");
    let name = "bad name";
    let status =
        unsafe { hypha_log_module_register(name.as_ptr().cast(), name.len(), &raw mut id) };
    assert_eq!(status, HyphaStatus::InvalidArgument);
}
