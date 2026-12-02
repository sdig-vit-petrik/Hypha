//! Fed service servers and clients on `HyphaStepCycle`.

use std::os::raw::{c_char, c_void};

use hypha_node::safe::{CallOutcome, FedAnswer, HyphaStepCycle, RequestState};
use hypha_node::status::{Error, HyphaStatus};

use crate::boundary::try_guard;
use crate::boundary::{borrow_bytes, borrow_str, handle_mut, handle_ref, read_in, write_out};
use crate::service::{HyphaServiceDesc, declaration};

/// A delivered request no step has read yet.
pub const HYPHA_STEP_REQUEST_QUEUED: u32 = 0;
/// A step read the request and deferred it; it has no answer yet.
pub const HYPHA_STEP_REQUEST_DEFERRED: u32 = 1;
/// Answered with a response: the bytes are the encoded response.
pub const HYPHA_STEP_REQUEST_REPLIED: u32 = 2;
/// Refused (`refuse()`, left unanswered by the step that read it, a response above the
/// bound): the bytes are the reason.
pub const HYPHA_STEP_REQUEST_REFUSED: u32 = 3;
/// The step that held it failed; its client reads `ServerLost`: the bytes are the reason.
pub const HYPHA_STEP_REQUEST_FAILED: u32 = 4;

/// What became of a delivered request, borrowed for the callback.
#[repr(C)]
pub struct HyphaStepRequestState {
    /// One of the `HYPHA_STEP_REQUEST_*` states.
    pub state: u32,
    /// The response or the reason, as `state` says; null and 0 for none.
    pub bytes: *const u8,
    /// Bytes of `bytes`.
    pub bytes_len: usize,
    /// The framework time the answer carries: that of the step it left after, or of the
    /// answer of a deferred request given outside a step. 0 without an answer.
    pub answered_nanos: i64,
}

/// Receives what became of one request, with the caller's context.
pub type HyphaStepRequestStateCallback =
    Option<extern "C" fn(state: *const HyphaStepRequestState, context: *mut c_void)>;

/// Receives one call a client sent: its encoded request, `len` bytes, and its stamp.
pub type HyphaStepSentCallback =
    Option<extern "C" fn(request: *const u8, len: usize, sent_nanos: i64, context: *mut c_void)>;

/// Bind the server (`client` 0) or the client (`client` 1) that `desc` describes to `cycle`.
/// `*out_index` receives its index among servers or clients, from zero.
///
/// `InvalidArgument`: null argument, malformed declaration or table.
///
/// # Safety
/// `cycle` is live; `desc` is readable with its texts; `out_index` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_bind_service(
    cycle: *mut HyphaStepCycle,
    desc: *const HyphaServiceDesc,
    client: u8,
    out_index: *mut u32,
) -> HyphaStatus {
    try_guard(|| {
        unsafe { write_out(out_index, 0) }?;
        let cycle = unsafe { handle_mut(cycle) }?;
        let desc = unsafe { read_in(desc) }?;
        let decl = unsafe { declaration(&desc) }?;
        let index =
            if client == 0 { cycle.bind_server(&decl)? } else { cycle.bind_client(&decl)? };
        unsafe { write_out(out_index, index) }
    })
}

/// Deliver the encoded `request` (`len` bytes) from `client_node` to server `server`, sent at
/// `sent_nanos` when `stamped` is 1, or just before the next step when 0. `*out_id` receives
/// the request's id for `hypha_step_cycle_request_state`.
///
/// # Safety
/// `cycle` is live; `request` holds `len` bytes (null when 0); `client_node` holds
/// `client_node_len` bytes; `out_id` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_deliver_request(
    cycle: *mut HyphaStepCycle,
    server: u32,
    request: *const u8,
    len: usize,
    client_node: *const c_char,
    client_node_len: usize,
    sent_nanos: i64,
    stamped: u8,
    out_id: *mut u64,
) -> HyphaStatus {
    try_guard(|| {
        unsafe { write_out(out_id, u64::MAX) }?;
        let cycle = unsafe { handle_mut(cycle) }?;
        let request = if len == 0 { &[][..] } else { unsafe { borrow_bytes(request, len) }? };
        let client = unsafe { borrow_str(client_node, client_node_len) }?;
        let stamp = (stamped != 0).then_some(sent_nanos);
        let id = cycle.deliver_request(server, request, client, stamp)?;
        unsafe { write_out(out_id, id) }
    })
}

/// Give the oldest call in flight of client `client` its `outcome` (`HYPHA_CALL_ANSWERED`,
/// `_REFUSED`, `_TIMEOUT`, `_NO_SERVER`, `_SERVER_LOST`, `_NOT_SENT`).
///
/// # Safety
/// `cycle` is live; `bytes` holds `len` bytes (null when 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_feed_call(
    cycle: *mut HyphaStepCycle,
    client: u32,
    outcome: u32,
    bytes: *const u8,
    len: usize,
    stamp_nanos: i64,
    stamped: u8,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_mut(cycle) }?;
        let data = if len == 0 { &[][..] } else { unsafe { borrow_bytes(bytes, len) }? };
        let outcome = outcome_of(outcome, data)?;
        let stamp = (stamped != 0).then_some(stamp_nanos);
        cycle.feed_call(client, outcome, stamp)?;
        Ok(())
    })
}

/// Call `on_state` with what became of request `id` of server `server`. The bytes are borrowed
/// for the callback only.
///
/// # Safety
/// `cycle` is live; `on_state` is callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_request_state(
    cycle: *const HyphaStepCycle,
    server: u32,
    id: u64,
    on_state: HyphaStepRequestStateCallback,
    context: *mut c_void,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_ref(cycle) }?;
        let on_state = on_state.ok_or(Error::InvalidArgument)?;
        let state = cycle.request_state(server, id)?;
        let (code, slice, answered_nanos): (u32, &[u8], i64) = match &state {
            RequestState::Queued => (HYPHA_STEP_REQUEST_QUEUED, &[], 0),
            RequestState::Deferred => (HYPHA_STEP_REQUEST_DEFERRED, &[], 0),
            RequestState::Answered(FedAnswer::Replied(b), at) => {
                (HYPHA_STEP_REQUEST_REPLIED, b, *at)
            }
            RequestState::Answered(FedAnswer::Refused(r), at) => {
                (HYPHA_STEP_REQUEST_REFUSED, r.as_bytes(), *at)
            }
            RequestState::Answered(FedAnswer::Failed(r), at) => {
                (HYPHA_STEP_REQUEST_FAILED, r.as_bytes(), *at)
            }
        };
        let ptr = if slice.is_empty() { std::ptr::null() } else { slice.as_ptr() };
        let view = HyphaStepRequestState {
            state: code,
            bytes: ptr,
            bytes_len: slice.len(),
            answered_nanos,
        };
        on_state(&raw const view, context);
        Ok(())
    })
}

/// Call `on_call` for each call client `client` sent after the last step, in call order.
///
/// # Safety
/// `cycle` is live; `on_call` is callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_cycle_sent_calls(
    cycle: *const HyphaStepCycle,
    client: u32,
    on_call: HyphaStepSentCallback,
    context: *mut c_void,
) -> HyphaStatus {
    try_guard(|| {
        let cycle = unsafe { handle_ref(cycle) }?;
        let on_call = on_call.ok_or(Error::InvalidArgument)?;
        for sent in cycle.sent_calls(client)? {
            let ptr =
                if sent.request.is_empty() { std::ptr::null() } else { sent.request.as_ptr() };
            on_call(ptr, sent.request.len(), sent.stamp, context);
        }
        Ok(())
    })
}

fn outcome_of(code: u32, bytes: &[u8]) -> Result<CallOutcome, Error> {
    let text = || std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| Error::InvalidArgument);
    match code {
        crate::HYPHA_CALL_ANSWERED => Ok(CallOutcome::Answered(bytes.to_vec())),
        crate::HYPHA_CALL_REFUSED => Ok(CallOutcome::Refused(text()?)),
        crate::HYPHA_CALL_TIMEOUT => Ok(CallOutcome::Timeout(text()?)),
        crate::HYPHA_CALL_NO_SERVER => Ok(CallOutcome::NoServer(text()?)),
        crate::HYPHA_CALL_SERVER_LOST => Ok(CallOutcome::ServerLost(text()?)),
        crate::HYPHA_CALL_NOT_SENT => Ok(CallOutcome::NotSent(text()?)),
        _ => Err(Error::InvalidArgument),
    }
}
