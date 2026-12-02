//! The identity of the node introspection, and its endpoint, cycle, output and input binding
//! rows, which follow the registrations and leave with them. The C buffer rule stays in
//! `hypha_ffi/tests/introspection_rows.rs`.

use hypha_node::cycle::HyphaCycleInputMode;
use hypha_node::safe::msgs::hypha_msgs::{
    IntrospectedCycle, IntrospectedEndpoint, IntrospectedInput, NodeIntrospection,
};
use hypha_node::safe::{self, HyphaWaitSet};

use crate::common::{Bus, Cycle, MS, source};

use HyphaCycleInputMode::{Latest, Queued};

fn snapshot(bus: &Bus) -> NodeIntrospection {
    safe::node_introspect(&bus.node)
}

fn row_named(bus: &Bus, name: &str) -> Option<IntrospectedCycle> {
    snapshot(bus).cycles.into_iter().find(|row| row.name == name)
}

fn binding(bus: &Bus, cycle: &str, index: u32) -> Option<IntrospectedInput> {
    let rows = snapshot(bus).input_bindings;
    rows.into_iter().find(|row| row.cycle == cycle && row.index == index)
}

fn subscriber_id(bus: &Bus, topic: &str) -> Option<u64> {
    snapshot(bus).subscribers.into_iter().find(|row| row.topic == topic).map(|row| row.id)
}

/// A 20 Hz cycle called `name`.
fn named(set: &HyphaWaitSet, name: &str) -> Cycle {
    crate::common::try_cycle(set, name, 50 * MS, |_| safe::CallbackAction::Continue)
        .expect("a cycle")
}

#[test]
fn a_cycle_row_follows_its_outputs_and_leaves_on_destruction() {
    let bus = Bus::new("introspection_cycle");
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let name = hypha_testkit::unique_name("drive");
    let cycle = named(set, &name);
    let row = row_named(&bus, &name).expect("a cycle row");
    assert!(row.has_period);
    assert_eq!((row.period_nanos, row.inputs, row.outputs), (50 * MS, 0, 0));

    let (topic, publisher, _subscriber) = bus.topic(4);
    safe::cycle_bind_output(set, cycle.id, Box::new(publisher), 1)
        .map_err(|(error, _)| error)
        .expect("an output");
    let owned = snapshot(&bus).publishers.into_iter().find(|row| row.topic == topic);
    let owned = owned.expect("the bound publisher's row");
    assert_eq!(owned.output_cycle, name);
    assert_eq!(owned.output_failure, IntrospectedEndpoint::OUTPUT_FAIL_RUN);
    assert_eq!(row_named(&bus, &name).map(|row| row.outputs), Some(1));

    safe::cycle_destroy(set, cycle.id).expect("a destroy");
    let after = snapshot(&bus);
    assert!(after.cycles.iter().all(|row| row.name != name));
    assert!(after.publishers.iter().all(|row| row.topic != topic), "the cycle owned it");
}

#[test]
fn a_cycle_row_lists_every_trigger_in_binding_order() {
    let table = "[ports.inputs.joy]\nsilence_ms = 500\n\n[ports.inputs.nav]\nsilence_ms = 1000\n";
    let bus = Bus::with_parameters("introspection_triggers", table);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let name = hypha_testkit::unique_name("mux");
    let cycle = crate::common::try_cycle(set, &name, 0, |_| safe::CallbackAction::Continue)
        .expect("a cycle");
    let topics = ["nav", "joy"].map(|port| {
        let (topic, _, subscriber) = bus.topic(4);
        let index = cycle.bind(set, &source(set, Some(subscriber)), Queued, 1).expect("an input");
        bus.supervise(set, &cycle, index, port, (true, false)).expect("a silence limit");
        topic
    });
    for index in [1, 0] {
        safe::cycle_set_trigger(set, cycle.id, index).expect("a trigger");
    }
    safe::cycle_commit(set, cycle.id).expect("a commit");
    let row = row_named(&bus, &name).expect("a cycle row");
    assert_eq!(row.triggers, topics);
    assert!(!row.has_period);
}

#[test]
fn a_bound_input_shows_its_cycle_and_binding_policy() {
    let table = "[ports.inputs.first]\ntopic = \"/first\"\nsilence_ms = 50\nstagnation_ms = 100\nignored = true\n\n[ports.inputs.second]\ntopic = \"/second\"\nsilence_ms = 150\n";
    let bus = Bus::with_parameters("introspection_bind", table);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let (topic, _, subscriber) = bus.topic(4);
    let input = source(set, Some(subscriber));
    let name = hypha_testkit::unique_name("reader");
    let reader = named(set, &name);
    let first = reader.bind(set, &input, Latest, 0).expect("an input");
    let subscriber = subscriber_id(&bus, &topic).expect("the bound subscriber's row");
    let row = binding(&bus, &name, first).expect("the first binding row");
    assert_eq!(
        (row.subscriber_id, row.mode, row.supervised),
        (subscriber, IntrospectedInput::MODE_LATEST, false)
    );

    bus.supervise(set, &reader, first, "first", (true, true)).expect("limits");
    let row = binding(&bus, &name, first).expect("the supervised row");
    assert!(row.supervised && row.ignored);
    assert_eq!((row.silence_nanos, row.stagnation_nanos), (50 * MS, 100 * MS));

    // Two bindings of one source name one subscriber and keep their own limits and roles.
    let optional = hypha_node::cycle::HyphaCycleBindingOptions {
        optional: 1,
        ..crate::common::options(Latest, 0)
    };
    let second = safe::cycle_bind_input(set, reader.id, &input, &optional).expect("an input");
    bus.supervise(set, &reader, second, "second", (true, false)).expect("limits");
    let row = binding(&bus, &name, second).expect("the second binding row");
    assert_eq!((row.subscriber_id, row.silence_nanos, row.required), (subscriber, 150 * MS, false));
    let row = binding(&bus, &name, first).expect("the first binding row");
    assert_eq!(
        (row.silence_nanos, row.required, row.topic.as_str()),
        (50 * MS, true, topic.as_str())
    );

    let peer_name = hypha_testkit::unique_name("peer");
    let peer = named(set, &peer_name);
    peer.bind(set, &input, Latest, 0).expect("an input");

    // An unwired input has a row that names no subscriber.
    let unwired_name = hypha_testkit::unique_name("unwired");
    let unwired = named(set, &unwired_name);
    let index = unwired.bind(set, &source(set, None), Queued, 16).expect("an input");
    let row = row_named(&bus, &unwired_name).expect("the cycle row");
    assert_eq!((row.inputs, row.outputs), (1, 0));
    let row = binding(&bus, &unwired_name, index).expect("the unwired binding row");
    assert_eq!(
        (row.subscriber_id, row.mode, row.max_samples_per_iteration),
        (0, IntrospectedInput::MODE_QUEUED, 16)
    );

    safe::cycle_destroy(set, unwired.id).expect("a destroy");
    safe::cycle_destroy(set, reader.id).expect("a destroy");
    assert_eq!(subscriber_id(&bus, &topic), Some(subscriber), "the peer keeps the source");
    assert_eq!(binding(&bus, &peer_name, 0).map(|row| row.subscriber_id), Some(subscriber));
    let after = snapshot(&bus);
    let gone = [&name, &unwired_name];
    assert!(after.cycles.iter().all(|row| !gone.contains(&&row.name)));
    assert!(after.input_bindings.iter().all(|row| !gone.contains(&&row.cycle)));
}

/// The (data type, queue depth) of each endpoint row of a topic.
type Rows = Vec<(String, u32)>;

/// The publisher and subscriber rows of `topic`.
fn endpoint_rows(bus: &Bus, topic: &str) -> (Rows, Rows) {
    let rows = |endpoints: Vec<IntrospectedEndpoint>| -> Vec<(String, u32)> {
        let mine = endpoints.into_iter().filter(|row| row.topic == topic);
        mine.map(|row| (row.data_type, row.queue_depth)).collect()
    };
    let now = snapshot(bus);
    (rows(now.publishers), rows(now.subscribers))
}

#[test]
fn an_endpoint_row_follows_its_endpoint_and_shows_its_type_or_none() {
    let bus = Bus::new("introspection_rows");
    let identity = snapshot(&bus);
    assert_eq!(identity.node, bus.name);
    assert_eq!(identity.pid, i32::try_from(std::process::id()).expect("pid"));
    assert_eq!(identity.hypha, env!("CARGO_PKG_VERSION"));
    assert_ne!(identity.created, "");
    let (topic, publisher, typed) = bus.topic(4);
    let typed_row = (crate::common::TYPE.to_owned(), 4);
    let sender_row = (crate::common::TYPE.to_owned(), 0);
    assert_eq!(endpoint_rows(&bus, &topic), (vec![sender_row.clone()], vec![typed_row]));
    // A subscriber without a type opens only a topic someone has opened.
    drop(typed);
    let identity = safe::SubscriberIdentity {
        data_type: "",
        expected_md5: Some(crate::common::MD5),
        definition: "",
    };
    let settings = safe::SubscriberSettings {
        depth: 4,
        no_publisher_warning_after_nanos: 0,
        request: safe::QosRequest::Undeclared,
    };
    let untyped = safe::subscribe_typed(&bus.node, &topic, &identity, settings).expect("a reader");
    let untyped_row = (String::new(), 4);
    assert_eq!(endpoint_rows(&bus, &topic), (vec![sender_row], vec![untyped_row]));
    drop((untyped, publisher));
    assert_eq!(endpoint_rows(&bus, &topic), (vec![], vec![]), "the rows leave with them");
}

#[test]
fn endpoints_created_from_several_threads_all_appear_in_the_next_snapshot() {
    let bus = Bus::new("introspection_concurrent");
    let topics: Vec<Vec<String>> = (0..8)
        .map(|thread| (0..5).map(|index| format!("/concurrent_t{thread}_i{index}")).collect())
        .collect();
    let publishers = std::thread::scope(|scope| {
        let created: Vec<_> = topics
            .iter()
            .map(|mine| {
                scope.spawn(|| {
                    mine.iter().map(|topic| bus.publisher(topic, 0, 0)).collect::<Vec<_>>()
                })
            })
            .collect();
        created.into_iter().map(|thread| thread.join().expect("a thread")).collect::<Vec<_>>()
    });
    let listed: Vec<String> = snapshot(&bus).publishers.into_iter().map(|row| row.topic).collect();
    for topic in topics.iter().flatten() {
        assert!(listed.contains(topic), "the snapshot misses {topic}");
    }
    drop(publishers);
}
