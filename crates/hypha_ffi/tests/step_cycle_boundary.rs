#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The optional outputs and empty payloads of the step-harness input calls: a null
//! `out_silence_nanos` or `out_view` is not written, a payload of length zero may have a
//! null pointer, and an action nothing defines is refused.

use std::ptr::{null, null_mut};

use hypha_ffi::*;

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

    let mut view = HyphaCycleBindingView::default();
    let status = unsafe {
        hypha_step_cycle_set_input(cycle, 0, HYPHA_STEP_SET_STALE, null(), 0, &raw mut view)
    };
    assert_eq!(status, HyphaStatus::Ok);
    assert_eq!(view.ok, 0, "a stale input is not ok for its node");

    let unknown = unsafe { hypha_step_cycle_set_input(cycle, 0, 99, null(), 0, &raw mut view) };
    assert_eq!(unknown, HyphaStatus::InvalidArgument);
    unsafe { hypha_step_cycle_destroy(cycle) };
}
