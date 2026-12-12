//! The C ABI wrappers of `hypha_node::log`.

use crate::HyphaStatus;
use crate::boundary::try_guard;
use crate::boundary::{borrow_bytes, borrow_str, require_non_null, write_out};
use crate::value_types::HyphaLogModule;
use hypha_log::{Level, ModuleId};
use std::os::raw::c_char;

/// Register a module by name; the same name gives the same identifier. Once 256 modules
/// (`default` included) exist, a new name gives `HYPHA_STATUS_RESOURCE_LIMIT`, `out`
/// untouched and the reason for `hypha_last_error`. A name has 1 to 64 bytes from `A-Z`,
/// `a-z`, `0-9`, `_` and `/`. `InvalidArgument` for a null `out` or an invalid name.
///
/// # Safety
/// `name` holds `name_len` bytes. `out` points to writable storage for one identifier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_log_module_register(
    name: *const c_char,
    name_len: usize,
    out: *mut HyphaLogModule,
) -> HyphaStatus {
    try_guard("hypha_log_module_register", || {
        require_non_null(out)?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let name = unsafe { borrow_str(name, name_len) }?;
        match hypha_log::register_module(name) {
            // SAFETY: `out` is null or writable storage for one value (`# Safety` of this
            // function).
            Ok(ModuleId(id)) => unsafe { write_out(out, id) },
            Err(hypha_log::LogError::ResourceLimit) => Err(hypha_node::last_error::refuse(
                HyphaStatus::ResourceLimit,
                &format!(
                    "hypha_log_module_register: the engine has 256 modules; refused \"{name}\""
                ),
            )),
            Err(_) => Err(HyphaStatus::InvalidArgument),
        }
    })
}

/// Write 1 to `out` when a line at `level` (a [`HyphaLogLevel`] value) reaches at least one
/// target, otherwise 0, as for an unknown module. Lock-free. `InvalidArgument`: a null `out`
/// or an unknown `level`, and `out` is left unchanged. A success leaves `hypha_last_error` as
/// it is, so a caller may log a failure before it reads the reason.
///
/// # Safety
/// `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_log_enabled(
    module: HyphaLogModule,
    level: u32,
    out: *mut u8,
) -> HyphaStatus {
    let Some(level) = Level::from_raw(level) else {
        return refused("hypha_log_enabled: the level is unknown");
    };
    let enabled = u8::from(hypha_log::enabled(ModuleId(module), level));
    // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
    match unsafe { write_out(out, enabled) } {
        Ok(()) => HyphaStatus::Ok,
        Err(_) => refused("hypha_log_enabled: the output is null"),
    }
}

/// `InvalidArgument`, with `reason` recorded and nothing logged.
fn refused(reason: &str) -> HyphaStatus {
    hypha_node::last_error::record(HyphaStatus::InvalidArgument, reason)
}

/// Write one line at `level`, a [`HyphaLogLevel`] value. The text need not be UTF-8; a message
/// above 16 KiB is cut. `InvalidArgument`: an unknown `level`, or a null `text` with a
/// `text_len` above zero. `Ok` for every other line, also one that no target takes (an
/// unknown module, the level off). A refused line is counted. A success leaves
/// `hypha_last_error` as it is, so a caller may log a failure before it reads the reason.
///
/// # Safety
/// `text` must be null, or point to `text_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_log_write(
    module: HyphaLogModule,
    level: u32,
    text: *const c_char,
    text_len: usize,
) -> HyphaStatus {
    let bytes: &[u8] = if text_len == 0 {
        &[]
    // SAFETY: `text.cast::<u8>()` is null or points to `text_len` readable bytes (`# Safety` of
    // this function).
    } else if let Ok(bytes) = unsafe { borrow_bytes(text.cast::<u8>(), text_len) } {
        bytes
    } else {
        hypha_log::count_rejected_line();
        return refused("hypha_log_write: the text is null with a length above zero");
    };
    let Some(level) = Level::from_raw(level) else {
        hypha_log::count_rejected_line();
        return refused("hypha_log_write: the level is unknown");
    };
    hypha_log::write(ModuleId(module), level, bytes);
    HyphaStatus::Ok
}
