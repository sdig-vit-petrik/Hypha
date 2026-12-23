//! The arguments the cycle calls refuse past their first handle (the first is
//! in `argument_preamble.rs`), the handles a refusal leaves with the caller, and one
//! wiring pass of each registration call.

use super::*;
use crate::common::cycle::{bind_input, bind_output, commit, head_size, input_size, state};

#[test]
fn a_cycle_call_refuses_each_null_or_invalid_argument() {
    let rig = Rig::new("cyc_args");
    // SAFETY: the rig's handles are live; every pointer below is a live handle, a local or
    // null, and each call is refused before it reads a null one.
    unsafe {
        let cycle = super::common::cycle::create(rig.waitset, "args", 10_000_000);
        let options =
            HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: 0 };
        let name = c"args_other";
        let (mut out, mut index, mut id) = (ptr::null_mut(), 0_u32, 0_u64);
        let mut head = HyphaCycleState { size: head_size(), ..Default::default() };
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
                "bind input, null options",
                hypha_cycle_bind_input(cycle, rig.subscriber, ptr::null(), &raw mut index),
            ),
            (
                "bind input, a null index",
                hypha_cycle_bind_input(cycle, rig.subscriber, &raw const options, ptr::null_mut()),
            ),
            (
                "bind output, a null publisher",
                hypha_cycle_bind_output(cycle, ptr::null_mut(), 1, &raw mut index),
            ),
            (
                "bind output, a null index",
                hypha_cycle_bind_output(cycle, rig.publisher, 1, ptr::null_mut()),
            ),
            ("state, a null head", hypha_cycle_state(cycle, ptr::null_mut(), ptr::null_mut(), 0)),
            (
                "state, null inputs with room",
                hypha_cycle_state(cycle, &raw mut head, ptr::null_mut(), 1),
            ),
        ];
        for (call, status) in refused {
            assert_eq!(status, HyphaStatus::InvalidArgument, "{call}");
        }
        assert!((out.is_null(), id) == (true, 0), "a refused create writes no handle or id");
        assert!(!crate::common::last_error().is_empty(), "a refusal records its reason");
        hypha_cycle_destroy(cycle);
        hypha_subscriber_destroy(rig.subscriber);
        hypha_publisher_destroy(rig.publisher);
    }
}

#[test]
fn a_refused_bind_leaves_the_handle_with_the_caller_and_writes_the_cleared_index() {
    let rig = Rig::new("cyc_owner");
    // SAFETY: the rig's handles are live; the publisher changes owner only on the accepted bind,
    // and the subscriber never does.
    unsafe {
        let cycle = super::common::cycle::create(rig.waitset, "owner", 10_000_000);
        let unknown =
            HyphaCycleBindingOptions { mode: u32::MAX, max_samples_per_iteration: 1, optional: 0 };
        let mut index = 999_u32;
        let refused =
            hypha_cycle_bind_input(cycle, rig.subscriber, &raw const unknown, &raw mut index);
        assert_eq!((refused, index), (HyphaStatus::InvalidArgument, 0), "an unknown mode");
        index = 999;
        let refused = hypha_cycle_bind_output(cycle, rig.publisher, 0, &raw mut index);
        assert_eq!((refused, index), (HyphaStatus::InvalidArgument, 0), "no message a step");
        // The publisher stayed with the caller: the next bind takes it, and a second is refused.
        assert_eq!(bind_output(cycle, rig.publisher, 1), 0);
        let taken = hypha_cycle_bind_output(cycle, rig.publisher, 1, &raw mut index);
        assert_eq!(taken, HyphaStatus::InvalidState, "the cycle owns the publisher");
        // So did the subscriber, and it stays after an accepted bind too: the cycle has a share.
        assert_eq!(bind_input(cycle, rig.subscriber, HyphaCycleInputMode::Latest, 1), 0);
        let latest =
            HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: 0 };
        index = 999;
        let again =
            hypha_cycle_bind_input(cycle, rig.subscriber, &raw const latest, &raw mut index);
        assert_eq!((again, index), (HyphaStatus::InvalidOperation, 0), "one input reads it");
        commit(cycle);
        hypha_subscriber_destroy(rig.subscriber);
        hypha_cycle_destroy(cycle);
    }
}

#[test]
fn the_state_call_checks_every_size_and_reports_the_count_when_the_room_is_short() {
    let rig = Rig::new("cyc_state");
    // SAFETY: the rig's handles are live; the cycle shares the two subscribers.
    unsafe {
        let (publisher, other) = create_pubsub(rig.node, &format!("/{}", unique("cyc_state2")), 4);
        let cycle = super::common::cycle::create(rig.waitset, "state", 10_000_000);
        bind_input(cycle, rig.subscriber, HyphaCycleInputMode::Latest, 1);
        bind_input(cycle, other, HyphaCycleInputMode::Queued, 2);
        commit(cycle);
        let marked = |size| HyphaInputState { size, age_rejections: 7, ..Default::default() };
        let mut head = HyphaCycleState { size: head_size(), input_count: 99, ..Default::default() };
        let mut inputs = [marked(input_size()), marked(input_size())];

        // Room for one of two: `TooLarge`, the count in the head, no entry written.
        let logged = hypha_log::health().lines_written;
        let short = hypha_cycle_state(cycle, &raw mut head, inputs.as_mut_ptr(), 1);
        assert_eq!((short, head.input_count), (HyphaStatus::TooLarge, 2));
        assert_eq!(head.health, HyphaCycleHealth::default(), "the head is not filled");
        assert!(inputs.iter().all(|input| input.age_rejections == 7), "no entry is written");
        assert!(
            crate::common::last_error().contains("2 inputs"),
            "{}",
            crate::common::last_error()
        );
        // No room at all asks for the count, as the C++ SDK does before every read.
        let probe = hypha_cycle_state(cycle, &raw mut head, ptr::null_mut(), 0);
        assert_eq!((probe, head.input_count), (HyphaStatus::TooLarge, 2));
        // A short room is an answer the caller expects: it is recorded, not logged.
        assert_eq!(hypha_log::health().lines_written, logged, "a short room logs nothing");

        // A size that is not the library's, in the head or in an entry the count reaches, is
        // refused with nothing written; an entry past the count is not read.
        for wrong in [0, head_size().saturating_sub(1), head_size().saturating_add(1)] {
            head.size = wrong;
            let status = hypha_cycle_state(cycle, &raw mut head, inputs.as_mut_ptr(), 2);
            assert_eq!(status, HyphaStatus::InvalidArgument, "head size {wrong}");
        }
        head.size = head_size();
        inputs[1].size = input_size().saturating_add(1);
        let status = hypha_cycle_state(cycle, &raw mut head, inputs.as_mut_ptr(), 2);
        assert_eq!(status, HyphaStatus::InvalidArgument, "the second entry's size");
        assert!(inputs.iter().all(|input| input.age_rejections == 7), "a refusal writes nothing");
        inputs[1].size = input_size();

        // Room for the count: every entry, in binding order, and the head.
        let mut roomy = [marked(input_size()), marked(input_size()), marked(0)];
        let ok = hypha_cycle_state(cycle, &raw mut head, roomy.as_mut_ptr(), 3);
        assert_eq!((ok, head.input_count, head.size), (HyphaStatus::Ok, 2, head_size()));
        assert!(roomy[..2].iter().all(|input| input.age_rejections == 0 && input.has_capture == 0));
        assert_eq!(roomy[2].age_rejections, 7, "an entry past the count is not touched");
        let (read, entries) = state(cycle);
        assert_eq!((read.input_count, entries.len()), (2, 2));
        hypha_cycle_destroy(cycle);
        hypha_subscriber_destroy(rig.subscriber);
        hypha_subscriber_destroy(other);
        hypha_publisher_destroy(publisher);
        hypha_publisher_destroy(rig.publisher);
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

/// The cycle shares the subscriber: the caller destroys its handle before or after the cycle's,
/// and the receiver leaves the topic with the last of the two.
#[test]
fn a_bound_subscriber_is_destroyed_before_or_after_its_cycle() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    for cycle_first in [true, false] {
        let node = create_node(&unique("cyc_input_life"));
        // SAFETY: `node` is live until destroyed below; each handle is destroyed once.
        unsafe {
            let waitset = create_waitset(node);
            let topic = format!("/{}", unique("cyc_input_life"));
            let (publisher, subscriber) = create_pubsub(node, &topic, 4);
            let readers = || {
                let mut count = 99;
                let counted = hypha_publisher_subscriber_count(publisher, &raw mut count);
                assert_eq!(counted, HyphaStatus::Ok);
                count
            };
            let cycle = super::common::cycle::create(waitset, "life", 10_000_000);
            bind_input(cycle, subscriber, HyphaCycleInputMode::Latest, 1);
            if cycle_first {
                hypha_cycle_destroy(cycle);
                assert_eq!(readers(), 1, "the caller's handle keeps the receiver");
                hypha_subscriber_destroy(subscriber);
            } else {
                hypha_subscriber_destroy(subscriber);
                assert_eq!(readers(), 1, "the cycle keeps the receiver");
                hypha_cycle_destroy(cycle);
            }
            assert_eq!(readers(), 0, "the last owner is gone");
            hypha_publisher_destroy(publisher);
            hypha_node_destroy(node);
        }
    }
}

/// The test begin of a step reports a handle it cannot reach as a refusal.
#[test]
fn a_tick_of_a_null_cycle_is_refused() {
    // SAFETY: null is the argument under test; the call reads nothing through it.
    let opened = unsafe { cycle_tick_open(ptr::null_mut(), 0) };
    assert_eq!(opened.map(|_| ()), Err(HyphaStatus::InvalidArgument));
    // SAFETY: as above.
    let closed = unsafe { cycle_tick_close(ptr::null_mut(), 1, HyphaStatus::Ok) };
    assert_eq!(closed, HyphaStatus::InvalidArgument);
}

/// A step answered with a status gives the run that status.
#[test]
fn a_step_answered_with_a_status_gives_the_run_that_status() {
    let rig = Rig::new("cyc_tick_answer");
    // SAFETY: the rig's handles are live; the cycle is destroyed once.
    unsafe {
        let cycle = super::common::cycle::create(rig.waitset, "tick_answer", 10_000_000);
        commit(cycle);
        let answered = crate::common::cycle::tick(cycle, |_, _| HyphaStatus::Panic);
        assert_eq!(answered, HyphaStatus::Panic);
        hypha_cycle_destroy(cycle);
        hypha_publisher_destroy(rig.publisher);
        hypha_subscriber_destroy(rig.subscriber);
    }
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
        let mut head = HyphaCycleState { size: head_size(), ..Default::default() };
        let counted = hypha_cycle_state(cycle, &raw mut head, ptr::null_mut(), 0);
        assert_eq!(counted, HyphaStatus::Ok, "a handle of a gone WaitSet reads its last state");
        assert_eq!(cycle_tick_close(cycle, 1, HyphaStatus::Ok), HyphaStatus::InvalidState);
        hypha_cycle_destroy(cycle);
    }
}

/// A cycle input reads a named topic: a pattern subscriber is refused with `InvalidTopic`, and
/// the reason names the pattern.
#[test]
fn an_input_over_a_pattern_subscriber_is_refused() {
    let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let node = create_node(&unique("cyc_pattern"));
    let pattern = format!("/{}/**", unique("cyc_pattern"));
    let topic = crate::common::c_text(&pattern);
    let md5 = c"d9d213e8c146065ec958333c617eb1a6";
    let options = HyphaSubscriberOptions {
        depth: 4,
        no_publisher_warning_after_nanos: 0,
        ..Default::default()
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

        let cycle = super::common::cycle::create(waitset, "pattern", 10_000_000);
        let latest =
            HyphaCycleBindingOptions { mode: 0, max_samples_per_iteration: 1, optional: 0 };
        let mut index = 999;
        let refused = hypha_cycle_bind_input(cycle, subscriber, &raw const latest, &raw mut index);
        assert_eq!((refused, index), (HyphaStatus::InvalidTopic, 0));
        assert!(crate::common::last_error().contains(&pattern), "{}", crate::common::last_error());
        hypha_cycle_destroy(cycle);
        hypha_subscriber_destroy(subscriber);
        hypha_node_destroy(node);
    }
}
