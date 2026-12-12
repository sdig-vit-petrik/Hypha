//! The raw-pointer reads and writes of the C ABI, each with its contract stated once.
//!
//! No entry point dereferences a pointer itself. Each function here refuses a null
//! pointer with `InvalidArgument`; liveness, size and initialisation are the caller's.

use std::os::raw::c_char;

use crate::HyphaStatus;

/// `InvalidArgument` for a null `pointer`, for an argument checked before it is used.
#[inline]
pub(crate) fn require_non_null<T>(pointer: *const T) -> Result<(), HyphaStatus> {
    if pointer.is_null() { Err(HyphaStatus::InvalidArgument) } else { Ok(()) }
}

/// The value behind a handle. `InvalidArgument` for null.
///
/// # Safety
/// `handle` must be null or point to a live `T` that nothing writes for `'a`.
pub(crate) unsafe fn handle_ref<'a, T>(handle: *const T) -> Result<&'a T, HyphaStatus> {
    // SAFETY: non-null by the check in `as_ref`; live and unwritten for `'a` by the caller.
    unsafe { handle.as_ref() }.ok_or(HyphaStatus::InvalidArgument)
}

/// The value behind a handle, for writing. `InvalidArgument` for null.
///
/// # Safety
/// `handle` must be null or point to a live `T` that nothing else touches for `'a`.
pub(crate) unsafe fn handle_mut<'a, T>(handle: *mut T) -> Result<&'a mut T, HyphaStatus> {
    // SAFETY: non-null by the check in `as_mut`; live and exclusive for `'a` by the caller.
    unsafe { handle.as_mut() }.ok_or(HyphaStatus::InvalidArgument)
}

/// A `#[repr(C)]` argument the caller passes by pointer, copied. `InvalidArgument` for null.
///
/// # Safety
/// `value` must be null or point to a readable, initialised `T`.
pub(crate) unsafe fn read_in<T: Copy>(value: *const T) -> Result<T, HyphaStatus> {
    // SAFETY: non-null by the check in `as_ref`; readable and initialised by the caller.
    unsafe { value.as_ref() }.copied().ok_or(HyphaStatus::InvalidArgument)
}

/// Write `value` to the caller's `out`. `InvalidArgument` for null, and nothing is written.
///
/// # Safety
/// `out` must be null or point to writable storage for one `T`.
pub(crate) unsafe fn write_out<T>(out: *mut T, value: T) -> Result<(), HyphaStatus> {
    if out.is_null() {
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: non-null by the check; writable storage for one `T` by the caller.
    unsafe { out.write(value) };
    Ok(())
}

/// The `size` of a struct the library fills: its first field, a `uint32_t` that the caller
/// sets to `sizeof` of its own header's struct. `InvalidArgument` for null, and for a size
/// other than `expected`, with a reason that gives both. Nothing is written.
///
/// # Safety
/// `out` must be null or point to a readable struct whose first field is a `uint32_t`.
pub(crate) unsafe fn require_size<T>(out: *const T, expected: u32) -> Result<(), HyphaStatus> {
    require_non_null(out)?;
    // SAFETY: non-null by the check; the first field is a readable `uint32_t` by the caller.
    let size = unsafe { out.cast::<u32>().read() };
    if size == expected {
        return Ok(());
    }
    Err(hypha_node::last_error::refuse(
        HyphaStatus::InvalidArgument,
        &format!("size is {size}: this library's struct is {expected} bytes"),
    ))
}

/// Take back a handle that `Box::into_raw` made. `None` for null.
///
/// # Safety
/// `handle` must be null or come from `Box::into_raw`, and must not be used afterwards.
pub(crate) unsafe fn take_box<T>(handle: *mut T) -> Option<Box<T>> {
    if handle.is_null() {
        return None;
    }
    // SAFETY: non-null by the check; from `Box::into_raw` and used no more by the caller.
    Some(unsafe { Box::from_raw(handle) })
}

/// `len` bytes of text. `InvalidArgument` for null or for bytes that are not UTF-8.
///
/// # Safety
/// `text` must be null, or point to at least `len` readable bytes.
pub(crate) unsafe fn borrow_str<'a>(
    text: *const c_char,
    len: usize,
) -> Result<&'a str, HyphaStatus> {
    // SAFETY: `borrow_bytes` carries the same contract.
    let bytes = unsafe { borrow_bytes(text.cast::<u8>(), len) }?;
    std::str::from_utf8(bytes).map_err(|_| HyphaStatus::InvalidArgument)
}

/// `len` bytes. `InvalidArgument` for null, or a length no slice can have.
///
/// # Safety
/// `bytes` must be null, or point to at least `len` readable bytes.
pub(crate) unsafe fn borrow_bytes<'a>(
    bytes: *const u8,
    len: usize,
) -> Result<&'a [u8], HyphaStatus> {
    if bytes.is_null() || len > isize::MAX as usize {
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: non-null and at most `isize::MAX` by the check; readable by the caller.
    Ok(unsafe { std::slice::from_raw_parts(bytes, len) })
}

/// `count` values of `T`. An empty slice for a `count` of zero, whatever `items` is.
/// `InvalidArgument` for null, or for a `count` whose size in bytes no slice can have.
///
/// # Safety
/// `items` must be null, or point to `count` readable, initialised, aligned `T` that nothing
/// writes for `'a`.
pub(crate) unsafe fn borrow_slice<'a, T>(
    items: *const T,
    count: usize,
) -> Result<&'a [T], HyphaStatus> {
    if count == 0 {
        return Ok(&[]);
    }
    if items.is_null()
        || count.checked_mul(size_of::<T>()).is_none_or(|bytes| bytes > isize::MAX as usize)
    {
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: non-null and a size no slice can exceed, by the checks; valid by the caller.
    Ok(unsafe { std::slice::from_raw_parts(items, count) })
}

/// `len` writable bytes. `InvalidArgument` for null, or a length no slice can have.
///
/// # Safety
/// `bytes` must be null, or point to `len` writable bytes nothing else touches for `'a`.
pub(crate) unsafe fn borrow_bytes_mut<'a>(
    bytes: *mut u8,
    len: usize,
) -> Result<&'a mut [u8], HyphaStatus> {
    if bytes.is_null() || len > isize::MAX as usize {
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: non-null and at most `isize::MAX` by the check; exclusive by the caller.
    Ok(unsafe { std::slice::from_raw_parts_mut(bytes, len) })
}

/// `InvalidArgument` when the `a_len` bytes at `a` and the `b_len` bytes at `b` share a byte.
/// An empty range shares none. It compares addresses only and reads nothing.
///
/// A caller checks this before it borrows one range as `&[u8]` and the other as `&mut [u8]`:
/// the two slices of overlapping ranges are undefined behaviour.
pub(crate) fn require_disjoint(
    a: *const u8,
    a_len: usize,
    b: *const u8,
    b_len: usize,
) -> Result<(), HyphaStatus> {
    if a_len == 0 || b_len == 0 {
        return Ok(());
    }
    let (a, b) = (a.addr(), b.addr());
    if a < b.saturating_add(b_len) && b < a.saturating_add(a_len) {
        return Err(HyphaStatus::InvalidArgument);
    }
    Ok(())
}

/// Copy `bytes` into the caller's buffer of `capacity` bytes. `TooLarge` when they do
/// not fit, with nothing written; nothing is written for no bytes either. A null `out`
/// with room is `InvalidArgument`.
///
/// # Safety
/// `out` must be null, or point to `capacity` writable bytes.
pub(crate) unsafe fn write_bytes(
    bytes: &[u8],
    out: *mut c_char,
    capacity: usize,
) -> Result<(), HyphaStatus> {
    if capacity < bytes.len() {
        return Err(HyphaStatus::TooLarge);
    }
    if bytes.is_empty() {
        return Ok(());
    }
    if out.is_null() {
        // COVERAGE: the only caller, `write_text`, returns `TooLarge` for a null `out` with text before it calls this, so `out` is never null here.
        return Err(HyphaStatus::InvalidArgument);
    }
    // SAFETY: non-null, `capacity >= bytes.len()` by the checks; writable by the caller.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), bytes.len()) };
    Ok(())
}

/// Copy `text` to `out` and its length to `out_len`. The length is written first, so a
/// caller that gets `TooLarge` can retry with enough room. A null `out` is `TooLarge`.
///
/// # Safety
/// `out_len` is null or a writable `usize`; `out` is null or `capacity` writable bytes.
pub(crate) unsafe fn write_text(
    text: &str,
    out: *mut c_char,
    capacity: usize,
    out_len: *mut usize,
) -> Result<(), HyphaStatus> {
    // SAFETY: `out_len` is null or a writable `usize` (`# Safety` of this function).
    unsafe { write_out(out_len, text.len()) }?;
    if out.is_null() && !text.is_empty() {
        return Err(HyphaStatus::TooLarge);
    }
    // SAFETY: `out` is null or `capacity` writable bytes (`# Safety` of this function).
    unsafe { write_bytes(text.as_bytes(), out, capacity) }
}

pub(crate) use crate::status::status_of;

/// The entry of every exported call that returns a `HyphaStatus`. It clears the last reason
/// of this thread, runs `body`, and for a status other than `Ok` leaves a reason in the
/// record: the one `body` recorded, else a generic one that names `function` and the status.
/// Only `hypha_last_error` and `hypha_abi_revision` do not go through it.
pub(crate) fn guard<F: FnOnce() -> HyphaStatus>(function: &'static str, body: F) -> HyphaStatus {
    hypha_node::last_error::clear();
    let status = body();
    if status != HyphaStatus::Ok {
        hypha_node::last_error::record_if_empty(|| {
            format!("{function} refused the call with {status:?}")
        });
    }
    status
}

/// [`guard`] for a `body` that reports its `Err` as the status of the call.
pub(crate) fn try_guard<F: FnOnce() -> Result<(), HyphaStatus>>(
    function: &'static str,
    body: F,
) -> HyphaStatus {
    guard(function, || match body() {
        Ok(()) => HyphaStatus::Ok,
        Err(status) => status,
    })
}

/// A flag the caller passes: 0 is `false` and 1 is `true`. Any other value is
/// `InvalidArgument`, with a reason that names `what`.
pub(crate) fn flag(value: impl Into<i32>, what: &str) -> Result<bool, HyphaStatus> {
    match value.into() {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(hypha_node::last_error::refuse(
            HyphaStatus::InvalidArgument,
            &format!("{what} is {other}: a flag is 0 or 1"),
        )),
    }
}

/// Copy the reason of the last refusal on this thread to `out`, UTF-8 without a
/// terminator. Every other call clears the reason on entry and leaves one when it returns a
/// status other than `Ok`: its own, or a generic one that names the call and the status. The
/// text is empty after a call that succeeded, and after a call that returns no status and
/// fails. This call neither clears nor records, so a `TooLarge` retry reads the same reason.
/// `*out_len` receives the length; `TooLarge`, with `out` untouched, when `capacity` is too
/// small. `InvalidArgument` for a null `out_len`.
///
/// # Safety
/// `out` is null or `capacity` writable bytes. `out_len` points to a writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_last_error(
    out: *mut c_char,
    capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    let text = hypha_node::last_error::last_error();
    // SAFETY: `out` is null or `capacity` writable bytes, and `out_len` is null or a writable
    // `usize` (`# Safety` of this function).
    // It does not go through `guard`: it must not clear the reason it reads.
    match unsafe { write_text(&text, out, capacity, out_len) } {
        Ok(()) => HyphaStatus::Ok,
        Err(status) => status,
    }
}

#[cfg(test)]
#[expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "one unsafe block makes the calls on buffers the test sized itself"
)]
mod tests {
    use super::*;

    #[test]
    fn borrow_slice_refuses_null_and_a_size_no_slice_can_have() {
        let values = [1_u32, 2, 3];
        // SAFETY: each call is refused before a read, or reads the live `values`.
        unsafe {
            assert_eq!(borrow_slice(values.as_ptr(), 3), Ok(&values[..]));
            assert_eq!(borrow_slice(values.as_ptr(), 2), Ok(&values[..2]));
            assert_eq!(borrow_slice(std::ptr::null::<u32>(), 0), Ok(&[][..]));
            assert_eq!(borrow_slice(values.as_ptr(), 0), Ok(&[][..]));
            assert_eq!(borrow_slice(std::ptr::null::<u32>(), 1), Err(HyphaStatus::InvalidArgument));
            // The byte size overflows `usize`, and is above `isize::MAX` without overflow.
            assert_eq!(
                borrow_slice(values.as_ptr(), usize::MAX),
                Err(HyphaStatus::InvalidArgument)
            );
            let above = isize::MAX as usize / size_of::<u32>() + 1;
            assert_eq!(borrow_slice(values.as_ptr(), above), Err(HyphaStatus::InvalidArgument));
        }
    }

    #[test]
    fn require_disjoint_refuses_a_shared_byte_and_accepts_touching_and_empty_ranges() {
        let buffer = [0_u8; 16];
        let at = |offset: usize| buffer[offset..].as_ptr();
        let rows = [
            // (a offset, a len, b offset, b len, disjoint)
            (0, 4, 4, 4, true),
            (4, 4, 0, 4, true),
            (0, 4, 3, 4, false),
            (3, 4, 0, 4, false),
            (0, 8, 2, 2, false),
            (2, 2, 0, 8, false),
            (0, 4, 0, 4, false),
            (0, 0, 0, 4, true),
            (2, 4, 2, 0, true),
        ];
        for (a, a_len, b, b_len, disjoint) in rows {
            let expected = if disjoint { Ok(()) } else { Err(HyphaStatus::InvalidArgument) };
            assert_eq!(require_disjoint(at(a), a_len, at(b), b_len), expected);
        }
    }
}
