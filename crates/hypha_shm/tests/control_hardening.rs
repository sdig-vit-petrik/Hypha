//! Regression tests for schema concurrency, ghost-stream rollback, and input validation
//! (#764, #767, #768, #776, #777, #778).
#![cfg(test)]

use std::sync::{Arc, Barrier};
use std::time::Duration;

use hypha_core::port::dispatch::{AttachmentId, Dispatcher, EventOutcome, Progression, Trigger};
use hypha_core::port::{
    PayloadCapacity, PortError, QosPolicy, QosRequest, SchemaSelector, TopicSpec,
};
use hypha_shm::{Transport, lookup_schema};
use hypha_testkit::unique_name;
use hypha_wire::frame::FrameMetadata;

fn md5(data_type: &str, definition: &str) -> String {
    hypha_msgdef::md5::md5_from_definition(data_type, definition).expect("md5")
}

/// Failed declared subscribe (`depth > max_depth`) and failed publish (`Segment::prepare`)
/// leave no empty ghost stream on disk (#764).
#[test]
fn failed_subscribe_and_publish_leave_no_ghost_stream() {
    let run = unique_name("no_ghost");
    let transport = Transport::with_name(&run).expect("transport");
    let observer = Transport::with_name(&format!("{run}_obs")).expect("observer");

    // 1. Failed declared subscribe (depth > max_depth).
    let topic_a = format!("/{run}/sub");
    let pol_a = QosPolicy::new("pol_a", 2, 4, 4);
    let bad_sub = TopicSpec::new(&topic_a)
        .with_type("std_msgs/String")
        .with_qos(QosRequest::Declared(pol_a))
        .keeping(16);
    assert_eq!(transport.subscribe(&bad_sub).err(), Some(PortError::ResourceLimit));
    assert!(observer.list_service_ports().expect("list").iter().all(|s| s.name != topic_a));
    // A different policy now succeeds because no ghost stream stamped the topic.
    let pol_b = QosPolicy::new("pol_b", 2, 4, 16);
    let _pub_b = transport
        .publish(
            &TopicSpec::new(&topic_a)
                .with_type("std_msgs/String")
                .with_qos(QosRequest::Declared(pol_b)),
        )
        .expect("later publisher with different policy succeeds");

    // 2. Failed publish (impossible bounded payload size).
    let topic_b = format!("/{run}/pub");
    let huge = TopicSpec::new(&topic_b)
        .with_type("std_msgs/String")
        .with_qos(QosRequest::Declared(QosPolicy::new("huge", 1, 2, 4)))
        .with_payload_capacity(PayloadCapacity::Bounded(usize::MAX / 2));
    assert_eq!(transport.publish(&huge).err(), Some(PortError::ResourceLimit));
    assert!(observer.list_service_ports().expect("list").iter().all(|s| s.name != topic_b));
}

/// Concurrent publish/drop of two schemas on one topic never fails with `Backend(3)` (#767).
#[test]
fn concurrent_two_schemas_on_one_topic_never_race_schema_directory() {
    let run = unique_name("schema_flat_race");
    let topic = format!("/{run}");
    let def_a = "string data\n";
    let md5_a = md5("std_msgs/String", def_a);
    let def_b = "int32 data\n";
    let md5_b = md5("std_msgs/Int32", def_b);

    std::thread::scope(|scope| {
        for tid in 0..6 {
            let topic = topic.clone();
            let (dtype, hash, def) = if tid % 2 == 0 {
                ("std_msgs/String", md5_a.clone(), def_a)
            } else {
                ("std_msgs/Int32", md5_b.clone(), def_b)
            };
            let node = format!("{run}_{tid}");
            scope.spawn(move || {
                let transport = Transport::with_name(&node).expect("transport");
                let spec =
                    TopicSpec::new(&topic).with_type(dtype).with_md5(&hash).with_definition(def);
                for _ in 0..60 {
                    let publisher = transport.publish(&spec).expect("publish must not fail");
                    drop(publisher);
                }
            });
        }
    });
}

/// Concurrent empty-definition and full-definition publishers never overwrite the full
/// schema record with an empty file (#768).
#[test]
fn empty_definition_never_clobbers_full_schema_record_under_concurrency() {
    let run = unique_name("schema_no_clobber");
    let def = "string data\n";
    let hash = md5("std_msgs/String", def);

    for round in 0..100 {
        let topic = format!("/{run}/{round}");
        let empty = TopicSpec::new(&topic).with_type("std_msgs/String").with_md5(&hash);
        let full = TopicSpec::new(&topic)
            .with_type("std_msgs/String")
            .with_md5(&hash)
            .with_definition(def);
        let barrier = Arc::new(Barrier::new(2));
        let (p1, p2) = std::thread::scope(|scope| {
            let b1 = Arc::clone(&barrier);
            let b2 = Arc::clone(&barrier);
            let n1 = format!("{run}_a_{round}");
            let n2 = format!("{run}_b_{round}");
            let h1 = scope.spawn(move || {
                let t = Transport::with_name(&n1).expect("t1");
                b1.wait();
                let p = t.publish(&empty).expect("empty pub");
                (t, p)
            });
            let h2 = scope.spawn(move || {
                let t = Transport::with_name(&n2).expect("t2");
                b2.wait();
                let p = t.publish(&full).expect("full pub");
                (t, p)
            });
            (h1.join().expect("h1"), h2.join().expect("h2"))
        });
        assert!(
            lookup_schema(&topic, SchemaSelector::Md5(hash.clone()), Duration::ZERO)
                .expect("lookup")
                .is_some(),
            "round {round}: full schema record was clobbered by empty writer"
        );
        drop((p1, p2));
    }
}

/// Overlong, NUL-containing, and CR-containing node names are rejected up front (#776).
#[test]
fn invalid_node_names_are_rejected_at_transport_creation() {
    assert_eq!(Transport::with_name("").err(), Some(PortError::InvalidTopic));
    assert_eq!(Transport::with_name(&"n".repeat(257)).err(), Some(PortError::InvalidTopic));
    assert_eq!(Transport::with_name("bad\0name").err(), Some(PortError::InvalidTopic));
    assert_eq!(Transport::with_name("bad\rname").err(), Some(PortError::InvalidTopic));
    assert_eq!(Transport::with_name("bad\nname").err(), Some(PortError::InvalidTopic));
    assert_eq!(Transport::with_name("bad/name").err(), Some(PortError::InvalidTopic));
}

struct Spy(usize);
impl Dispatcher for Spy {
    fn on_event(&mut self, _: AttachmentId) -> EventOutcome {
        self.0 = self.0.saturating_add(1);
        EventOutcome::Drained
    }
    fn on_interval(&mut self, _: AttachmentId, _: u64) -> Progression {
        Progression::Continue
    }
}

struct SendOnce<'a> {
    pub_: &'a hypha_shm::Publisher,
    events: usize,
}
impl Dispatcher for SendOnce<'_> {
    fn on_event(&mut self, _: AttachmentId) -> EventOutcome {
        self.events = self.events.saturating_add(1);
        if self.events == 1 {
            let mut loan = self.pub_.loan(8).expect("loan");
            loan.as_mut_bytes().fill(2);
            let now = u64::try_from(hypha_time::steady_now().nanos()).unwrap_or(1);
            loan.send_frame(
                FrameMetadata {
                    schema_hash: 1,
                    publisher_id: 1,
                    sequence: 2,
                    transport_sent_nanos: now,
                    framework_sent_nanos: now,
                },
                0,
            )
            .expect("send");
        }
        EventOutcome::Drained
    }
    fn on_interval(&mut self, _: AttachmentId, _: u64) -> Progression {
        Progression::Continue
    }
}

/// `Trigger::Periodic(Duration::ZERO)` is rejected, and a `Trigger::Periodic` attachment
/// runs on its period alone without dispatching `on_event` when a publisher sends (#777).
#[test]
fn periodic_trigger_validation_and_isolation_from_events() {
    let run = unique_name("periodic_valid");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("transport");
    let spec = TopicSpec::new(&topic).with_type("std_msgs/String");
    let publisher = transport.publish(&spec).expect("pub");
    let subscriber = transport.subscribe(&spec).expect("sub");
    let mut waitset = transport.waitset("ctl").expect("ws");

    assert_eq!(
        waitset.attach(Vec::new(), Trigger::Periodic(Duration::ZERO)).err(),
        Some(PortError::InvalidArgument)
    );

    let listeners = subscriber.open_listeners().expect("listeners");
    waitset.attach(listeners, Trigger::Periodic(Duration::from_secs(60))).expect("attach");

    // Drain the initial start-of-run turn, then send a sample: the 60s periodic attachment
    // must NOT be woken or dispatched by the publisher's send (#777).
    let mut spy = Spy(0);
    let _ = waitset.run_for(4, Duration::ZERO, &mut spy);

    let mut loan = publisher.loan(8).expect("loan");
    loan.as_mut_bytes().fill(1);
    let now = u64::try_from(hypha_time::steady_now().nanos()).unwrap_or(1);
    loan.send_frame(
        FrameMetadata {
            schema_hash: 1,
            publisher_id: 1,
            sequence: 1,
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        },
        0,
    )
    .expect("send");

    let mut spy2 = Spy(0);
    let _ = waitset.run_for(4, Duration::from_millis(20), &mut spy2);
    assert_eq!(spy2.0, 1, "periodic attachment runs only turn-0 drain, never extra event wakes");

    let mut send_once = SendOnce { pub_: &publisher, events: 0 };
    let _ = waitset.run_for(4, Duration::from_millis(20), &mut send_once);
    assert_eq!(
        send_once.events, 1,
        "a sample published during a run must not re-fire a Trigger::Periodic attachment"
    );
}

/// An oversized schema definition fails before creating a stream or bumping the graph (#778).
#[test]
fn oversized_schema_fails_before_touching_bus_or_graph() {
    let run = unique_name("oversized_schema");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("transport");
    let watch = transport.graph_watch().expect("watch");
    let _ = watch.changed();

    let huge_def = "string data\n".repeat(8_000);
    let hash = md5("std_msgs/String", &huge_def);
    let spec = TopicSpec::new(&topic)
        .with_type("std_msgs/String")
        .with_md5(&hash)
        .with_definition(&huge_def);

    assert!(matches!(transport.publish(&spec), Err(PortError::TooLarge { .. })));
    assert!(!watch.changed().expect("changed"), "failed publish must not notify graph");
    assert!(matches!(transport.subscribe(&spec), Err(PortError::TooLarge { .. })));
    assert!(!watch.changed().expect("changed"), "failed subscribe must not notify graph");
}
