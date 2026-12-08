//! A cycle input on the bus: what the binding view of the last step reports after a run,
//! and which subscriber may become an input source. The capture rules themselves are
//! tested in `hypha_cycle` (`tests/cycle_held_capture.rs`, `tests/cycle_work_budget.rs`).

use hypha_node::cycle::{
    HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, HYPHA_CYCLE_VERDICT_USABLE, HyphaCycleBindingView,
    HyphaCycleInputMode,
};
use hypha_node::safe::{
    self, CallbackAction, Error, HyphaWaitSet, SampleDelivery, SubscriptionHandler,
};

use crate::common::{Bus, MS, cycle, run_until, send, source};

use HyphaCycleInputMode::{Latest, Queued};

/// A 5 ms cycle with one input in `mode` taking `per_step` samples, on a topic whose
/// publisher carries `bound` bytes and whose subscriber is four deep. `values` one-byte
/// samples (or one of `bound` bytes when `values` is 0 and `bound` is set) are sent before
/// the run, which lasts until a step captured all of them.
fn view_after_burst(mode: HyphaCycleInputMode, values: u8, bound: usize) -> HyphaCycleBindingView {
    let bus = Bus::new("burst");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let topic = format!("/{}", hypha_testkit::unique_name("burst"));
    let publisher = bus.publisher(&topic, bound, 0);
    let input = source(set, Some(bus.subscriber(&topic, 4)));
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, &input, mode, usize::from(values).max(1)).expect("an input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    let large = vec![1_u8; bound];
    let frames: Vec<Vec<u8>> = if values == 0 && bound > 0 {
        vec![large]
    } else {
        (1..=values).map(|value| vec![value]).collect()
    };
    for frame in &frames {
        send(&publisher, frame);
    }
    let frame_count = u64::try_from(frames.len()).expect("a few frames");
    let captured = || cycle.steps() > 0 && cycle.binding(0).held.received_total >= frame_count;
    assert!(run_until(set, captured), "the burst was never captured");
    cycle.binding(0)
}

#[test]
fn a_latest_input_holds_the_newest_sample_and_counts_every_one() {
    let view = view_after_burst(Latest, 4, 0);
    assert_eq!(view.health.capture.verdict, HYPHA_CYCLE_VERDICT_USABLE);
    assert_eq!(view.held.received_total, 4, "every sample counts as accepted");
    assert_ne!(view.held.has_held, 0);
    assert_eq!(view.held.held_sequence, 3, "the held sample is the fourth");
    assert_eq!(view.health.overrun_total, 0);
    assert_eq!(view.ok, 1, "a usable required input without supervision is ok");
    assert!(view.age_nanos > 0, "the newest sample has aged");
}

#[test]
fn a_queued_input_keeps_every_sample() {
    assert_eq!(view_after_burst(Queued, 4, 0).held.received_total, 4);
}

#[test]
fn a_frame_of_one_mebibyte_reaches_a_cycle_input() {
    // The history is bounded by samples, not bytes.
    let view = view_after_burst(Latest, 0, 1 << 20);
    assert_eq!(view.health.capture.verdict, HYPHA_CYCLE_VERDICT_USABLE);
    assert_eq!(view.health.capture.sample_count, 1);
    assert_eq!((view.health.overrun_total, view.health.capture.lost_total), (0, 0));
}

#[test]
fn an_input_that_never_arrived_is_not_ok() {
    let bus = Bus::new("never");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let input = source(set, Some(bus.topic(4).2));
    let cycle = cycle(set, 5 * MS);
    cycle.bind(set, &input, Latest, 1).expect("an input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    assert!(run_until(set, || cycle.steps() > 0));
    let never = cycle.binding(0);
    assert_eq!(never.health.capture.verdict, HYPHA_CYCLE_VERDICT_NEVER_ARRIVED);
    assert_eq!(never.ok, 0, "a required input that never arrived is not ok");
}

/// Sixteen samples through a transport four deep, after one that sets the sequence, on a
/// 10 ms cycle with one input in `mode`. The view after the first step past the burst.
fn view_after_overflow(mode: HyphaCycleInputMode) -> HyphaCycleBindingView {
    let bus = Bus::new("overflow");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    let cycle = cycle(set, 10 * MS);
    let per_step = if mode == Queued { 64 } else { 1 };
    cycle.bind(set, &input, mode, per_step).expect("an input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    send(&publisher, &[0]);
    assert!(run_until(set, || cycle.steps() > 0 && cycle.binding(0).held.received_total == 1));
    for sample in 0..16_u8 {
        send(&publisher, &[sample]);
    }
    let before = cycle.steps();
    assert!(run_until(set, || cycle.steps() > before));
    cycle.binding(0)
}

#[test]
fn a_burst_beyond_the_transport_depth_shows_as_overruns_of_a_queued_input() {
    let view = view_after_overflow(Queued);
    assert!(view.held.received_total < 17, "the burst did not exceed the transport: {view:?}");
    assert!(view.health.overrun_total > 0, "sequence gaps must show as overruns: {view:?}");
}

#[test]
fn a_latest_input_is_not_charged_for_superseded_transport_gaps() {
    let view = view_after_overflow(Latest);
    assert_eq!(view.health.overrun_total, 0, "superseded samples are not lost: {view:?}");
    assert_eq!(view.health.capture.sample_count, 1, "a latest input holds one value");
    let newest = view.held.received_total.checked_sub(1);
    assert_eq!(Some(view.held.held_sequence), newest, "the newest sample is held: {view:?}");
}

#[test]
fn a_queued_input_drops_the_oldest_excess_at_the_drain() {
    let bus = Bus::new("drain");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, publisher, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    let cycle = cycle(set, 50 * MS);
    cycle.bind(set, &input, Queued, 2).expect("an input");
    safe::cycle_commit(set, cycle.id).expect("a commit");
    for sample in 1..=4_u8 {
        send(&publisher, &[sample]);
    }
    assert_eq!(safe::cycle_tick(set, cycle.id, 0), CallbackAction::Continue);
    let capture = cycle.binding(0).health.capture;
    assert_eq!(capture.verdict, HYPHA_CYCLE_VERDICT_USABLE);
    assert_eq!((capture.sample_count, capture.backlog_samples), (2, 0));
    assert_eq!(capture.work_limit_drops, 2, "the two oldest went");
}

/// A delivery that does nothing.
struct Ignore;

impl SubscriptionHandler for Ignore {
    fn deliver(&mut self, _: &SampleDelivery<'_>, _: &HyphaWaitSet) -> CallbackAction {
        CallbackAction::Continue
    }
}

#[test]
fn an_input_source_takes_one_unclaimed_subscriber_of_named_topics() {
    let bus = Bus::new("claims");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (_, _, attached) = bus.topic(4);
    safe::waitset_attach_subscription(set, std::sync::Arc::clone(&attached), Box::new(Ignore))
        .expect("an attach");
    let refused =
        safe::input_source_create(set, Some(attached)).map(drop).map_err(|(error, _)| error);
    assert_eq!(refused, Err(Error::InvalidOperation), "an attached subscriber");

    let (_, _, sourced) = bus.topic(4);
    let _input = source(set, Some(std::sync::Arc::clone(&sourced)));
    let attach =
        safe::waitset_attach_subscription(set, std::sync::Arc::clone(&sourced), Box::new(Ignore));
    assert_eq!(attach.map(drop), Err(Error::InvalidOperation), "a source's subscriber");
    let second =
        safe::input_source_create(set, Some(sourced)).map(drop).map_err(|(error, _)| error);
    assert_eq!(second, Err(Error::InvalidOperation), "one source per subscriber");

    let peer = Bus::peer("claims_peer");
    let (_, _, foreign) = peer.topic(4);
    let refused = safe::input_source_create(set, Some(foreign)).map(drop);
    let status = refused.map_err(|(error, _)| error);
    assert_eq!(status, Err(Error::InvalidArgument), "another node's subscriber");

    // A node is known by its identity, not its address: a subscriber that outlives its node
    // stays foreign to a node created after, wherever the allocator puts that node (#689).
    let gone = Bus::peer("claims_gone");
    let (_, _, orphan) = gone.topic(4);
    drop(gone);
    let next = Bus::peer("claims_next");
    let next_lease = next.lease();
    let next_set = next_lease.waitset().expect("the WaitSet");
    let refused = safe::input_source_create(next_set, Some(orphan)).map(drop);
    let status = refused.map_err(|(error, _)| error);
    assert_eq!(status, Err(Error::InvalidArgument), "a subscriber of a dropped node");

    let pattern = bus.subscriber(&format!("/{}/*", hypha_testkit::unique_name("claims")), 4);
    let refused = safe::input_source_create(set, Some(pattern)).map(drop);
    assert_eq!(refused.map_err(|(error, _)| error), Err(Error::InvalidTopic), "a pattern");
}
