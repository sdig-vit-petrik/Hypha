//! The C ABI wrappers of what an application says of its node: the state a step returns or a
//! node without a cycle sets (#964), and the declared checks (#819).

use std::os::raw::c_char;

use crate::HyphaStatus;
use crate::boundary::{borrow_str, handle_ref, try_guard, write_out};
use crate::cycle::with_step;
use crate::value_types::HyphaCheckDeclaration;
use hypha_node::HyphaStep;
use hypha_node::safe::{
    CheckDeclaration, Freshness, HyphaNode, SetLevel, StateLevel, emission_set_state,
    node_check_declare, node_check_release, node_check_set, node_checks_tick, node_set_state,
};

/// Say that the state of the node is `level` (0 `READY`, 1 `WAITING`, 2 `DEGRADED`) for
/// `reason`, as the step `step` returns it. It counts once the step completes, and the last call
/// of a step counts; a step that makes none leaves its cycle `WAITING`. `~/state` carries the
/// worst state of the node's cycles, and no input and no check changes it. A reason is at most
/// 256 bytes, a longer one cut and ended in `...`; null with a zero length is no reason. It is
/// copied. `InvalidArgument`, with nothing changed: a level above 2, a null reason with a
/// length, a reason that is not UTF-8, or a token that names no step. `InvalidState`: a token
/// that is not open on this thread.
///
/// # Safety
/// `reason` is null or points to `reason_len` readable bytes. The token is checked.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_step_set_state(
    step: HyphaStep,
    level: u8,
    reason: *const c_char,
    reason_len: usize,
) -> HyphaStatus {
    try_guard("hypha_step_set_state", || {
        let level = StateLevel::from_code(level).ok_or(HyphaStatus::InvalidArgument)?;
        // SAFETY: `reason` is null or `reason_len` readable bytes (`# Safety` of this function).
        let reason = unsafe { optional_text(reason, reason_len) }?;
        with_step(step, |_, emission| emission_set_state(emission, level, reason))
    })
}

/// Set the state of `node`, which has no cycle, to `level` for `reason`, both as
/// `hypha_step_set_state` takes them. It holds until the next call; until the first the node is
/// `WAITING`. Any thread may call it. `InvalidState`: the node has a cycle, whose step returns
/// the state. `InvalidArgument`, with nothing changed: a null `node`, a level above 2, a null
/// reason with a length or a reason that is not UTF-8.
///
/// # Safety
/// `node` is live. `reason` is null or points to `reason_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_set_state(
    node: *const HyphaNode,
    level: u8,
    reason: *const c_char,
    reason_len: usize,
) -> HyphaStatus {
    try_guard("hypha_node_set_state", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        let level = StateLevel::from_code(level).ok_or(HyphaStatus::InvalidArgument)?;
        // SAFETY: `reason` is null or `reason_len` readable bytes (`# Safety` of this function).
        let reason = unsafe { optional_text(reason, reason_len) }?;
        node_set_state(session, level, reason)?;
        Ok(())
    })
}

/// Declare one check of `node`: a named fact of the application (the device answers, the
/// fix is held), which `~/state` carries in `hypha_msgs/NodeState.checks`, judged by its
/// freshness rule. `*out_id` receives the id that [`hypha_node_check_set`] takes.
///
/// `declaration.size` is `sizeof(HyphaCheckDeclaration)`. `freshness` is 0 every step (of the
/// cycle named in `cycle`), 1 silence (`silence_nanos` above zero, no cycle) or 2 holds (no
/// cycle). A name is 1 to 128 bytes of `[a-z0-9_/]`, a description at most 128 bytes; at most
/// 64 checks. `InvalidArgument`: a null `node`, `declaration` or `out_id`, a size other than
/// the struct's, a null text with a length, text that is not UTF-8, a bad name or description,
/// an unknown rule, a rule that does not fit, or a name declared before. `TooLarge`: a 65th
/// check. A refusal declares nothing and records its reason for `hypha_last_error`. The texts
/// are copied; the caller keeps them. No check changes the state of the node.
///
/// # Safety
/// `node` is live. `declaration` is null or readable, its texts pointing to as many readable
/// bytes as their lengths say. `out_id` is null or a writable `uint32_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_check_declare(
    node: *const HyphaNode,
    declaration: *const HyphaCheckDeclaration,
    out_id: *mut u32,
) -> HyphaStatus {
    try_guard("hypha_node_check_declare", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        // SAFETY: `declaration` is null or readable (`# Safety` of this function).
        let given = unsafe { declaration.as_ref() }.ok_or(HyphaStatus::InvalidArgument)?;
        if usize::try_from(given.size).ok() != Some(size_of::<HyphaCheckDeclaration>()) {
            return Err(HyphaStatus::InvalidArgument);
        }
        // SAFETY: each text points to as many readable bytes as its length (`# Safety` of this
        // function); so for the three below.
        let name = unsafe { optional_text(given.name, given.name_len) }?;
        // SAFETY: as above.
        let description = unsafe { optional_text(given.description, given.description_len) }?;
        // SAFETY: as above.
        let cycle = unsafe { optional_text(given.cycle, given.cycle_len) }?;
        let freshness = match given.freshness {
            0 => Freshness::EveryStep,
            1 => Freshness::Silence { nanos: given.silence_nanos },
            2 => Freshness::Holds,
            _ => return Err(HyphaStatus::InvalidArgument),
        };
        let declaration = CheckDeclaration {
            name: name.to_owned(),
            description: description.to_owned(),
            freshness,
            cycle: cycle.to_owned(),
        };
        let id = node_check_declare(session, declaration)?;
        // SAFETY: `out_id` is null or a writable `uint32_t` (`# Safety` of this function).
        unsafe { write_out(out_id, id) }
    })
}

/// Set the check `id` of `node` to `level` (0 `OK`, 1 `WARN`, 2 `ERROR`) with `message`, at
/// most 256 bytes, a longer one cut and ended in `...`. Within one step of an every-step check
/// the worst level wins. `STALE` is the framework's verdict and cannot be set.
/// `InvalidArgument`: a null `node`, an id `node` did not return, a level above 2, a null
/// message with a length or a message that is not UTF-8. The message is copied.
///
/// # Safety
/// `node` is live. `message` is null or points to `message_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_check_set(
    node: *const HyphaNode,
    id: u32,
    level: u8,
    message: *const c_char,
    message_len: usize,
) -> HyphaStatus {
    try_guard("hypha_node_check_set", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        // SAFETY: `message` is null or `message_len` readable bytes (`# Safety` of this function).
        let message = unsafe { optional_text(message, message_len) }?;
        let level = match level {
            0 => SetLevel::Ok,
            1 => SetLevel::Warn,
            2 => SetLevel::Error,
            _ => return Err(HyphaStatus::InvalidArgument),
        };
        node_check_set(session, id, level, message)?;
        Ok(())
    })
}

/// The owner of the check `id` of `node` is gone: the check is `STALE`, "owner destroyed",
/// from now on. `InvalidArgument`: a null `node` or an id `node` did not return.
///
/// # Safety
/// `node` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_check_release(node: *const HyphaNode, id: u32) -> HyphaStatus {
    try_guard("hypha_node_check_release", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        node_check_release(session, id)?;
        Ok(())
    })
}

/// The node's report tick, once a second: log the state of the node and each check whose
/// verdict changed since the tick before. Call it whether or not anyone reads `~/state`.
/// `InvalidArgument`: a null `node`.
///
/// # Safety
/// `node` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_checks_tick(node: *const HyphaNode) -> HyphaStatus {
    try_guard("hypha_node_checks_tick", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        node_checks_tick(session);
        Ok(())
    })
}

/// `len` bytes of text; null is the empty text for a length of zero.
///
/// # Safety
/// `bytes` is null or points to `len` readable bytes.
unsafe fn optional_text<'a>(bytes: *const c_char, len: usize) -> Result<&'a str, HyphaStatus> {
    if len == 0 {
        return Ok("");
    }
    // SAFETY: `bytes` is null or points to `len` readable bytes (`# Safety` of this function).
    unsafe { borrow_str(bytes, len) }
}
