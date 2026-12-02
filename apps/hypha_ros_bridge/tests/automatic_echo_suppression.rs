//! Echo suppression for automatic same-name bridging.

#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

use hypha_ros_bridge::automatic::{RecentSample, RecentSamples};

fn sample(topic: &str, stamp_nanos: u64, bytes: &[u8]) -> RecentSample {
    RecentSample { topic: topic.into(), stamp_nanos, bytes: bytes.to_vec() }
}

#[test]
fn a_republished_frame_is_recognised_from_what_the_wire_reports() {
    let mut recent = RecentSamples::new(8);
    recent.remember(sample("/legacy/text", 42, &[1, 2, 3]));

    assert!(recent.take("/legacy/text", 42, &[1, 2, 3]));
    assert!(recent.is_empty(), "a matched frame must be released");
}

#[test]
fn a_matched_frame_is_taken_only_once() {
    let mut recent = RecentSamples::new(8);
    recent.remember(sample("/legacy/text", 42, &[1, 2, 3]));

    assert!(recent.take("/legacy/text", 42, &[1, 2, 3]));
    assert!(
        !recent.take("/legacy/text", 42, &[1, 2, 3]),
        "a second identical frame is new traffic, not the same echo"
    );
}

#[test]
fn a_foreign_frame_is_never_suppressed() {
    let mut recent = RecentSamples::new(8);
    recent.remember(sample("/legacy/text", 42, &[1, 2, 3]));

    assert!(!recent.take("/other/topic", 42, &[1, 2, 3]), "a different topic must pass");
    assert!(!recent.take("/legacy/text", 43, &[1, 2, 3]), "a different timestamp must pass");
    assert!(!recent.take("/legacy/text", 42, &[9, 9, 9]), "a different payload must pass");
    assert_eq!(recent.len(), 1, "no failed match may consume the entry");
}

#[test]
fn the_filter_never_grows_past_its_limit() {
    let mut recent = RecentSamples::new(4);
    for index in 0..16_u64 {
        recent.remember(sample("/legacy/text", index, &[1]));
    }

    assert_eq!(recent.len(), 4);
    assert!(!recent.take("/legacy/text", 0, &[1]), "the oldest entries are replaced");
    assert!(recent.take("/legacy/text", 15, &[1]), "the newest entry is kept");
}

#[test]
fn a_matched_frame_releases_its_payload() {
    let mut recent = RecentSamples::new(256);
    for index in 0..64_u64 {
        recent.remember(sample("/legacy/text", index, &[7; 32]));
    }
    for index in 0..64_u64 {
        assert!(recent.take("/legacy/text", index, &[7; 32]));
    }

    assert!(recent.is_empty(), "matched frames must not stay held after the echo arrives");
}

/// A frame the bridge forwarded from ROS is recognised when the bus hands it back (#228):
/// what the bridge remembers and what its follower reads must be the same stamp.
#[test]
fn a_frame_the_bridge_published_is_recognised_when_the_bus_hands_it_back() {
    use hypha_sdk::{BusNode, StreamFollower, StreamListings, StreamSelector};
    use std::time::{Duration, Instant};
    hypha_testkit::set_env("HYPHA_DOMAIN", format!("t_{}_echo", std::process::id()));
    let topic = format!("/{}", hypha_testkit::unique_name("echo"));
    let bus = BusNode::new(&hypha_testkit::unique_name("echo_bridge")).expect("bus node");
    let mut publisher = bus
        .publish_raw(&topic, "std_msgs/UInt8", "7c8164229e7d2c17eb95e9231617fdee", "uint8 data\n")
        .expect("publisher");
    let mut follower = StreamFollower::new(vec![topic.clone()], StreamSelector::default(), 8);
    let mut listings = StreamListings::new(&bus).expect("listings");
    let mut recent = RecentSamples::new(8);
    // The stamp the bridge takes at ROS receive, on the framework clock.
    let stamp = u64::try_from(hypha_sdk::clock::now_nanos()).expect("a stamp");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sent = false;
    let mut recognised = None;
    while recognised.is_none() && Instant::now() < deadline {
        let listing = listings.list(&bus).expect("a listing");
        follower.apply(&bus, &listing).expect("followed");
        if !sent {
            sent = recent.publish_remembered(&mut publisher, sample(&topic, stamp, &[5]));
            assert!(sent, "the bus refused the publish");
        }
        if let Some(received) = follower.next_sample().expect("a read") {
            let identity = received.identity().expect("an identity");
            let bytes = received.bytes().expect("a payload");
            recognised = Some((recent.take_echo(&identity, bytes), format!("{identity:?}")));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (matched, identity) = recognised.expect("the follower read nothing within 10 s");
    assert!(
        matched,
        "the bridge's own frame was not recognised: {identity}, remembered stamp {stamp}"
    );
}
