//! `hypha doctor` lists what is wrong with a domain and exits 2 when it is unhealthy: the verdict
//! is each node's own `~/state`, explained by the inputs and checks that hold it back.
#![cfg(test)]

use hypha_sdk::message::EncodeInto as _;
use hypha_sdk::msgs::hypha_msgs::{NodeCheck, NodeState, RequiredInput};
use hypha_sdk::{BusNode, RawPublisher};
use hypha_testkit::unique_name;
use std::process::{Command, Output};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// The longest `hypha doctor` waits for a state that is published: only a failure takes it.
const LONG_WINDOW: &str = "30";
const PUBLISH_PERIOD: Duration = Duration::from_millis(20);

fn state_publisher(bus: &BusNode) -> RawPublisher {
    bus.publish_raw("~/state", NodeState::TYPE_NAME, NodeState::SCHEMA_HASH, "")
        .expect("a ~/state publisher")
}

fn encode(state: &NodeState) -> Vec<u8> {
    let mut bytes = vec![0; state.encoded_len()];
    state.encode_into(&mut bytes).expect("the state encodes");
    bytes
}

/// A node that publishes the state `next` picks, given whether a reader is subscribed, until
/// it is dropped.
struct ReportingNode {
    name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ReportingNode {
    fn start(label: &str, mut next: impl FnMut(bool) -> NodeState + Send + 'static) -> Self {
        let name = unique_name(label);
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn({
            let name = name.clone();
            let stop = Arc::clone(&stop);
            move || {
                let bus = BusNode::new(&name).expect("the node");
                let mut publisher = state_publisher(&bus);
                let topic = format!("/{name}/state");
                ready_tx.send(()).expect("the test waits");
                while !stop.load(Ordering::Relaxed) {
                    let listing = bus.list_topics().expect("the listing");
                    let read =
                        listing.iter().any(|stream| stream.name == topic && stream.subscribed);
                    assert!(publisher.publish(&encode(&next(read))), "a state on {topic}");
                    std::thread::sleep(PUBLISH_PERIOD);
                }
            }
        });
        ready_rx.recv().expect("the node started");
        Self { name, stop, thread: Some(thread) }
    }
}

impl Drop for ReportingNode {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn usable(name: &str) -> NodeState {
    let ok = NodeCheck {
        name: "DEVICE".into(),
        level: NodeCheck::OK,
        message: "connected".into(),
        ..NodeCheck::default()
    };
    NodeState { node: name.into(), checks: vec![ok], ..NodeState::default() }
}

fn doctor(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hypha"))
        .arg("doctor")
        .args(args)
        .output()
        .expect("hypha doctor runs")
}

/// The finding lines of standard output: all but the summary.
fn findings(output: &Output) -> Vec<String> {
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().filter(|line| !line.starts_with("hypha doctor:")).map(str::to_owned).collect()
}

fn summary(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().last().unwrap_or_default().to_owned()
}

#[test]
fn a_usable_node_with_ok_checks_is_healthy() {
    let node = ReportingNode::start("dr_ok", |_| usable("dr_ok"));

    let output = doctor(&[&node.name, "--window", LONG_WINDOW]);

    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(findings(&output).is_empty(), "{:?}", findings(&output));
    assert!(summary(&output).ends_with("1 report a state; 0 errors, 0 warnings: healthy"));
}

#[test]
fn a_degraded_node_gives_its_reason_with_its_stale_input_and_failed_check() {
    let node = ReportingNode::start("dr_bad", |_| NodeState {
        state: NodeState::DEGRADED,
        reason: "no position".into(),
        inputs: vec![
            RequiredInput {
                topic: "/odom".into(),
                verdict: RequiredInput::STALE,
                age_nanos: 1_500_000_000,
                ..RequiredInput::default()
            },
            RequiredInput { topic: "/imu".into(), dropped: 4, ..RequiredInput::default() },
        ],
        checks: vec![
            NodeCheck {
                name: "GNSS_FIX".into(),
                level: NodeCheck::ERROR,
                message: "no fix".into(),
                ..NodeCheck::default()
            },
            NodeCheck {
                name: "RATE".into(),
                level: NodeCheck::WARN,
                message: "8 Hz".into(),
                ..NodeCheck::default()
            },
        ],
        ..NodeState::default()
    });
    let name = &node.name;

    let output = doctor(&[name, "--window", LONG_WINDOW]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        findings(&output),
        [
            format!("ERROR NODE_DEGRADED node={name}: no position"),
            format!("ERROR INPUT_STALE node={name} topic=/odom: last 1.50 s ago"),
            format!("ERROR CHECK_ERROR node={name} check=GNSS_FIX: no fix"),
            format!("WARN  INPUT_LOSS node={name} topic=/imu: 4 dropped"),
            format!("WARN  CHECK_WARN node={name} check=RATE: 8 Hz"),
        ]
    );
    assert!(summary(&output).ends_with("3 errors, 2 warnings: unhealthy"), "{}", summary(&output));
}

#[test]
fn a_named_node_the_registry_does_not_list_is_missing() {
    let absent = unique_name("dr_absent");

    let output = doctor(&[&absent, "--window", "0"]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        findings(&output),
        [format!("ERROR NODE_MISSING node={absent}: the registry does not list it")]
    );
}

#[test]
fn a_node_without_a_state_topic_is_a_warning_and_a_silent_one_an_error() {
    let quiet_name = unique_name("dr_nostate");
    let _quiet = BusNode::new(&quiet_name).expect("a node without ~/state");
    let silent_name = unique_name("dr_silent");
    let silent = BusNode::new(&silent_name).expect("a node whose state never comes");
    let _advertised = state_publisher(&silent);

    let output = doctor(&[&quiet_name, &silent_name, "--window", "0.2"]);

    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        findings(&output),
        [
            format!("ERROR STATE_SILENT node={silent_name}: no ~/state within 0.2 s"),
            format!("WARN  NO_STATE node={quiet_name}: publishes no ~/state"),
        ]
    );
}

/// `--wait` checks again: a node that waits for its inputs while the first round reads it, and
/// is usable once that round has gone, ends healthy. Without `--wait` the same node fails.
#[test]
fn wait_checks_again_until_the_node_is_usable() {
    let start = |label: &'static str| {
        let mut seen_reader = false;
        let mut usable_now = false;
        ReportingNode::start(label, move |read| {
            seen_reader |= read;
            usable_now |= seen_reader && !read;
            if usable_now {
                usable(label)
            } else {
                NodeState { state: NodeState::WAITING, ..NodeState::default() }
            }
        })
    };

    let once = start("dr_once");
    let output = doctor(&[&once.name, "--window", LONG_WINDOW]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(findings(&output), [format!("ERROR NODE_WAITING node={}", once.name)]);

    let waited = start("dr_waited");
    let output = doctor(&[&waited.name, "--window", LONG_WINDOW, "--wait", "60"]);
    assert_eq!(output.status.code(), Some(0), "{:?}", findings(&output));
}
