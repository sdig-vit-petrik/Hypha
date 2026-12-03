//! Prototype of the two-library layout (#531): the library that a full node loads beside
//! the minimal `libhypha_ffi`.
//!
//! It holds the log engine. The minimal library has none: it hands each of its lines to
//! one sink (`hypha_log_set_sink`). The application gives it [`hypha_ext_log_sink`], and
//! the lines of both libraries then reach the engine here. The three `hypha_log_*`
//! functions have the names and signatures of the full `libhypha_ffi`, so the C++ log
//! headers link against either.
//!
//! This library calls no function of `libhypha_ffi` and holds no copy of the runtime.

use std::os::raw::c_char;

use hypha_log::{Level, ModuleId};

/// `HYPHA_STATUS_OK` of `hypha_ffi.h`.
const STATUS_OK: i32 = 0;
/// `HYPHA_STATUS_INVALID_ARGUMENT` of `hypha_ffi.h`.
const STATUS_INVALID_ARGUMENT: i32 = 1;

/// The `len` bytes at `data`, or `None` for a null pointer with a length.
///
/// # Safety
/// `data` is null or points to `len` readable bytes that live for `'a`.
unsafe fn borrow_bytes<'a>(data: *const c_char, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if data.is_null() {
        return None;
    }
    // SAFETY: the caller gave `len` readable bytes at the non-null `data`.
    Some(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) })
}

/// The log sink for `hypha_log_set_sink` of the minimal library: writes one line of that
/// library through the engine, under the module that its `target` names. A line whose
/// level, target or text is invalid is counted as rejected.
///
/// # Safety
/// `target` and `text` are null or point to `target_len` and `text_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_ext_log_sink(
    level: u32,
    target: *const c_char,
    target_len: usize,
    text: *const c_char,
    text_len: usize,
) {
    let line = (|| {
        let level = Level::from_raw(level)?;
        let target = std::str::from_utf8(unsafe { borrow_bytes(target, target_len) }?).ok()?;
        let text = std::str::from_utf8(unsafe { borrow_bytes(text, text_len) }?).ok()?;
        Some((level, target, text))
    })();
    match line {
        Some((level, target, text)) => hypha_log::report_target(target, level, text),
        None => hypha_log::count_rejected_line(),
    }
}

/// `hypha_log_module_register` of `hypha_ffi.h`: the same contract.
///
/// # Safety
/// `name` holds `name_len` bytes. `out` points to writable storage for one identifier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_log_module_register(
    name: *const c_char,
    name_len: usize,
    out: *mut u32,
) -> i32 {
    if out.is_null() {
        return STATUS_INVALID_ARGUMENT;
    }
    let name = unsafe { borrow_bytes(name, name_len) }.and_then(|b| std::str::from_utf8(b).ok());
    let Some(Ok(ModuleId(id))) = name.map(hypha_log::module_or_default) else {
        return STATUS_INVALID_ARGUMENT;
    };
    // SAFETY: the caller gave writable storage for one identifier at the non-null `out`.
    unsafe { out.write(id) };
    STATUS_OK
}

/// `hypha_log_enabled` of `hypha_ffi.h`: the same contract.
#[unsafe(no_mangle)]
pub extern "C" fn hypha_log_enabled(module: u32, level: u32) -> i32 {
    Level::from_raw(level).map_or(0, |level| i32::from(hypha_log::enabled(ModuleId(module), level)))
}

/// `hypha_log_write` of `hypha_ffi.h`: the same contract.
///
/// # Safety
/// `text` must be null, or point to `text_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_log_write(
    module: u32,
    level: u32,
    text: *const c_char,
    text_len: usize,
) {
    match (Level::from_raw(level), unsafe { borrow_bytes(text, text_len) }) {
        (Some(level), Some(bytes)) => hypha_log::write(ModuleId(module), level, bytes),
        _ => hypha_log::count_rejected_line(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejected() -> u64 {
        hypha_log::health().rejected_lines
    }

    /// The boundary contract: each invalid argument is refused or counted, never read.
    #[test]
    fn an_invalid_argument_is_refused_or_counted() {
        let mut module = 99_u32;
        let name = c"hypha_ext/test";
        let register =
            |name: *const c_char, len, out| unsafe { hypha_log_module_register(name, len, out) };
        assert_eq!(register(name.as_ptr(), 14, std::ptr::null_mut()), STATUS_INVALID_ARGUMENT);
        assert_eq!(register(std::ptr::null(), 14, &raw mut module), STATUS_INVALID_ARGUMENT);
        assert_eq!(register(c"no spaces".as_ptr(), 9, &raw mut module), STATUS_INVALID_ARGUMENT);
        assert_eq!(module, 99, "a refused call writes nothing");
        assert_eq!(register(name.as_ptr(), 14, &raw mut module), STATUS_OK);
        assert_ne!(module, 99);

        assert_eq!(hypha_log_enabled(module, 99), 0, "an invalid level is never enabled");
        assert_eq!(hypha_log_enabled(module, Level::Off as u32), 0);

        let text = c"text";
        let before = rejected();
        unsafe {
            hypha_log_write(module, 99, text.as_ptr(), 4);
            hypha_log_write(module, Level::Warn as u32, std::ptr::null(), 4);
            hypha_ext_log_sink(99, name.as_ptr(), 14, text.as_ptr(), 4);
            hypha_ext_log_sink(Level::Warn as u32, std::ptr::null(), 14, text.as_ptr(), 4);
            hypha_ext_log_sink(Level::Warn as u32, name.as_ptr(), 14, std::ptr::null(), 4);
            hypha_ext_log_sink(Level::Warn as u32, name.as_ptr(), 14, c"\xff".as_ptr(), 1);
        }
        assert_eq!(rejected().wrapping_sub(before), 6);
    }
}
