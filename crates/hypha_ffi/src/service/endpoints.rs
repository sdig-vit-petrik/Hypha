//! The C ABI of service clients and servers: create, call, status, answer, defer, destroy.

use std::os::raw::c_void;

use hypha_node::HyphaCallbackResult;
use hypha_node::safe::{
    Answer, CallDone, CallResult, HyphaClient, HyphaNode, HyphaRequest, HyphaServer, RequestView,
    ServeHandler,
};
use hypha_node::status::HyphaStatus;
use hypha_node::waitset::HyphaContextRelease;

use super::{
    Context, HYPHA_ANSWER_REFUSE, HYPHA_ANSWER_REPLY, HyphaCallDoneCallback, HyphaCallResult,
    HyphaClientStatus, HyphaRequestView, HyphaServeCallback, HyphaServiceDesc, declaration,
};
use crate::boundary::{
    borrow_bytes, handle_mut, handle_ref, read_in, require_non_null, take_box, try_guard, write_out,
};

struct CDone {
    function: extern "C" fn(*const HyphaCallResult, *mut c_void) -> HyphaCallbackResult,
    context: Context,
}

impl CallDone for CDone {
    fn done(self: Box<Self>, result: &CallResult) -> hypha_node::safe::CallbackAction {
        let pointer = self.context.pointer;
        hypha_node::safe::CallbackAction::from(deliver_result(self.function, result, pointer))
    }
}

/// Call `function` with the C view of `result` and `context`.
pub(super) fn deliver_result(
    function: extern "C" fn(*const HyphaCallResult, *mut c_void) -> HyphaCallbackResult,
    result: &CallResult,
    context: *mut c_void,
) -> HyphaCallbackResult {
    let description = result.outcome.to_string();
    let response = result.outcome.response();
    let view = HyphaCallResult {
        outcome: result.outcome.code(),
        response: response.map_or(std::ptr::null(), <[u8]>::as_ptr),
        response_len: response.map_or(0, <[u8]>::len),
        description: description.as_ptr().cast(),
        description_len: description.len(),
        sent_nanos: result.sent_nanos,
        done_nanos: result.done_nanos,
    };
    function(&raw const view, context)
}

/// Create the client `desc` describes. A server need not exist. It is attached to the
/// node's `WaitSet`, whose run delivers its outcomes; create it before the run.
///
/// `InvalidArgument`, `InvalidTopic`, `QosMismatch`, `InvalidState`: as for
/// `hypha_service_server_create`; `ResourceLimit`: the stream's clients of this kind are
/// at their limit (a tool node takes one of three slots of its own).
///
/// # Safety
/// `node` is live; `desc` is readable with its texts; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_service_client_create(
    node: *mut HyphaNode,
    desc: *const HyphaServiceDesc,
    out: *mut *mut HyphaClient,
) -> HyphaStatus {
    try_guard(|| {
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        let desc = unsafe { read_in(desc) }?;
        if node.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        let decl = unsafe { declaration(&desc) }?;
        let shared = unsafe { crate::waitset::share_node(node) };
        let client = hypha_node::safe::service_client_create(&shared, &decl, false)?;
        unsafe { write_out(out, Box::into_raw(Box::new(client))) }
    })
}

/// Destroy a client. The outcomes of its calls in flight are dropped uncalled, and their
/// contexts released. Null does nothing.
///
/// # Safety
/// `client` is null or comes from `hypha_service_client_create`, used no more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_service_client_destroy(client: *mut HyphaClient) {
    if let Some(client) = unsafe { take_box(client) } {
        hypha_node::safe::service_client_destroy(*client);
    }
}

/// Call with the encoded `request`. `status` receives `HYPHA_CALL_SENT`: `done` runs once
/// with the outcome, on the `WaitSet` thread at a later turn. Or `HYPHA_CALL_BUSY` (the
/// client has its limit of calls in flight) or `HYPHA_CALL_TOO_LARGE` (the request is above
/// the bound): nothing is sent and `done` is not called. `release` runs once with `context`
/// in every case. `InvalidArgument`: a null argument.
///
/// # Safety
/// `client` is live; `request` points to `len` readable bytes (null when `len` is 0);
/// `status` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_client_call(
    client: *const HyphaClient,
    request: *const u8,
    len: usize,
    done: HyphaCallDoneCallback,
    context: *mut c_void,
    release: HyphaContextRelease,
    status: *mut u32,
) -> HyphaStatus {
    let context = Context { pointer: context, release };
    try_guard(|| {
        let client = unsafe { handle_ref(client) }?;
        let function = done.ok_or(HyphaStatus::InvalidArgument)?;
        require_non_null(status)?;
        let request = if len == 0 { &[][..] } else { unsafe { borrow_bytes(request, len) }? };
        let called =
            hypha_node::safe::client_call(client, request, Box::new(CDone { function, context }))?;
        unsafe { write_out(status, called.code()) }
    })
}

/// Read whether a live server of the client's stream exists now. Any thread may call it.
///
/// # Safety
/// `client` is live; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_client_status(
    client: *const HyphaClient,
    out: *mut HyphaClientStatus,
) -> HyphaStatus {
    try_guard(|| {
        let client = unsafe { handle_ref(client) }?;
        let status = hypha_node::safe::client_status(client);
        unsafe { write_out(out, HyphaClientStatus { ready: u8::from(status.ready) }) }
    })
}

struct CServe {
    function: extern "C" fn(*const HyphaRequestView, *mut c_void) -> HyphaCallbackResult,
    context: Context,
}

impl ServeHandler for CServe {
    fn serve(
        &mut self,
        request: &mut HyphaRequest,
        view: &RequestView<'_>,
    ) -> hypha_node::safe::CallbackAction {
        let view = HyphaRequestView {
            request: std::ptr::from_mut(request),
            payload: view.payload.as_ptr(),
            payload_len: view.payload.len(),
            client_node: view.client_node.as_ptr().cast(),
            client_node_len: view.client_node.len(),
        };
        hypha_node::safe::CallbackAction::from((self.function)(
            &raw const view,
            self.context.pointer,
        ))
    }
}

/// Create the server `desc` describes and attach it to the node's `WaitSet`, whose run
/// calls `serve` with `context` for each request. Create it before the run. `release`
/// runs once with `context`: when the server is destroyed, or at once on a refusal.
///
/// `InvalidArgument`: a null argument, text that is not UTF-8, a policy with a name of
/// length 0 and a field that is not 0, or a port with no table (the
/// reason names the stanza to add); `InvalidTopic`: an invalid service name;
/// `ResourceLimit`: a live node serves the name (the reason names it); `QosMismatch`: the
/// service exists with another policy; `InvalidState`: during a run. `hypha_last_error`
/// gives the reason of each.
///
/// # Safety
/// `node` is live; `desc` is readable with its texts; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_service_server_create(
    node: *mut HyphaNode,
    desc: *const HyphaServiceDesc,
    serve: HyphaServeCallback,
    context: *mut c_void,
    release: HyphaContextRelease,
    out: *mut *mut HyphaServer,
) -> HyphaStatus {
    let context = Context { pointer: context, release };
    try_guard(|| {
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        let function = serve.ok_or(HyphaStatus::InvalidArgument)?;
        let desc = unsafe { read_in(desc) }?;
        if node.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        let decl = unsafe { declaration(&desc) }?;
        let shared = unsafe { crate::waitset::share_node(node) };
        let handler = Box::new(CServe { function, context });
        let server = hypha_node::safe::service_serve(&shared, &decl, handler)?;
        unsafe { write_out(out, Box::into_raw(Box::new(server))) }
    })
}

/// Destroy a server: every request it holds ends (their clients read `ServerLost`, and a
/// deferred request's later answer is `Disconnected`), and its handler's context is
/// released. Null does nothing.
///
/// # Safety
/// `server` is null or comes from `hypha_service_server_create`, used no more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_service_server_destroy(server: *mut HyphaServer) {
    if let Some(server) = unsafe { take_box(server) } {
        hypha_node::safe::service_server_destroy(*server);
    }
}

/// Answer `request`: `kind` `HYPHA_ANSWER_REPLY` with the encoded response in `bytes`, or
/// `HYPHA_ANSWER_REFUSE` with the reason. A request is answered once, from the handler or,
/// deferred, from any thread; afterwards it is answered whatever the status.
///
/// `InvalidState`: answered or deferred already; `TooLarge`: a response above the bound
/// (the client is refused with the sizes); `Disconnected`: the client or the server is
/// gone; `InvalidArgument`: a null argument, another kind, a reason that is not UTF-8.
///
/// # Safety
/// `request` is the handler's request during its call, or a live deferred one; `bytes`
/// points to `len` readable bytes (it may be null when `len` is 0).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_request_answer(
    request: *mut HyphaRequest,
    kind: u32,
    bytes: *const u8,
    len: usize,
) -> HyphaStatus {
    try_guard(|| {
        let request = unsafe { handle_mut(request) }?;
        let bytes = if len == 0 { &[][..] } else { unsafe { borrow_bytes(bytes, len) }? };
        let answer = match kind {
            HYPHA_ANSWER_REPLY => Answer::Reply(bytes),
            HYPHA_ANSWER_REFUSE => Answer::Refuse(
                std::str::from_utf8(bytes).map_err(|_| HyphaStatus::InvalidArgument)?,
            ),
            _ => return Err(HyphaStatus::InvalidArgument),
        };
        Ok(hypha_node::safe::request_answer(request, answer)?)
    })
}

/// Take the handler's `request` over, to answer later from any thread: `out` receives the
/// deferred request, which `hypha_request_destroy` releases. The handler's request is then
/// answered. `InvalidState`: answered, deferred already, or itself a deferred request.
///
/// # Safety
/// `request` is the handler's request during its call; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_request_defer(
    request: *mut HyphaRequest,
    out: *mut *mut HyphaRequest,
) -> HyphaStatus {
    try_guard(|| {
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        let request = unsafe { handle_mut(request) }?;
        let deferred = hypha_node::safe::request_defer(request)?;
        unsafe { write_out(out, Box::into_raw(deferred)) }
    })
}

/// Release a deferred request. One still unanswered is refused, and counted and logged
/// once per server. Any thread may call it. Null does nothing.
///
/// # Safety
/// `request` is null or comes from `hypha_request_defer`, used no more.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_request_destroy(request: *mut HyphaRequest) {
    drop(unsafe { take_box(request) });
}
