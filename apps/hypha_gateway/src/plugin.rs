//! The C boundary of the gateway: the plugin interface of
//! `include/hypha_gateway/plugin.h`. An adapter process links this crate as a static
//! library, fills the tables of the header and calls [`hypha_gateway_run`].
//!
//! This module and its children are the only code of the crate that uses `unsafe`: they
//! turn the raw pointers of C into Rust values and call the adapter's functions.
//!
//! - `host`: what a table function calls: reasons, checks, route settings, the parameter
//!   reader and the endpoint manager
//! - `tables`: the adapter's tables as a [`Bridge`](crate::bridge::Bridge), a
//!   [`TrdpDriver`](crate::trdp::TrdpDriver) and a [`CanOdDriver`](crate::can::CanOdDriver)

pub mod host;
pub mod tables;

use std::ffi::{CStr, c_char, c_int};

use crate::bridge::BridgeFactory;
use crate::{Cause, Refused};

/// The revision of the plugin interface, `HYPHA_GATEWAY_PLUGIN_REVISION`.
pub const PLUGIN_REVISION: u32 = 1;

/// `HYPHA_GATEWAY_OK`.
pub const OK: i32 = 0;
/// `HYPHA_GATEWAY_CONFIG`.
pub const CONFIG: i32 = 1;
/// `HYPHA_GATEWAY_NOT_READY`.
pub const NOT_READY: i32 = 2;
/// `HYPHA_GATEWAY_BACKEND`.
pub const BACKEND: i32 = 3;
/// `HYPHA_GATEWAY_INVALID_ARGUMENT`.
pub const INVALID_ARGUMENT: i32 = 4;
/// `HYPHA_GATEWAY_REFUSED`.
pub const REFUSED: i32 = 5;
/// `HYPHA_GATEWAY_WAITING`.
pub const WAITING: i32 = 6;
/// `HYPHA_GATEWAY_STALE`.
pub const STALE: i32 = 7;
/// `HYPHA_GATEWAY_STAGNANT`.
pub const STAGNANT: i32 = 8;

/// A text of the interface: a pointer and a size in bytes, UTF-8, no terminating NUL.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaGatewayText {
    /// The first byte; null for no text.
    pub data: *const c_char,
    /// The bytes.
    pub size: usize,
}

impl HyphaGatewayText {
    /// No text.
    const NONE: Self = Self { data: std::ptr::null(), size: 0 };

    /// `text` as the interface lends it: valid while `text` is.
    const fn of(text: &str) -> Self {
        Self { data: text.as_ptr().cast(), size: text.len() }
    }
}

/// The status of a refusal's cause.
const fn status_of(cause: Cause) -> i32 {
    match cause {
        Cause::Config => CONFIG,
        Cause::NotReady => NOT_READY,
        Cause::Backend => BACKEND,
    }
}

/// The refusal a table function reported with `status` and `reason`. A status that names
/// no cause is a refusal of the stack.
fn refusal_of(status: i32, reason: String) -> Refused {
    let cause = match status {
        CONFIG | INVALID_ARGUMENT => Cause::Config,
        NOT_READY => Cause::NotReady,
        _ => Cause::Backend,
    };
    Refused::new(cause, reason)
}

/// The bytes `data` points to, or nothing for a null pointer.
///
/// # Safety
/// `data` is null or points to `size` readable bytes that live for `'a` and that nothing
/// writes meanwhile.
unsafe fn bytes<'a>(data: *const u8, size: usize) -> Option<&'a [u8]> {
    if data.is_null() {
        return None;
    }
    // SAFETY: `data` is not null and points to `size` readable bytes (`# Safety`).
    Some(unsafe { std::slice::from_raw_parts(data, size) })
}

/// The text `data` points to; a byte that is not UTF-8 reads as U+FFFD. Empty for a null
/// pointer.
///
/// # Safety
/// As for [`bytes`].
unsafe fn text(data: *const c_char, size: usize) -> String {
    // SAFETY: the caller upholds the contract of `bytes`.
    let read = unsafe { bytes(data.cast(), size) };
    read.map(|read| String::from_utf8_lossy(read).into_owned()).unwrap_or_default()
}

/// Run a gateway node: `<name> <manifest.toml> [node name]`, with `arg_count` and `argv` as the `argc` and `argv`
/// `main` got them. Returns the exit code of a node (`plugin.h`).
///
/// # Safety
/// `argv` points to `arg_count` NUL-terminated strings and `name` to one. `factories` points
/// to `count` tables, each filled as `plugin.h` says, whose functions and contexts stay
/// valid until this function returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_gateway_run(
    arg_count: c_int,
    argv: *const *const c_char,
    name: *const c_char,
    factories: *const tables::HyphaGatewayBridgeFactory,
    count: usize,
) -> c_int {
    let read = |pointer: *const c_char| {
        if pointer.is_null() {
            return String::new();
        }
        // SAFETY: a non-null string of this call is NUL-terminated (`# Safety`).
        unsafe { CStr::from_ptr(pointer) }.to_string_lossy().into_owned()
    };
    let name = read(name);
    let count_args = if argv.is_null() { 0 } else { usize::try_from(arg_count).unwrap_or(0) };
    let arguments: Vec<String> = (0..count_args)
        .map(|index| {
            // SAFETY: `argv` points to `arg_count` pointers, and `index` is below it.
            let slot = unsafe { argv.add(index) };
            // SAFETY: `slot` is one of those pointers, readable.
            read(unsafe { slot.read() })
        })
        .collect();
    let tables = if factories.is_null() { 0 } else { count };
    let factories: Vec<BridgeFactory> = (0..tables)
        .map(|index| {
            // SAFETY: `factories` points to `count` tables, and `index` is below `count`.
            let slot = unsafe { factories.add(index) };
            // SAFETY: `slot` is one of those tables, readable.
            tables::factory(unsafe { slot.read() })
        })
        .collect();
    crate::run::run_gateway(&arguments, &name, &factories)
}
