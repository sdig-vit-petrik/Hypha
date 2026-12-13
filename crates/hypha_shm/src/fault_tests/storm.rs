//! Storms (#743): the kill and churn tests name each step they reach. These reach the
//! steps nobody named. Peers create and drop publishers, subscribers and `WaitSet`s as fast
//! as they can, and a peer process is killed with SIGKILL wherever it happens to be: inside
//! a send, a receive, a growth, or a change of the stream tables under the registry lock.
//!
//! A schedule from a fixed seed says what each peer does and how much the test does before
//! each kill. Where a kill lands in the peer is the scheduler's choice, so each assertion
//! is one that holds wherever it lands: a send of a live publisher succeeds, a received
//! frame is whole and in its publisher's order, a reclaim frees every slot and file of the
//! dead, and nothing is left when the last endpoint goes.
//!
//! `HYPHA_STRESS_ROUNDS` sets the rounds of each storm: more rounds meet rarer moments.

use std::collections::HashMap;

use hypha_core::port::PortError;
use hypha_wire::frame::{FrameMetadata, verify};

use super::kill::{Peer, paths_under, read_line, say};
use super::{SCHEMA_HASH, Schedule, spec, steady_nanos};
use crate::domain::stress_rounds as rounds;
use crate::waitset::Trigger;
use crate::{Publisher, Sample, Subscriber, Transport};

/// The depth of every queue: small, so queues overflow and evict.
pub(super) const DEPTH: usize = 4;
/// The payload of a frame that makes a default port grow.
pub(super) const LARGE: usize = 6_000;

/// Send frame `sequence` of `publisher_id` with a payload of `len` bytes that starts with
/// the sequence.
pub(super) fn send_sized(
    publisher: &Publisher,
    publisher_id: u64,
    sequence: u64,
    len: usize,
) -> Result<(), PortError> {
    let mut loan = publisher.loan(len)?;
    loan.as_mut_bytes()[..8].copy_from_slice(&sequence.to_le_bytes());
    let now = steady_nanos()?;
    let metadata = FrameMetadata {
        schema_hash: SCHEMA_HASH,
        publisher_id,
        sequence,
        transport_sent_nanos: now,
        framework_sent_nanos: now,
    };
    loan.send_frame(metadata, 0)
}

/// The frames a subscriber got, by publisher: each whole, each later than the one before.
#[derive(Default)]
pub(super) struct Order(HashMap<u64, u64>);

impl Order {
    /// Check `sample`: its frame verifies, its payload starts with its sequence, and the
    /// sequence is above the last of its publisher.
    fn take(&mut self, sample: &Sample) -> u64 {
        let header = sample.header();
        let frame = verify(sample.topic_code(), &header, sample.payload()).expect("a whole frame");
        let metadata = header.metadata;
        assert_eq!(frame.payload()[..8], metadata.sequence.to_le_bytes(), "the payload");
        let before = self.0.insert(metadata.publisher_id, metadata.sequence).unwrap_or(0);
        assert!(
            metadata.sequence > before,
            "publisher {}: frame {} after {before}",
            metadata.publisher_id,
            metadata.sequence
        );
        metadata.sequence
    }

    /// Take up to `most` pending samples of `subscriber`, check each and keep it: a held
    /// sample is what a kill finds. A receive at its borrow limit ends the taking.
    pub(super) fn receive(&mut self, subscriber: &Subscriber, most: u64) -> Vec<Sample> {
        let mut held = Vec::new();
        for _ in 0..most {
            match subscriber.try_receive() {
                Ok(Some(sample)) => {
                    self.take(&sample);
                    held.push(sample);
                }
                Ok(None) => break,
                Err(cause) => {
                    assert_eq!(cause, PortError::BorrowLimit, "a receive failed");
                    break;
                }
            }
        }
        held
    }
}

/// One step of a peer: an endpoint of `topic` is created, used and dropped. `sequence` is
/// the last sequence `publisher_id` sent, on any of its publishers.
fn churn_step(
    transport: &Transport,
    topic: &str,
    schedule: &mut Schedule,
    publisher_id: u64,
    sequence: &mut u64,
) {
    match schedule.below(4) {
        kind @ (0 | 1) => {
            let publisher = transport.publish(&spec(topic, DEPTH)).expect("a publisher");
            for _ in 0..=schedule.below(8) {
                *sequence = sequence.wrapping_add(1);
                send_sized(&publisher, publisher_id, *sequence, 8).expect("a send never waits");
            }
            if kind == 1 {
                // A loan of the first slot class, sent after a class growth: its frame
                // follows the one that grew the port, under the publisher's own id.
                let mut early = publisher.loan(8).expect("a loan");
                *sequence = sequence.wrapping_add(1);
                // A class growth on a loan never waits for the reservation lock: while
                // another thread reserves it fails, retryable, and the next loan tries again.
                let mut busy = 0_u32;
                while let Err(cause) = send_sized(&publisher, publisher_id, *sequence, LARGE) {
                    assert_eq!(cause, PortError::ResourceLimit, "a growth");
                    busy = busy.saturating_add(1);
                    assert!(busy < 1_000_000, "a growth never found the lock free");
                    std::thread::yield_now();
                }
                *sequence = sequence.wrapping_add(1);
                early.as_mut_bytes().copy_from_slice(&sequence.to_le_bytes());
                let now = steady_nanos().expect("a steady time");
                let metadata = FrameMetadata {
                    schema_hash: SCHEMA_HASH,
                    publisher_id,
                    sequence: *sequence,
                    transport_sent_nanos: now,
                    framework_sent_nanos: now,
                };
                early.send_frame(metadata, 0).expect("a send of a loan of the older class");
            }
        }
        2 => {
            let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber");
            let held = Order::default().receive(&subscriber, schedule.below(6));
            drop(held);
        }
        _ => {
            let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber");
            let mut waitset = transport.waitset("storm").expect("a WaitSet");
            let listeners = subscriber.open_listeners().expect("listeners");
            waitset.attach(listeners, Trigger::Event).expect("an attached subscriber");
            let held = Order::default().receive(&subscriber, 2);
            drop(held);
        }
    }
}

/// The child process of the kill storm: it churns until it is killed. Run alone, its stdin
/// is empty and it does nothing.
#[test]
#[ignore = "the child of the kill storm: it reads its script from stdin"]
fn child() {
    let Some(script) = read_line() else { return };
    let words: Vec<&str> = script.split_whitespace().collect();
    let &[node, topic, seed, publisher_id] = words.as_slice() else {
        assert!(words.is_empty(), "the child knows no script '{script}'");
        return;
    };
    let mut schedule = Schedule(seed.parse().expect("a seed"));
    let publisher_id: u64 = publisher_id.parse().expect("a publisher id");
    // A node of the name of a killed one: this is its restart, and it reclaims the dead run.
    let transport = Transport::with_name(node).expect("a transport");
    say("running");
    let mut sequence = 0;
    loop {
        churn_step(&transport, topic, &mut schedule, publisher_id, &mut sequence);
    }
}

/// The nodes of the domain in `directory` that died without leaving.
fn dead_nodes(directory: &std::path::Path) -> Vec<crate::registry::NodeRecord> {
    let mut nodes = crate::registry::nodes(directory).expect("the nodes");
    nodes.retain(|node| node.liveness == crate::registry::Liveness::Dead);
    nodes
}

/// The endpoints of the test that outlive every peer: a publisher and a subscriber of the
/// peers' topic, and what the domain held before the first peer.
pub(super) struct Survivors {
    _transport: Transport,
    publisher: Publisher,
    subscriber: Subscriber,
    order: Order,
    sequence: u64,
    directory: &'static std::path::Path,
    before: std::collections::BTreeSet<std::path::PathBuf>,
    /// The dead nodes another test left in the domain, which nextest reuses.
    left_dead: Vec<u64>,
}

impl Survivors {
    pub(super) fn of(topic: &str, node: &str) -> Self {
        let transport = Transport::with_name(node).expect("a transport");
        let publisher = transport.publish(&spec(topic, DEPTH)).expect("a publisher");
        let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber");
        let directory = crate::domain::directory().expect("the domain directory");
        let left_dead = dead_nodes(directory).iter().map(|node| node.id).collect();
        // Any reclaim removes the bells of every dead `WaitSet`: those another test left go
        // now, so the files counted below are the ones the storm must leave alone.
        let held = crate::registry::Registry::lock(directory, crate::registry::Access::Write)
            .expect("the registry lock");
        crate::wake::remove_dead_bells(directory).expect("the dead bells are removed");
        drop(held);
        let mut survivors = Self {
            _transport: transport,
            publisher,
            subscriber,
            order: Order::default(),
            sequence: 0,
            directory,
            before: std::collections::BTreeSet::new(),
            left_dead,
        };
        survivors.before = survivors.files();
        survivors
    }

    /// The files of the domain but the chunks of the survivor's port: it adds a chunk and a
    /// region for each peer subscriber it admits, and keeps them 10 s after the peer left so
    /// a peer that comes back makes no file (§6.5). Every other file a peer leaves is a leak.
    fn files(&self) -> std::collections::BTreeSet<std::path::PathBuf> {
        let port = self.publisher.port_id();
        let mut files = paths_under(self.directory);
        files.retain(|path| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            crate::chunk::port_of_name(name) != Some(port)
        });
        files
    }

    /// Send a frame and receive what is pending, `steps` times: no send waits for a peer,
    /// and every frame received is whole and in order.
    pub(super) fn work(&mut self, steps: u64) {
        for _ in 0..steps {
            self.sequence = self.sequence.wrapping_add(1);
            send_sized(&self.publisher, 1, self.sequence, 8).expect("a send never waits");
            drop(self.order.receive(&self.subscriber, 3));
        }
    }

    /// The peers named `names` are dead. Once a node of each name has started, nothing of
    /// them is left: no dead node is listed, no slot of the pool is held, a frame sent now
    /// arrives, and the domain holds the files it held before the first peer.
    pub(super) fn settled(&mut self, round: &str, names: &[String]) {
        let reclaimers: Vec<Transport> = names
            .iter()
            .map(|name| Transport::with_name(name).expect("a node that reclaims its dead run"))
            .collect();
        let mut dead = dead_nodes(self.directory);
        dead.retain(|node| !self.left_dead.contains(&node.id));
        assert!(dead.is_empty(), "{round}: dead nodes stay listed: {dead:?}");
        while !self.order.receive(&self.subscriber, 64).is_empty() {}
        let (free, slots) = self.publisher.pool();
        assert_eq!(free, slots, "{round}: a slot is held for a dead peer, in any port");
        // The first loan admits the subscribers left that wait, if any.
        self.work(2);
        assert_eq!(self.order.0.get(&1), Some(&self.sequence), "{round}: the survivors talk");
        drop(reclaimers);
        let now = self.files();
        let left: Vec<_> = now.difference(&self.before).collect();
        let taken: Vec<_> = self.before.difference(&now).collect();
        assert!(
            left.is_empty() && taken.is_empty(),
            "{round}: the dead peers left {left:?} and took {taken:?}"
        );
    }
}

/// Peers churn on one topic and are killed wherever they are, round after round, while a
/// publisher and a subscriber of the test stay. After each round, once a node of each dead
/// name has started: the survivor's sends all succeeded, every frame it received was whole
/// and in order, its pool is free again, no dead node is listed, and a frame sent then
/// arrives. The domain then holds the files it held before the first peer.
#[test]
fn peers_killed_at_any_moment_cost_the_survivors_nothing() {
    const PEERS: u64 = 3;
    let topic = "/storm/kill";
    let mut survivors = Survivors::of(topic, "storm_parent");
    let mut schedule = Schedule(0x5707_11E5);
    for round in 0..rounds(6) {
        let names: Vec<String> = (0..PEERS).map(|peer| format!("storm_peer_{peer}")).collect();
        let mut peers: Vec<Peer> = names
            .iter()
            .zip(0..)
            .map(|(name, peer)| {
                let (seed, id) = (schedule.below(u64::MAX), 100 + round * PEERS + peer);
                Peer::start_test(
                    "fault_tests::storm::child",
                    &format!("{name} {topic} {seed} {id}"),
                )
            })
            .collect();
        for peer in &mut peers {
            peer.wait_for("running");
        }
        for peer in peers {
            survivors.work(schedule.below(4_000));
            peer.kill();
        }
        survivors.settled(&format!("round {round}"), &names);
    }
}

/// Nodes on threads churn on two topics at once: every creation, send and receive
/// succeeds, whoever leaves the topic at that moment, and the streams are gone at the end.
#[test]
fn nodes_that_churn_together_are_never_refused_and_leave_nothing() {
    const NODES: u64 = 6;
    let topics = ["/storm/churn/a", "/storm/churn/b"];
    let steps = rounds(60);
    std::thread::scope(|scope| {
        for node in 0..NODES {
            scope.spawn(move || {
                let transport =
                    Transport::with_name(&format!("storm_node_{node}")).expect("a transport");
                let mut schedule = Schedule(node + 1);
                let mut sequence = 0;
                for _ in 0..steps {
                    let topic = topics[usize::from(schedule.below(2) == 1)];
                    churn_step(&transport, topic, &mut schedule, node + 1, &mut sequence);
                }
            });
        }
    });
    let directory = crate::domain::directory().expect("the domain");
    for topic in topics {
        let service = hypha_core::port::stream::stream_service_name(topic, 0);
        assert!(
            !crate::control::stream_directory(directory, &service).exists(),
            "the stream of {topic} is removed with its last endpoint"
        );
    }
}
