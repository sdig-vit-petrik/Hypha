//! A node on simulated time never rewinds in place (#130): a `/clock` sample lower than
//! the last one the node applied ends its `WaitSet` run with `ClockRewound`, whatever is
//! attached, in the lockstep and in an open-loop playback (`HYPHA_OPEN_LOOP=1`).
#![cfg(test)]

use std::time::Duration;

use hypha_node::status::Error;
use hypha_sdk::{BusNode, PublisherOptions, RawPublisher, StopReason, WaitSet};
use hypha_testkit::unique_name;

const CLOCK_MD5: &str = "a9c97c1d230cfc112e270351a944ee47";
const DATA_TYPE: &str = "std_msgs/Counter";
const DATA_MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
const DATA_DEFINITION: &str = "uint32 value\n";
const SECOND: u64 = 1_000_000_000;
/// One run: long enough for the `WaitSet` to read a `/clock` sample already queued.
const TURN: Duration = Duration::from_millis(50);

/// A node on simulated time, in the lockstep or not.
fn sim_node(label: &str, open_loop: &str) -> BusNode {
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
    hypha_testkit::set_env("HYPHA_OPEN_LOOP", open_loop);
    let node = BusNode::new(&unique_name(label)).expect("node");
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    hypha_testkit::remove_env("HYPHA_OPEN_LOOP");
    node
}

/// The `WaitSet` of a [`sim_node`], which holds one subscription and nothing else, and a
/// second node that publishes `/clock`.
struct Rig<'node> {
    waitset: WaitSet<'node>,
    clock: RawPublisher,
    _clock_node: BusNode,
}

impl<'node> Rig<'node> {
    fn new(node: &'node BusNode) -> Self {
        let clock_node = BusNode::new(&unique_name("clock")).expect("clock node");
        let clock = clock_node
            .publish_raw_configured(
                "/clock",
                "rosgraph_msgs/Clock",
                CLOCK_MD5,
                "",
                PublisherOptions::default(),
            )
            .expect("/clock publisher");
        let topic = format!("/{}", unique_name("data"));
        let _data = node
            .publish_raw_configured(
                &topic,
                DATA_TYPE,
                DATA_MD5,
                DATA_DEFINITION,
                PublisherOptions::default(),
            )
            .expect("data publisher");
        let subscriber = node.subscribe_raw(&topic, 8).expect("subscriber");
        let mut waitset = WaitSet::new(node).expect("waitset");
        waitset.attach_subscription(subscriber, |_| Ok(())).expect("attach");
        Self { waitset, clock, _clock_node: clock_node }
    }

    fn clock(&mut self, nanos: u64) {
        let secs = u32::try_from(nanos / SECOND).expect("ROS time");
        let subsec = u32::try_from(nanos % SECOND).expect("ROS time");
        let mut payload = [0_u8; 8];
        payload[..4].copy_from_slice(&secs.to_le_bytes());
        payload[4..].copy_from_slice(&subsec.to_le_bytes());
        assert!(self.clock.publish(&payload), "/clock is sent");
    }

    fn run(&mut self) -> hypha_sdk::RunResult {
        self.waitset.run_for(TURN)
    }
}

fn assert_rewound(result: &hypha_sdk::RunResult) {
    assert_eq!(result.reason, StopReason::RuntimeFailed, "{:?}", result.err());
    assert_eq!(result.status, Error::ClockRewound as i32, "{:?}", result.err());
}

#[test]
fn an_open_loop_node_with_only_a_subscription_ends_its_run_on_a_backward_clock() {
    let node = sim_node("open_loop_rewind", "true");
    let mut rig = Rig::new(&node);
    rig.clock(100 * SECOND);
    let first = rig.run();
    assert!(first.ok(), "{:?}", first.err());
    rig.clock(100 * SECOND);
    rig.clock(101 * SECOND);
    let forward = rig.run();
    assert!(forward.ok(), "a repeated and a later clock are no rewind: {:?}", forward.err());
    rig.clock(50 * SECOND);
    assert_rewound(&rig.run());
}

#[test]
fn a_lockstep_node_with_only_a_subscription_ends_its_run_on_a_backward_clock() {
    let node = sim_node("lockstep_rewind", "0");
    let mut rig = Rig::new(&node);
    rig.clock(100 * SECOND);
    let first = rig.run();
    assert!(first.ok(), "{:?}", first.err());
    rig.clock(50 * SECOND);
    assert_rewound(&rig.run());
}

/// After a backward seek, only the node rebuilt under the same name waits at its creation,
/// and it rejoins on a `/clock` sample sent after the one that rewound it (#688).
#[test]
fn a_rebuilt_node_rejoins_on_a_newer_clock_and_a_node_of_another_name_does_not_wait() {
    let name = unique_name("rejoin");
    let clock_node = BusNode::new(&unique_name("clock")).expect("clock node");
    let mut clock = clock_node
        .publish_raw_configured(
            "/clock",
            "rosgraph_msgs/Clock",
            CLOCK_MD5,
            "",
            PublisherOptions::default().latched(),
        )
        .expect("/clock publisher");
    let mut send = |nanos: u64| {
        let mut payload = [0_u8; 8];
        payload[..4]
            .copy_from_slice(&u32::try_from(nanos / SECOND).expect("ROS time").to_le_bytes());
        payload[4..]
            .copy_from_slice(&u32::try_from(nanos % SECOND).expect("ROS time").to_le_bytes());
        assert!(clock.publish(&payload), "/clock is sent");
    };
    let lockstep_node = |name: &str| {
        hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
        let node = BusNode::new(name);
        hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
        node
    };

    let node = lockstep_node(&name).expect("node");
    {
        let mut waitset = WaitSet::new(&node).expect("waitset");
        send(100 * SECOND);
        assert!(waitset.run_for(TURN).ok(), "the first /clock is applied");
        send(50 * SECOND);
        assert_rewound(&waitset.run_for(TURN));
    }
    drop(node);

    // A node of another name took no part in the rewind: it starts on the latched sample
    // that rewound the first node and does not wait for a newer one.
    let other = lockstep_node(&unique_name("other")).expect("a node of another name starts");
    drop(other);

    // The rebuilt node waits in its creation; each graph change, its `/clock` subscriber
    // among them, is answered with a newer `/clock` sample, which ends the wait.
    let graph = clock_node.graph_watch().expect("graph watch");
    let rebuilt = std::thread::scope(|scope| {
        let creation = scope.spawn(|| lockstep_node(&name));
        while !creation.is_finished() {
            let _changed = graph.wait(TURN).expect("graph wait");
            send(60 * SECOND);
        }
        creation.join().expect("creation thread")
    });
    let rebuilt = rebuilt.expect("the rebuilt node rejoins");
    assert_eq!(hypha_sdk::clock::now_nanos(), i64::try_from(60 * SECOND).expect("nanos"));
    drop(rebuilt);
}
