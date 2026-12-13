//! Endpoint option builders for publishers and subscribers.

use hypha_sdk::{PayloadCapacity, PublisherOptions, SubscriberOptions};

#[test]
fn publisher_defaults_are_the_restrictive_shape() {
    let options = PublisherOptions::default();

    assert!(!options.latch, "a publisher must not retain history unless asked");
    assert_eq!(options.max_payload, PayloadCapacity::default());
}

#[test]
fn each_publisher_setter_changes_only_its_own_field() {
    let base = PublisherOptions::default();

    assert!(base.clone().latched().latch);
    assert!(base.clone().with_latch(true).latch);
    assert!(!base.clone().with_latch(false).latch);
    assert_eq!(base.clone().latched().max_payload, base.max_payload);
}

/// The default depth is 0, which the transport reads as the default queue of 32, as in C
/// and C++.
#[test]
fn a_default_subscriber_keeps_the_default_queue() {
    assert_eq!(SubscriberOptions::default().depth, 0);
}

#[test]
fn the_subscriber_depth_setter_sets_the_depth() {
    assert_eq!(SubscriberOptions::default().keeping(8).depth, 8);
}
