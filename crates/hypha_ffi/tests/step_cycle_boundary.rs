#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The optional outputs and empty payloads of the step-harness input calls: a null
//! `out_silence_nanos` or `out_view` is not written, a payload of length zero may have a
//! null pointer, and an action nothing defines is refused.

use std::ptr::{null, null_mut};

use hypha_ffi::*;

/// A `HyphaInputState` with its `size` set, as a caller passes it.
#[expect(clippy::cast_possible_truncation, reason = "the struct is a few hundred bytes")]
fn sized_state() -> HyphaInputState {
    HyphaInputState { size: size_of::<HyphaInputState>() as u32, ..Default::default() }
}

/// A step cycle with one untimed input: an empty port name, so no configuration is needed.
fn cycle_with_input() -> *mut HyphaStepCycle {
    let mut cycle = null_mut();
    assert_eq!(unsafe { hypha_step_cycle_create(null(), 0, &raw mut cycle) }, HyphaStatus::Ok);
    let spec = HyphaStepInputSpec {
        options: HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: 0 },
        port_name: c"".as_ptr(),
        port_name_len: 0,
        from_param: 0,
        optional_topic: 0,
        unsupervised: 0,
    };
    let (mut index, mut enabled) = (u32::MAX, 0_u8);
    let bound = unsafe {
        hypha_step_cycle_bind_input(cycle, &raw const spec, &raw mut index, &raw mut enabled)
    };
    assert_eq!((bound, index, enabled), (HyphaStatus::Ok, 0, 1));
    cycle
}

#[test]
fn a_delivery_writes_the_silence_only_when_asked_and_takes_an_empty_payload_without_data() {
    let cycle = cycle_with_input();
    let empty = HyphaStepPayload { data: null(), len: 0 };
    let bytes = [1_u8, 2];
    let full = HyphaStepPayload { data: bytes.as_ptr(), len: bytes.len() };
    let payloads = [empty, full];

    let mut silence = -1_i64;
    let status = unsafe {
        hypha_step_cycle_deliver_input(
            cycle,
            0,
            payloads.as_ptr(),
            payloads.len(),
            5,
            &raw mut silence,
        )
    };
    assert_eq!((status, silence), (HyphaStatus::Ok, 0), "an untimed input has no limit");

    let status = unsafe {
        hypha_step_cycle_deliver_input(cycle, 0, payloads.as_ptr(), payloads.len(), 6, null_mut())
    };
    assert_eq!(status, HyphaStatus::Ok, "the answer is optional");

    let status = unsafe { hypha_step_cycle_deliver_input(cycle, 0, null(), 1, 7, null_mut()) };
    assert_eq!(status, HyphaStatus::InvalidArgument, "a count needs payloads");

    // A count whose payload array no slice can hold is refused before any read.
    let status = unsafe {
        hypha_step_cycle_deliver_input(cycle, 0, payloads.as_ptr(), usize::MAX, 8, null_mut())
    };
    assert_eq!(status, HyphaStatus::InvalidArgument, "an oversized count");
    let status = unsafe {
        hypha_step_cycle_set_input(
            cycle,
            0,
            HYPHA_STEP_SET_USABLE,
            payloads.as_ptr(),
            usize::MAX,
            null_mut(),
        )
    };
    assert_eq!(status, HyphaStatus::InvalidArgument, "an oversized count");
    unsafe { hypha_step_cycle_destroy(cycle) };
}

#[test]
fn a_direct_input_action_writes_its_view_only_when_asked_and_refuses_an_unknown_action() {
    let cycle = cycle_with_input();
    let actions = [
        HYPHA_STEP_SET_STALE,
        HYPHA_STEP_SET_NEVER_ARRIVED,
        HYPHA_STEP_SET_STAGNANT,
        HYPHA_STEP_SET_NOT_STAGNANT,
    ];
    for action in actions {
        let status = unsafe { hypha_step_cycle_set_input(cycle, 0, action, null(), 0, null_mut()) };
        assert_eq!(status, HyphaStatus::Ok, "action {action} without a view");
    }

    let mut view = sized_state();
    let status = unsafe {
        hypha_step_cycle_set_input(cycle, 0, HYPHA_STEP_SET_STALE, null(), 0, &raw mut view)
    };
    assert_eq!(status, HyphaStatus::Ok);
    assert_eq!((view.has_capture, view.capture.ok), (1, 0), "a stale input is not ok");

    // A wrong size is refused before the action is applied: the input stays stale.
    let mut unsized_view = HyphaInputState::default();
    let refused = unsafe {
        hypha_step_cycle_set_input(
            cycle,
            0,
            HYPHA_STEP_SET_NEVER_ARRIVED,
            null(),
            0,
            &raw mut unsized_view,
        )
    };
    assert_eq!(refused, HyphaStatus::InvalidArgument);
    assert_eq!(unsized_view, HyphaInputState::default(), "nothing written");

    let unknown = unsafe { hypha_step_cycle_set_input(cycle, 0, 99, null(), 0, &raw mut view) };
    assert_eq!(unknown, HyphaStatus::InvalidArgument);
    unsafe { hypha_step_cycle_destroy(cycle) };
}

/// A step cycle with one output of two messages a step.
fn cycle_with_output() -> *mut HyphaStepCycle {
    let mut cycle = null_mut();
    assert_eq!(unsafe { hypha_step_cycle_create(null(), 0, &raw mut cycle) }, HyphaStatus::Ok);
    let spec = HyphaStepOutputSpec {
        max_messages_per_step: 2,
        port_name: c"".as_ptr(),
        port_name_len: 0,
        from_param: 0,
        optional_topic: 0,
    };
    let (mut index, mut enabled) = (u32::MAX, 0_u8);
    let bound = unsafe {
        hypha_step_cycle_bind_output(cycle, &raw const spec, &raw mut index, &raw mut enabled)
    };
    assert_eq!((bound, index, enabled), (HyphaStatus::Ok, 0, 1));
    cycle
}

/// Stage `bytes` on output 0 of the open step `step`.
fn emit(step: HyphaStep, bytes: &[u8]) {
    let mut payload = null_mut();
    let reserved = unsafe { hypha_cycle_emission_reserve(step, 0, bytes.len(), &raw mut payload) };
    assert_eq!(reserved, HyphaStatus::Ok);
    if !bytes.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), payload, bytes.len()) };
    }
    assert_eq!(unsafe { hypha_cycle_emission_commit(step) }, HyphaStatus::Ok);
}

#[test]
fn a_step_is_named_by_its_token_from_begin_to_end_and_its_sent_messages_are_views() {
    let cycle = cycle_with_output();
    let (mut step, mut at_deadline) = (0_u64, 9_u8);
    let began =
        unsafe { hypha_step_cycle_begin(cycle, 1_000_000, &raw mut step, &raw mut at_deadline) };
    assert_eq!((began, at_deadline), (HyphaStatus::Ok, 0));
    assert_ne!(step, 0, "a token is never zero");
    let (mut second, mut flag) = (0_u64, 0_u8);
    let again = unsafe { hypha_step_cycle_begin(cycle, 2_000_000, &raw mut second, &raw mut flag) };
    assert_eq!((again, second), (HyphaStatus::InvalidState, 0), "one step at a time");

    emit(step, &[1, 2, 3]);
    emit(step, &[]);
    assert_eq!(unsafe { hypha_step_cycle_end(cycle, step + 1, 0) }, HyphaStatus::InvalidArgument);
    assert_eq!(unsafe { hypha_step_cycle_end(cycle, step, 0) }, HyphaStatus::Ok);
    assert_eq!(unsafe { hypha_step_cycle_end(cycle, step, 0) }, HyphaStatus::InvalidState);
    let mut view = sized_state();
    let stale = unsafe { hypha_cycle_image_binding(step, 0, &raw mut view) };
    assert_eq!(stale, HyphaStatus::InvalidState, "an ended step has no views");

    let mut count = 9_usize;
    assert_eq!(unsafe { hypha_step_cycle_sent_count(cycle, 0, &raw mut count) }, HyphaStatus::Ok);
    assert_eq!(count, 2);
    let mut message = HyphaStepPayload { data: null(), len: 9 };
    let read = unsafe { hypha_step_cycle_sent_message(cycle, 0, 0, &raw mut message) };
    assert_eq!(read, HyphaStatus::Ok);
    assert_eq!(unsafe { std::slice::from_raw_parts(message.data, message.len) }, [1, 2, 3]);
    let read = unsafe { hypha_step_cycle_sent_message(cycle, 0, 1, &raw mut message) };
    assert_eq!((read, message.data.is_null(), message.len), (HyphaStatus::Ok, true, 0));
    let past = unsafe { hypha_step_cycle_sent_message(cycle, 0, 2, &raw mut message) };
    assert_eq!((past, message.len), (HyphaStatus::InvalidArgument, 0));

    // A status that is no status ends the step too, as a failure: it sends nothing.
    let mut next = 0_u64;
    assert_eq!(
        unsafe { hypha_step_cycle_begin(cycle, 3_000_000, &raw mut next, &raw mut flag) },
        HyphaStatus::Ok
    );
    emit(next, &[7]);
    assert_eq!(unsafe { hypha_step_cycle_end(cycle, next, 12_345) }, HyphaStatus::InvalidArgument);
    assert_eq!(unsafe { hypha_step_cycle_sent_count(cycle, 0, &raw mut count) }, HyphaStatus::Ok);
    assert_eq!(count, 0);

    // A failed step sends nothing, and reports the failure it ended with.
    let mut failed = 0_u64;
    assert_eq!(
        unsafe { hypha_step_cycle_begin(cycle, 4_000_000, &raw mut failed, &raw mut flag) },
        HyphaStatus::Ok
    );
    emit(failed, &[8]);
    let ended = unsafe { hypha_step_cycle_end(cycle, failed, HyphaStatus::Panic as i32) };
    assert_eq!(ended, HyphaStatus::Panic);
    assert_eq!(unsafe { hypha_step_cycle_sent_count(cycle, 0, &raw mut count) }, HyphaStatus::Ok);
    assert_eq!(count, 0);
    unsafe { hypha_step_cycle_destroy(cycle) };
}

/// A step ends on the cycle that began it and on no other; destroying a cycle ends its open
/// step, whose token then names no step.
#[test]
fn a_step_ends_only_on_its_own_cycle_and_a_destroy_ends_the_step() {
    let (first, second) = (cycle_with_output(), cycle_with_output());
    let (mut step, mut at_deadline) = (0_u64, 0_u8);
    let began =
        unsafe { hypha_step_cycle_begin(first, 1_000_000, &raw mut step, &raw mut at_deadline) };
    assert_eq!(began, HyphaStatus::Ok);
    assert_eq!(unsafe { hypha_step_cycle_end(second, step, 0) }, HyphaStatus::InvalidArgument);
    unsafe { hypha_step_cycle_destroy(first) };
    let mut view = sized_state();
    let ended = unsafe { hypha_cycle_image_binding(step, 0, &raw mut view) };
    assert_eq!(ended, HyphaStatus::InvalidState, "the destroy ended the step");
    unsafe { hypha_step_cycle_destroy(second) };
}

/// An output of no message a step is refused, and its index and flag read zero.
#[test]
fn an_output_of_no_message_a_step_is_refused() {
    let mut cycle = null_mut();
    assert_eq!(unsafe { hypha_step_cycle_create(null(), 0, &raw mut cycle) }, HyphaStatus::Ok);
    let spec = HyphaStepOutputSpec {
        max_messages_per_step: 0,
        port_name: c"".as_ptr(),
        port_name_len: 0,
        from_param: 0,
        optional_topic: 0,
    };
    let (mut index, mut enabled) = (u32::MAX, 9_u8);
    let bound = unsafe {
        hypha_step_cycle_bind_output(cycle, &raw const spec, &raw mut index, &raw mut enabled)
    };
    assert_eq!((bound, index, enabled), (HyphaStatus::InvalidArgument, 0, 0));
    unsafe { hypha_step_cycle_destroy(cycle) };
}
