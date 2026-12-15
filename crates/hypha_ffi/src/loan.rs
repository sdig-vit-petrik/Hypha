//! The C ABI wrappers of `hypha_node::loan`.

use crate::HyphaStatus;
#[cfg(feature = "testing")]
use crate::boundary::handle_mut;
use crate::boundary::try_guard;
use crate::boundary::{handle_ref, take_box, write_out};
use hypha_node::safe::{HyphaLoan, HyphaPublisher, loan_send, publisher_loan_frame};
#[cfg(feature = "testing")]
use hypha_node::safe::{loan_shrink, publisher_reserve_frame};

/// Borrow a payload buffer of `payload_size` bytes for one sample.
///
/// On `Ok`, `*out` is the loan and `*out_payload` points to exactly `payload_size`
/// writable bytes, valid until the loan is sent or dropped; both are null on any other
/// status. The caller owns the loan and releases it with `hypha_loan_send` or
/// `hypha_loan_drop`. A null `publisher`, `out` or `out_payload` is `InvalidArgument`.
/// `InvalidState` once the node that made the publisher was destroyed
/// (`hypha_node_destroy`): nothing is sent on a node that has left the bus.
///
/// # Safety
/// `publisher` must come from `hypha_publish`. `out` and `out_payload` each
/// point to one writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_publisher_loan_frame(
    publisher: *mut HyphaPublisher,
    payload_size: usize,
    out: *mut *mut HyphaLoan,
    out_payload: *mut *mut u8,
) -> HyphaStatus {
    try_guard("hypha_publisher_loan_frame", || {
        // SAFETY: `publisher` is null or a live handle that nothing writes during the call (`#
        // Safety` of this function).
        let endpoint = unsafe { handle_ref(publisher) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: `out_payload` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_payload, std::ptr::null_mut()) }?;
        let mut held = publisher_loan_frame(endpoint, payload_size)?;
        let payload = held.payload_mut().ok_or(HyphaStatus::InvalidState)?.as_mut_ptr();
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(Box::new(held))) }?;
        // SAFETY: `out_payload` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_payload, payload) }
    })
}

/// Borrow a payload buffer as `hypha_publisher_loan_frame` does, for a loan the caller may
/// ask for again: a refusal takes no sequence number, so subscribers count no lost frame.
///
/// `PoolExhausted` when the pool has no free buffer, `LoanLimit` when the publisher's
/// callers hold all its loans (send or drop one, then ask again); every other status, the
/// outputs and the safety rules are those of `hypha_publisher_loan_frame`. The bytes are
/// zeros. The C++ typed loan of `testing::Publisher<M>::loan` uses it; the function exists
/// in a build with the `testing` feature only.
///
/// # Safety
/// As `hypha_publisher_loan_frame`.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_publisher_reserve_frame(
    publisher: *mut HyphaPublisher,
    payload_size: usize,
    out: *mut *mut HyphaLoan,
    out_payload: *mut *mut u8,
) -> HyphaStatus {
    try_guard("hypha_publisher_reserve_frame", || {
        // SAFETY: `publisher` is null or a live handle that nothing writes during the call
        // (`# Safety` of this function).
        let endpoint = unsafe { handle_ref(publisher) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: `out_payload` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_payload, std::ptr::null_mut()) }?;
        let mut held = publisher_reserve_frame(endpoint, payload_size)?;
        let payload = held.payload_mut().ok_or(HyphaStatus::InvalidState)?.as_mut_ptr();
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(Box::new(held))) }?;
        // SAFETY: `out_payload` is null or writable storage for one value (`# Safety` of this
        // function).
        unsafe { write_out(out_payload, payload) }
    })
}

/// Shorten a loan to its first `payload_size` bytes before it is sent, for a message
/// that came out shorter than the bytes it reserved.
///
/// The bytes kept stay where they are, and the payload pointer from
/// `hypha_publisher_loan_frame` stays valid; subscribers receive `payload_size` bytes.
/// The slot keeps its size in the pool; the frame header's `payload_len` carries the
/// shorter length, and the CRC covers exactly those bytes. A null `loan` and a `payload_size` longer than the
/// loan are `InvalidArgument`, and the loan is unchanged. It may be called more than once. The
/// function exists in a build with the `testing` feature only.
///
/// # Safety
/// `loan` must come from `hypha_publisher_loan_frame` and not yet be sent or dropped.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_loan_shrink(
    loan: *mut HyphaLoan,
    payload_size: usize,
) -> HyphaStatus {
    try_guard("hypha_loan_shrink", || {
        // SAFETY: `loan` is null or a live handle that nothing else touches during the call (`#
        // Safety` of this function).
        let held = unsafe { handle_mut(loan) }?;
        loan_shrink(held, payload_size)?;
        Ok(())
    })
}

/// Send a filled loan. The loan is released whatever the result.
///
/// The framework send time is `framework_sent_nanos` when it is zero or more, else
/// framework time on the calling thread: the time of the cycle step or the replayed
/// callback that sends, else the framework clock. A null `loan` returns `InvalidArgument`.
/// `InvalidState`, and nothing sent, once the publisher's node was destroyed.
///
/// # Safety
/// `loan` must come from `hypha_publisher_loan_frame` and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_loan_send(
    loan: *mut HyphaLoan,
    framework_sent_nanos: i64,
) -> HyphaStatus {
    try_guard("hypha_loan_send", || {
        // SAFETY: `loan` is null or a handle this library made with `Box::into_raw`, and the caller
        // gives it up here (`# Safety` of this function).
        let held = unsafe { take_box(loan) }.ok_or(HyphaStatus::InvalidArgument)?;
        loan_send(*held, framework_sent_nanos)?;
        Ok(())
    })
}

/// Release a loan without sending it, as when serialisation fails. Null is allowed.
///
/// # Safety
/// `loan` must come from `hypha_publisher_loan_frame` and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_loan_drop(loan: *mut HyphaLoan) {
    // SAFETY: `loan` is null or a handle this library made with `Box::into_raw`, and the caller
    // gives it up here (`# Safety` of this function).
    drop(unsafe { take_box(loan) });
}
