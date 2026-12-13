//! A peer killed with SIGKILL at each step of a loan, a send, a receive and a release
//! (#593 item 2, `docs/failure-analysis.md`).
//!
//! The peer is this test binary again, running [`child`]: it reads a script from its stdin,
//! drives the public API to the named step, says so, and waits for the kill. The test
//! kills it only once it has said so, so each step is reached exactly. A kill inside one
//! call is not reached this way. Its states are covered by an argument: a subscriber
//! killed between its pop and its sample holds the slot as one killed holding the sample,
//! and a publisher killed inside a send leaves bits and ring entries in its own segment,
//! which no survivor writes and its reclaim unlinks. The corruption tests write any value
//! into those words.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::process::ExitStatusExt as _;
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

use super::{drain, send, spec, whole_frame};
use crate::Transport;
use crate::waitset::Trigger;

/// The depth of every queue of these tests.
const DEPTH: usize = 4;
/// What the child prints before each word it says.
pub(super) const SAYS: &str = "kill-child: ";
/// The publisher id of the frames the test process sends.
const PARENT: u64 = 1;
/// The publisher id of the frames a child sends.
const CHILD: u64 = 2;

/// The child process of these tests. Run alone, its stdin is empty and it does nothing.
#[test]
#[ignore = "the child of the kill tests: it reads its script from stdin"]
fn child() {
    let Some(script) = read_line() else { return };
    let words: Vec<&str> = script.split_whitespace().collect();
    let &[role, node, topic, step, count] = words.as_slice() else {
        assert!(words.is_empty(), "the child knows no script '{script}'");
        return;
    };
    let count: u64 = count.parse().expect("a count");
    let transport = Transport::with_name(node).expect("a transport");
    match role {
        "publisher" => {
            let publisher = transport.publish(&spec(topic, DEPTH)).expect("a publisher");
            say("published");
            read_line();
            for sequence in 1..=count {
                send(&publisher, CHILD, sequence).expect("a send");
            }
            let _loan = (step == "loaned").then(|| {
                let mut loan = publisher.loan(8).expect("a loan");
                loan.as_mut_bytes()[..4].fill(0xA5);
                loan
            });
            say("ready");
            read_line();
        }
        "subscriber" => {
            let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber");
            let mut waitset = transport.waitset("kill").expect("a WaitSet");
            if step == "waiting" {
                let mut listeners = subscriber.open_listeners().expect("listeners");
                listeners.push(transport.graph_listener().expect("a graph listener"));
                waitset.attach(listeners, Trigger::Event).expect("an attached subscriber");
            }
            say("subscribed");
            read_line();
            let held: Vec<_> = match step {
                "holding" => (0..count)
                    .map(|_| subscriber.try_receive().expect("a receive").expect("a sample"))
                    .collect(),
                "released" => {
                    drain(&subscriber);
                    Vec::new()
                }
                _ => Vec::new(),
            };
            say("ready");
            read_line();
            drop(held);
        }
        other => assert_eq!(other, "subscriber", "the child knows no role '{other}'"),
    }
}

/// One line of the child's stdin; `None` once it is closed.
pub(super) fn read_line() -> Option<String> {
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line).expect("the child's stdin");
    (read > 0).then_some(line)
}

/// Tell the test the child reached `word`.
pub(super) fn say(word: &str) {
    let mut stdout = std::io::stdout();
    writeln!(stdout, "{SAYS}{word}").expect("the child's stdout");
    stdout.flush().expect("the child's stdout");
}

/// Every file and directory under `directory`, by path.
pub(super) fn paths_under(
    directory: &std::path::Path,
) -> std::collections::BTreeSet<std::path::PathBuf> {
    let mut found = std::collections::BTreeSet::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path).expect("list").map(|entry| entry.expect("entry").path()),
            );
        }
        found.insert(path);
    }
    found
}

/// A running child and its pipes.
pub(super) struct Peer {
    process: std::process::Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Peer {
    /// Start a child on `script`: a role, a node name, a topic, a step and a count.
    fn start(script: &str) -> Self {
        Self::start_test("fault_tests::kill::child", script)
    }

    /// Start the ignored test `child` of this binary as a process, and give it `script`.
    pub(super) fn start_test(child: &str, script: &str) -> Self {
        let command = Command::new(std::env::current_exe().expect("the test binary"));
        Self::spawn(command, child, script)
    }

    /// [`Self::start_test`] with at most `descriptors` open files: a shell lowers the limit,
    /// then becomes the test binary.
    pub(super) fn start_test_limited(child: &str, script: &str, descriptors: u32) -> Self {
        let mut command = Command::new("sh");
        command
            .args(["-c", "limit=$1; shift; ulimit -n \"$limit\" && exec \"$@\"", "sh"])
            .arg(descriptors.to_string())
            .arg(std::env::current_exe().expect("the test binary"));
        Self::spawn(command, child, script)
    }

    fn spawn(mut command: Command, child: &str, script: &str) -> Self {
        let mut process = command
            .args([child, "--exact", "--ignored", "--nocapture"])
            .args(["--test-threads", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("a child");
        let input = process.stdin.take().expect("the child's stdin");
        let output = BufReader::new(process.stdout.take().expect("the child's stdout"));
        let mut peer = Self { process, input, output };
        peer.tell(script);
        peer
    }

    pub(super) fn tell(&mut self, line: &str) {
        writeln!(self.input, "{line}").expect("a line to the child");
    }

    /// Read the child's output until it says `word`. Its first word ends libtest's line
    /// `test fault_tests::kill::child ... `.
    pub(super) fn wait_for(&mut self, word: &str) {
        let said = format!("{SAYS}{word}");
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.output.read_line(&mut line).expect("the child's output");
            assert!(read > 0, "the child ended before it said '{word}'");
            if line.trim_end().ends_with(&said) {
                return;
            }
        }
    }

    /// Read the child's output until it says `word`, then the rest of that line.
    pub(super) fn said(&mut self, word: &str) -> String {
        let said = format!("{SAYS}{word}");
        let mut line = String::new();
        loop {
            line.clear();
            let read = self.output.read_line(&mut line).expect("the child's output");
            assert!(read > 0, "the child ended before it said '{word}'");
            if let Some(at) = line.find(&said) {
                return line[at.saturating_add(said.len())..].trim().to_owned();
            }
        }
    }

    /// Wait for the child to end by itself: how it ended.
    pub(super) fn ended(mut self) -> std::process::ExitStatus {
        self.process.wait().expect("a reaped child")
    }

    /// Kill the child with SIGKILL and reap it.
    pub(super) fn kill(mut self) {
        self.process.kill().expect("a kill");
        let status = self.process.wait().expect("a reaped child");
        assert_eq!(status.signal(), Some(9), "the child died of SIGKILL, not of {status}");
    }
}

/// A subscriber killed with samples queued, held, released, or while its `WaitSet` waits:
/// the publisher keeps sending without waiting, and once a node of the dead one's name
/// reclaims it, every slot of the pool is free (SHM-P2, SHM-P4) and a new subscriber in
/// the reclaimed table slot gets only what was sent after it joined. The domain directory
/// then holds no file of the dead node: its bell, its graph mark and its node file are gone.
#[test]
fn a_subscriber_killed_at_any_step_leaves_no_slot_held() {
    // The step, the samples it holds, and the frames sent before the kill.
    for (step, held, sent) in
        [("queued", 0, 6), ("holding", 2, 6), ("released", 0, 6), ("waiting", 0, 0)]
    {
        let topic = format!("/kill/subscriber/{step}");
        let node = format!("kill_subscriber_{step}");
        // Steady time stands still: no loan's probe (`SHM-K7`) reclaims the dead subscriber
        // before the node of its name does.
        let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000_000));
        let transport = super::clocked("kill_parent", &clock);
        let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
        let directory = crate::domain::directory().expect("the domain directory");
        let before = paths_under(directory);

        let mut peer = Peer::start(&format!("subscriber {node} {topic} {step} {held}"));
        peer.wait_for("subscribed");
        // Admitted, and probed alive: the next probe is due 5 s of steady time later.
        publisher.housekeep();
        for sequence in 1..=sent {
            send(&publisher, PARENT, sequence).expect("a send to a live subscriber");
        }
        peer.tell("go");
        peer.wait_for("ready");
        assert_eq!(publisher.subscriber_count(), Some(1), "{step}: live subscriber counted");
        assert_eq!(publisher.min_subscriber_buffer(), Some(DEPTH), "{step}: live depth reported");
        peer.kill();
        assert_eq!(publisher.subscriber_count(), Some(0), "{step}: dead subscriber not counted");
        assert_eq!(publisher.min_subscriber_buffer(), None, "{step}: dead depth not reported");

        for sequence in 101..=110 {
            send(&publisher, PARENT, sequence).expect("a send never waits for a dead subscriber");
        }
        let (free, slots) = publisher.pool();
        assert!(free < slots, "{step}: the dead subscriber holds slots until it is reclaimed");

        let reclaimer = Transport::with_name(&node).expect("a node that reclaims its dead run");
        assert_eq!(publisher.pool(), (slots, slots), "{step}: every slot is free again");
        let mut expected = before;
        let id = reclaimer.node_id().and_then(|id| u64::try_from(id).ok());
        expected.insert(crate::registry::node_path(directory, id.expect("a node id")));
        // The publisher keeps the dead subscriber's chunk and region until its next
        // housekeeping.
        let port = publisher.port_id();
        let mut left = paths_under(directory);
        left.retain(|path| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            crate::chunk::port_of_name(name) != Some(port)
        });
        expected.retain(|path| {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            crate::chunk::port_of_name(name) != Some(port)
        });
        assert_eq!(left, expected, "{step}: nothing of the dead node is left");

        let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
        subscriber.with_entry(|_, index| assert_eq!(index, 0, "the reclaimed table slot"));
        send(&publisher, PARENT, 200).expect("a send");
        assert_eq!(drain(&subscriber), [200], "{step}: nothing of the dead subscriber's queue");
    }
}

/// A publisher killed holding a loan, after sends, or both: the subscriber gets the whole
/// frames its queue kept and nothing of the loan; once reclaimed, the publisher's segment
/// is gone while a sample of it stays readable (SHM-D1), and a new publisher reaches the
/// subscriber.
#[test]
fn a_publisher_killed_at_any_step_leaves_only_whole_frames() {
    // The step, the frames sent before it, and the sequences the subscriber then gets.
    let cases: [(&str, u64, &[u64]); 3] =
        [("loaned", 0, &[]), ("sent", 6, &[3, 4, 5, 6]), ("loaned", 6, &[3, 4, 5, 6])];
    for (step, sent, expected) in cases {
        let topic = format!("/kill/publisher/{step}/{sent}");
        let node = format!("kill_publisher_{step}_{sent}");
        // Steady time stands still: no loan's probe (`SHM-K7`) reclaims the dead subscriber
        // before the node of its name does.
        let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000_000));
        let transport = super::clocked("kill_parent", &clock);

        let mut peer = Peer::start(&format!("publisher {node} {topic} {step} {sent}"));
        peer.wait_for("published");
        let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
        peer.tell("go");
        peer.wait_for("ready");
        peer.kill();
        assert_eq!(subscriber.publisher_count(), Ok(0), "a dead publisher is not counted");

        let first = subscriber.try_receive().expect("a receive");
        let rest = drain(&subscriber);
        let received: Vec<u64> =
            first.iter().map(|sample| whole_frame(sample).1).chain(rest).collect();
        assert_eq!(received, expected, "{step} after {sent}: the last {DEPTH}, in order");

        let _reclaimer = Transport::with_name(&node).expect("a node that reclaims its dead run");
        assert!(!subscriber.has_publisher_ports(), "the dead publisher's port is removed");
        if let Some(sample) = first {
            assert_eq!(whole_frame(&sample), (2, 3), "a held sample outlives the unlinked file");
        }

        let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a new publisher");
        send(&publisher, PARENT, 1).expect("a send");
        assert_eq!(drain(&subscriber), [1], "the subscriber reads the new publisher");
    }
}

/// The only publisher of a topic is killed: a publisher of another node opens the topic
/// with no `hypha clean` (#678). The dead one's segment is gone, and its table entry.
#[test]
fn a_publisher_of_another_node_replaces_a_killed_only_publisher() {
    let topic = "/kill/single";
    let transport = Transport::with_name("kill_single_parent").expect("a transport");
    let mut peer = Peer::start(&format!("publisher kill_single_child {topic} single 0"));
    peer.wait_for("published");
    peer.kill();

    let publisher = transport.publish(&spec(topic, DEPTH)).expect("the dead one is replaced");
    let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("a subscriber");
    send(&publisher, PARENT, 1).expect("a send");
    assert_eq!(drain(&subscriber), [1]);
    let entries =
        subscriber.with_entry(|control, _| control.publishers().count()).expect("a stream");
    assert_eq!(entries, 1, "only the new publisher is listed");
}

/// A subscriber restarted under a new node name 20 times, each run killed: the dead runs
/// do not hold the stream's slots, so the next subscriber is not refused (#678).
#[test]
fn a_subscriber_restarted_under_new_names_does_not_leak_its_slot() {
    let topic = "/kill/restarts";
    let transport = Transport::with_name("kill_restarts_parent").expect("a transport");
    let publisher = transport.publish(&spec(topic, DEPTH)).expect("a publisher");
    for run in 0..20 {
        let mut peer = Peer::start(&format!("subscriber kill_restarts_{run} {topic} queued 0"));
        peer.wait_for("subscribed");
        peer.kill();
    }
    let subscriber = transport.subscribe(&spec(topic, DEPTH)).expect("the 21st subscribes");
    send(&publisher, PARENT, 1).expect("a send");
    assert_eq!(drain(&subscriber), [1]);
    let held = subscriber.with_entry(|control, _| control.subscribers().count());
    assert_eq!(held, Some(1), "no dead subscriber is listed");
}
