//! The arguments the cycle and source calls refuse past their first handle (the first is
//! in `argument_preamble.rs`), the handles a refusal leaves with the caller, and one
//! wiring pass of each registration call.

use super::*;
use crate::common::cycle::{bind_input, bind_output, commit, source};

#[test]
fn a_cycle_call_refuses_each_null_or_invalid_argument() {
    let rig = Rig::new("cyc_args");
    // SAFETY: the rig's handles are live; every pointer below is a live handle, a local or
    // null, and each call is refused before it reads a null one.
    unsafe {
        let input = source(rig.waitset, rig.subscriber);
        let cycle = super::common::cycle::create(rig.waitset, "args", 10_000_000);
        let options =
            HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: 0 };
        let name = c"args_other";
        let (mut out, mut index, mut id) = (ptr::null_mut(), 0_u32, 0_u64);
        let mut health = HyphaCycleHealth::default();
        let refused = [
            (
                "create, a null name",
                hypha_cycle_create(rig.waitset, ptr::null(), 4, 1, &raw mut out, &raw mut id),
            ),
            (
                "create, a null out",
                hypha_cycle_create(rig.waitset, name.as_ptr(), 10, 1, ptr::null_mut(), &raw mut id),
            ),
            (
                "create, a null id",
                hypha_cycle_create(
                    rig.waitset,
                    name.as_ptr(),
                    10,
                    1,
                    &raw mut out,
                    ptr::null_mut(),
                ),
            ),
            (
                "create, an empty name",
                hypha_cycle_create(rig.waitset, name.as_ptr(), 0, 1, &raw mut out, &raw mut id),
            ),
            ("class flag past one", hypha_cycle_set_class_based(cycle, 2)),
            (
                "bind input, a null source",
                hypha_cycle_bind_input(cycle, ptr::null_mut(), &raw const options, &raw mut index),
            ),
            (
                "bind input, null options",
                hypha_cycle_bind_input(cycle, input, ptr::null(), &raw mut index),
            ),
            (
                "bind input, a null index",
                hypha_cycle_bind_input(cycle, input, &raw const options, ptr::null_mut()),
            ),
            (
                "bind output, a null publisher",
                hypha_cycle_bind_output(cycle, ptr::null_mut(), 1, &raw mut index),
            ),
            (
                "bind output, a null index",
                hypha_cycle_bind_output(cycle, rig.publisher, 1, ptr::null_mut()),
            ),
            ("health, a null out", hypha_cycle_health(cycle, ptr::null_mut())),
            ("binding, a null out", hypha_cycle_binding(cycle, 0, ptr::null_mut())),
            (
                "source, a null out",
                hypha_input_source_create(rig.waitset, ptr::null_mut(), ptr::null_mut()),
            ),
        ];
        for (call, status) in refused {
            assert_eq!(status, HyphaStatus::InvalidArgument, "{call}");
        }
        assert!((out.is_null(), id) == (true, 0), "a refused create writes no handle or id");
        assert!(!crate::common::last_error().is_empty(), "a refusal records its reason");
        assert_eq!(hypha_cycle_health(cycle, &raw mut health), HyphaStatus::Ok);
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(hypha_input_source_destroy(input), HyphaStatus::Ok);
        hypha_publisher_destroy(rig.publisher);
    }
}

#[test]
fn a_refused_bind_leaves_the_handle_with_the_caller_and_writes_the_cleared_index() {
    let rig = Rig::new("cyc_owner");
    // SAFETY: the rig's handles are live; the publisher changes owner only on the accepted bind.
    unsafe {
        let input = source(rig.waitset, rig.subscriber);
        let cycle = super::common::cycle::create(rig.waitset, "owner", 10_000_000);
        let unknown =
            HyphaCycleBindingOptions { mode: u32::MAX, max_samples_per_iteration: 1, optional: 0 };
        let mut index = 999_u32;
        let refused = hypha_cycle_bind_input(cycle, input, &raw const unknown, &raw mut index);
        assert_eq!((refused, index), (HyphaStatus::InvalidArgument, 0), "an unknown mode");
        index = 999;
        let refused = hypha_cycle_bind_output(cycle, rig.publisher, 0, &raw mut index);
        assert_eq!((refused, index), (HyphaStatus::InvalidArgument, 0), "no message a step");
        // The publisher stayed with the caller: the next bind takes it, and a second is refused.
        assert_eq!(bind_output(cycle, rig.publisher, 1), 0);
        let taken = hypha_cycle_bind_output(cycle, rig.publisher, 1, &raw mut index);
        assert_eq!(taken, HyphaStatus::InvalidState, "the cycle owns the publisher");
        assert_eq!(bind_input(cycle, input, HyphaCycleInputMode::Latest, 1), 0);
        commit(cycle);
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
        assert_eq!(hypha_input_source_destroy(input), HyphaStatus::Ok);
    }
}

#[test]
fn the_c_binding_options_map_to_the_plain_ones_and_a_mode_or_flag_that_is_none_is_refused() {
    use hypha_node::HyphaCycleInputMode as Plain;
    let options =
        |mode, optional| HyphaCycleBindingOptions { mode, max_samples_per_iteration: 3, optional };
    for (mode, plain) in [(0, Plain::Latest), (1, Plain::Queued), (2, Plain::Newest)] {
        let mapped = hypha_node::HyphaCycleBindingOptions::try_from(options(mode, 1));
        let mapped = mapped.expect("a mode of the C enum");
        assert_eq!(
            (mapped.mode, mapped.max_samples_per_iteration, mapped.optional),
            (plain, 3, true)
        );
    }
    let mapped = hypha_node::HyphaCycleBindingOptions::try_from(options(0, 0));
    assert!(!mapped.expect("a latest binding").optional);
    let unknown = hypha_node::HyphaCycleBindingOptions::try_from(options(3, 0));
    assert_eq!(unknown, Err(HyphaStatus::InvalidArgument));
    let flag = hypha_node::HyphaCycleBindingOptions::try_from(options(0, 7));
    assert_eq!(flag, Err(HyphaStatus::InvalidArgument), "a flag is 0 or 1");
}

#[test]
fn a_source_is_destroyed_before_or_after_its_waitset() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = create_node(&unique("cyc_source_life"));
    // SAFETY: `node` is live until destroyed below; each source is destroyed once.
    unsafe {
        let waitset = create_waitset(node);
        let before = source(waitset, ptr::null_mut());
        let after = source(waitset, ptr::null_mut());
        assert_eq!(hypha_input_source_destroy(before), HyphaStatus::Ok);
        // The node's destruction destroys its `WaitSet`; the caller's source handle stays,
        // and a destroyed `WaitSet` runs nothing, so the destroy is not refused.
        hypha_node_destroy(node);
        assert_eq!(hypha_input_source_destroy(after), HyphaStatus::Ok);
    }
}

/// The test begin of a step reports a handle it cannot reach as a refusal.
#[test]
fn a_tick_of_a_null_cycle_is_refused() {
    // SAFETY: null is the argument under test; the call reads nothing through it.
    let opened = unsafe { cycle_tick_open(ptr::null_mut(), 0) };
    assert_eq!(opened.map(|_| ()), Err(HyphaStatus::InvalidArgument));
}

/// A handle outlives its node: the cycle goes with its `WaitSet`, every call but the destroy
/// refuses, and the destroy frees the handle.
#[test]
fn a_cycle_handle_outlives_its_node_and_its_destroy_only_frees_it() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = create_node(&unique("cyc_handle_life"));
    // SAFETY: `node` is live until destroyed below; the handle is destroyed once.
    unsafe {
        let waitset = create_waitset(node);
        let cycle = super::common::cycle::create(waitset, "outlived", 10_000_000);
        hypha_node_destroy(node);
        assert_eq!(hypha_cycle_commit(cycle), HyphaStatus::InvalidState, "the WaitSet is gone");
        assert!(crate::common::last_error().contains("gone"), "{}", crate::common::last_error());
        let mut health = HyphaCycleHealth::default();
        assert_eq!(hypha_cycle_health(cycle, &raw mut health), HyphaStatus::Ok);
        assert_eq!(hypha_cycle_destroy(cycle), HyphaStatus::Ok);
    }
}

/// A cycle input reads a named topic: a source over a pattern subscriber is refused with
/// `InvalidTopic`, writes no handle, and the subscriber stays with the caller.
#[test]
fn a_source_over_a_pattern_subscriber_is_refused_and_the_subscriber_stays_the_callers() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = create_node(&unique("cyc_pattern"));
    let pattern = format!("/{}/**", unique("cyc_pattern"));
    let topic = crate::common::c_text(&pattern);
    let md5 = c"d9d213e8c146065ec958333c617eb1a6";
    let options = HyphaSubscriberOptions {
        depth: 4,
        no_publisher_warning_after_nanos: 0,
        qos: HyphaQos::default(),
    };
    // SAFETY: `node` is live until destroyed below; the text arguments are live C strings.
    unsafe {
        let waitset = create_waitset(node);
        let mut subscriber = ptr::null_mut();
        let created = hypha_subscribe_typed(
            node,
            topic.as_ptr(),
            topic.as_bytes().len(),
            c"std_msgs/Data".as_ptr(),
            "std_msgs/Data".len(),
            md5.as_ptr(),
            32,
            ptr::null(),
            0,
            &raw const options,
            &raw mut subscriber,
        );
        assert_eq!(created, HyphaStatus::Ok);

        let mut input = ptr::NonNull::dangling().as_ptr();
        let refused = hypha_input_source_create(waitset, subscriber, &raw mut input);
        assert_eq!(refused, HyphaStatus::InvalidTopic);
        assert!(input.is_null(), "a refusal writes the cleared handle");
        assert!(crate::common::last_error().contains(&pattern), "{}", crate::common::last_error());
        // The caller still owns the subscriber: its destroy is the only release.
        hypha_subscriber_destroy(subscriber);
        hypha_node_destroy(node);
    }
}
