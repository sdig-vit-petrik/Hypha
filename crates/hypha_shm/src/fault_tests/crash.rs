//! A process that dies at each step of its life, in turn (#743).
//!
//! The storm kills a peer wherever it happens to be. This test leaves nothing to chance:
//! every place where the transport changes a file or a table of the domain calls
//! [`crate::registry::step`], and a peer of this test ends itself at its `n`-th step, for
//! each `n` up to the steps of a whole life. A life is a node that publishes, subscribes,
//! waits, receives, grows its port and leaves. After each death a second run of the same
//! node dies in turn, at an early step of its own, which is inside its reclaim of the
//! first; then a third run reclaims both, and what [`Survivors::settled`] asserts holds.

use std::os::unix::process::ExitStatusExt as _;
use std::sync::atomic::{AtomicU64, Ordering};

use super::kill::{Peer, read_line};
use super::spec;
use super::storm::{DEPTH, LARGE, Order, Survivors, send_sized};
use crate::Transport;
use crate::waitset::Trigger;

/// The step this process ends at; 0 for none.
static TARGET: AtomicU64 = AtomicU64::new(0);
/// The steps this process has taken.
static STEPS: AtomicU64 = AtomicU64::new(0);

/// One step of the transport. The process ends here, as under SIGKILL: no destructor
/// runs and no lock is released but by the kernel.
pub(crate) fn step() {
    let target = TARGET.load(Ordering::Relaxed);
    if target != 0 && STEPS.fetch_add(1, Ordering::Relaxed).wrapping_add(1) == target {
        std::process::abort();
    }
}

/// The life of a node: every kind of endpoint is created, used and dropped.
fn life(node: &str, topic: &str, publisher_id: u64) {
    let transport = Transport::with_name(node).expect("a transport");
    let publisher = transport.publish(&spec(topic, DEPTH)).expect("a publisher");
    for sequence in 1..=3 {
        send_sized(&publisher, publisher_id, sequence, 8).expect("a send");
    }
    let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber");
    let mut waitset = transport.waitset("crash").expect("a WaitSet");
    let mut listeners = subscriber.open_listeners().expect("listeners");
    listeners.push(transport.graph_listener().expect("a graph listener"));
    waitset.attach(listeners, Trigger::Event).expect("an attached subscriber");
    send_sized(&publisher, publisher_id, 4, 8).expect("a send");
    let held = Order::default().receive(&subscriber, 2);
    send_sized(&publisher, publisher_id, 5, LARGE).expect("a growth");
    let latched = transport.publish(&spec(&format!("{topic}/latched"), DEPTH).latched());
    send_sized(&latched.expect("a latched publisher"), publisher_id, 1, 8).expect("a send");
    drop(held);
    drop(waitset);
    drop(subscriber);
    drop(publisher);
}

/// The child process of this test: it lives the life of its script and ends at the step
/// the script names. Run alone, its stdin is empty and it does nothing.
#[test]
#[ignore = "the child of the crash test: it reads its script from stdin"]
fn child() {
    let Some(script) = read_line() else { return };
    let words: Vec<&str> = script.split_whitespace().collect();
    let &[node, topic, target, publisher_id] = words.as_slice() else {
        assert!(words.is_empty(), "the child knows no script '{script}'");
        return;
    };
    TARGET.store(target.parse().expect("a step"), Ordering::Relaxed);
    life(node, topic, publisher_id.parse().expect("a publisher id"));
}

/// Run the child to its step `target`: true when it died there, false when its life has
/// fewer steps and it left by itself.
fn dies_at(node: &str, topic: &str, target: u64, publisher_id: u64) -> bool {
    let script = format!("{node} {topic} {target} {publisher_id}");
    let status = Peer::start_test("fault_tests::crash::child", &script).ended();
    if status.success() {
        return false;
    }
    assert_eq!(status.signal(), Some(6), "step {target}: the child ended with {status}");
    true
}

/// A node dies at each step of its life in turn, and a second run of it dies inside the
/// reclaim of the first. Each time, a third run leaves nothing of either: no dead node, no
/// held slot, no file, and the survivors talk.
#[test]
fn a_node_that_dies_at_any_step_is_reclaimed_whole() {
    let topic = "/crash";
    let node = "crash_peer".to_owned();
    let mut survivors = Survivors::of(topic, "crash_parent");
    let mut steps = 0_u64;
    for target in 1..10_000_u64 {
        survivors.work(2);
        if !dies_at(&node, topic, target, 100_000 + target) {
            break;
        }
        steps = target;
        survivors.work(2);
        dies_at(&node, topic, 1 + target % 9, 200_000 + target);
        survivors.settled(&format!("step {target}"), std::slice::from_ref(&node));
    }
    assert!(steps > 40, "a life has more than {steps} steps: the steps are not counted");
    assert!(steps < 9_999, "the life never ended");
}
