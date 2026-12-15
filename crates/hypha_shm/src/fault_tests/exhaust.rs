//! A process that runs out of file descriptors at each point of its start-up (#743).
//!
//! A peer runs with a low descriptor limit and holds all but `free` of them, for each `free`
//! from 0 up. It then creates every kind of endpoint. Each call returns an error or an
//! endpoint, and never panics or hangs. When the descriptors return, an endpoint that was
//! made while they were short works (it reads the frame of a publisher it could not open
//! before), the ones that were refused are made, and the peer leaves. After each run the
//! domain holds the files it held before: a refusal in the middle of a creation undoes it,
//! and no live node loses its entries to the one that is short.
//! The sweep ends at the first `free` that no call refuses.

use std::fs::File;

use hypha_core::port::PortError;

use super::kill::{Peer, read_line, say};
use super::spec;
use super::storm::{DEPTH, Order, Survivors, send_sized};
use crate::Transport;
use crate::waitset::Trigger;

/// The open files a peer may have: far fewer than its endpoints need.
const LIMIT: u32 = 48;
/// The publisher id of the first run's frames; each run adds its `free`, and a node that was running adds 1000.
const PEER: u64 = 100;
/// How the peer ends when a call was refused and the peer recovered.
const REFUSED: i32 = 3;

/// The value of `result`, or none and a note of the refusal.
fn attempt<T>(refused: &mut Vec<String>, what: &str, result: Result<T, PortError>) -> Option<T> {
    result.map_err(|cause| refused.push(format!("{what}: {cause:?}"))).ok()
}

/// The child process of this test. Run alone, its stdin is empty and it does nothing.
#[test]
#[ignore = "the child of the exhaustion test: it reads its script from stdin"]
#[expect(
    clippy::exit,
    reason = "the child's exit status tells the test whether a call was refused"
)]
fn child() {
    let Some(script) = read_line() else { return };
    let words: Vec<&str> = script.split_whitespace().collect();
    let &[node, topic, free, mode] = words.as_slice() else {
        assert!(words.is_empty(), "the child knows no script '{script}'");
        return;
    };
    let free: usize = free.parse().expect("a count");
    let running = (mode == "running")
        .then(|| Transport::with_name(node).expect("a transport before descriptors run short"));
    let mut held = Vec::new();
    while let Ok(file) = File::open("/dev/null") {
        held.push(file);
    }
    held.truncate(held.len().saturating_sub(free));

    let mut refused = Vec::new();
    let transport = match running {
        Some(transport) => Some(transport),
        None => attempt(&mut refused, "transport", Transport::with_name(node)),
    };
    let publisher = transport.as_ref().and_then(|transport| {
        attempt(&mut refused, "publisher", transport.publish(&spec(topic, DEPTH)))
    });
    let subscriber = transport.as_ref().and_then(|transport| {
        attempt(&mut refused, "subscriber", transport.subscribe(&spec(topic, DEPTH)))
    });
    let mut waitset = transport
        .as_ref()
        .and_then(|transport| attempt(&mut refused, "WaitSet", transport.waitset("exhaust")));
    if let (Some(transport), Some(subscriber), Some(waitset)) =
        (&transport, &subscriber, &mut waitset)
    {
        let attached = subscriber.open_listeners().and_then(|mut listeners| {
            listeners.push(transport.graph_listener()?);
            waitset.attach(listeners, Trigger::Event)
        });
        attempt(&mut refused, "attach", attached);
    }
    let made_short = subscriber.is_some();
    say("made");
    read_line();

    // Still short: a send and a receive open the files of their peers.
    let peer = PEER
        .saturating_add(u64::try_from(free).expect("a count fits in a u64"))
        .saturating_add(if mode == "running" { 1_000 } else { 0 });
    if let Some(publisher) = &publisher {
        attempt(&mut refused, "send", send_sized(publisher, peer, 1, 8));
    }
    if let Some(subscriber) = &subscriber {
        attempt(&mut refused, "receive", subscriber.try_receive());
    }
    drop(held);
    say("released");
    read_line();

    // The descriptors are back: what was refused is made now.
    let transport = transport.unwrap_or_else(|| {
        Transport::with_name(node).expect("a transport once descriptors return")
    });
    let publisher = publisher.unwrap_or_else(|| {
        transport.publish(&spec(topic, DEPTH)).expect("a publisher once descriptors return")
    });
    let subscriber = subscriber.unwrap_or_else(|| {
        transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber once descriptors return")
    });
    for sequence in 2..=4 {
        send_sized(&publisher, peer, sequence, 8).expect("a send once descriptors return");
    }
    say("recovered");
    read_line();

    let heard = Order::default().receive(&subscriber, 64).len();
    assert!(heard > 0 || !made_short, "a subscriber made while descriptors were short hears");
    drop((waitset, subscriber, publisher, transport));
    if !refused.is_empty() {
        eprintln!("exhaust child, {mode}, {free} free: refused {}", refused.join("; "));
        std::process::exit(REFUSED);
    }
}

/// A node that has `free` descriptors left, once before it starts and once when it runs, for
/// each `free` until none of its calls is refused. A refusal is an error, never a panic or
/// a hang; what was made then works once descriptors return, the live nodes keep their
/// entries, and the node leaves nothing behind.
#[test]
fn a_node_short_of_descriptors_is_refused_cleanly_and_recovers() {
    let topic = "/exhaust";
    let node = "exhaust_peer".to_owned();
    let mut survivors = Survivors::of(topic, "exhaust_parent");
    let mut refusals = 0_u64;
    for mode in ["fresh", "running"] {
        for free in 0..200_usize {
            let script = format!("{node} {topic} {free} {mode}");
            let mut peer = Peer::start_test_limited("fault_tests::exhaust::child", &script, LIMIT);
            for phase in ["made", "released", "recovered"] {
                peer.wait_for(phase);
                survivors.work(1);
                peer.tell("go");
            }
            let status = peer.ended();
            survivors.settled(&format!("{mode}, {free} free"), std::slice::from_ref(&node));
            if status.code() == Some(0) {
                break;
            }
            assert_eq!(
                status.code(),
                Some(REFUSED),
                "{mode}, {free} free: the child ended with {status}"
            );
            refusals = refusals.saturating_add(1);
            assert!(free < 199, "{mode}: every start was refused: the limit leaves no room");
        }
    }
    // A port holds no descriptor (it closes each chunk once mapped), so a start needs five.
    assert!(refusals > 4, "only {refusals} starts were refused: the descriptors were not short");
}
