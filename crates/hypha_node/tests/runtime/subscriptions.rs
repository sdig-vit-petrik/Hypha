//! One subscriber has one delivery style: a `WaitSet` attachment or owning receives. The
//! second claim is refused and changes nothing. That a refused C attach fills no id is tested
//! once for every refusal in `hypha_ffi/tests/waitset_attach_entry.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_node::safe::{self, CallbackAction, Error, SubscriberSettings};

use crate::common::step::attach_subscription;
use crate::common::{Bus, MS, receive, run, send};

#[test]
fn a_subscriber_keeps_the_delivery_style_it_was_first_used_with() {
    let bus = Bus::new("delivery_style");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    // Read by hand: it still receives, and refuses an attach.
    let (_, publisher, by_hand) = bus.topic(4);
    send(&publisher, &[7]);
    assert_eq!(receive(&by_hand).map(|frame| frame.0), Some(vec![7]));
    let refused = safe::waitset_attach_subscription(set, Arc::clone(&by_hand));
    assert_eq!(refused, Err(Error::InvalidOperation), "a read subscriber refuses an attach");
    // Attached: it refuses an owning receive, which consumes nothing.
    let (_, publisher, attached) = bus.topic(4);
    let deliveries = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&deliveries);
    let attachment = attach_subscription(set, Arc::clone(&attached), move |_| {
        counted.fetch_add(1, Ordering::SeqCst);
        CallbackAction::Continue
    });
    send(&publisher, &[7]);
    let receive = safe::subscriber_receive(&attached).map(|sample| sample.is_some());
    assert_eq!(receive, Err(Error::InvalidOperation));
    run(set, 100 * MS);
    assert_eq!(deliveries.load(Ordering::SeqCst), 1, "the refused receive consumed nothing");
    // One WaitSet attaches it once; after a detach it attaches again.
    let twice = safe::waitset_attach_subscription(set, Arc::clone(&attached));
    assert_eq!(twice, Err(Error::InvalidState), "a second attach to one WaitSet");
    safe::waitset_detach(set, attachment).expect("a detach");
    attach_subscription(set, attached, |_| CallbackAction::Continue);
}

/// A subscriber of a pattern has no listener, so no sample of it could wake a run: a wake on
/// its data is refused.
#[test]
fn a_data_wake_of_a_pattern_subscriber_is_refused() {
    let bus = Bus::new("data_wake_pattern");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let pattern = bus.subscriber(&format!("/{}/*", hypha_testkit::unique_name("pattern")), 4);
    let refused = safe::waitset_attach_data_wake(set, &[&pattern]);
    assert_eq!(refused, Err(Error::InvalidArgument));
}

#[test]
fn a_reader_of_one_stream_refuses_a_pattern_and_a_stream_that_does_not_exist() {
    let bus = Bus::new("stream_reader");
    let settings = || SubscriberSettings { depth: 4, no_publisher_warning_after_nanos: 0 };
    let pattern = safe::subscribe_stream(&bus.node, "/stream_reader/*", 1, settings());
    assert_eq!(pattern.map(drop), Err(Error::InvalidTopic));
    let absent = safe::subscribe_stream(&bus.node, "/stream_reader/none", 1, settings());
    assert_eq!(absent.map(drop), Err(Error::NotAvailable));
}
