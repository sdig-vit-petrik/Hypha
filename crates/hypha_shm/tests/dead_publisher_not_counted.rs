//! A crashed publisher is not counted as connected, and its table entry goes to the next
//! publisher of a full topic.

use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};

use hypha_core::port::TopicSpec;
use hypha_shm::Transport;
use hypha_testkit::unique_name;

/// A helper node that publishes `topic`, ready to be killed.
#[expect(clippy::expect_used, reason = "a test's setup: a helper that does not start fails it")]
fn publishing_helper(topic: &str) -> std::process::Child {
    let node = unique_name("dead_pub_node");
    let mut child = Command::new(env!("CARGO_BIN_EXE_hypha_shm_crash_node_helper"))
        .arg(&node)
        .arg(topic)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn crash_node_helper");
    let stdout = child.stdout.take().expect("helper stdout piped");
    let mut ready = String::new();
    BufReader::new(stdout).read_line(&mut ready).expect("read ready line from helper");
    assert_eq!(ready.trim(), "ready", "the helper publishes before it reports ready");
    child
}

#[test]
fn a_crashed_publisher_stops_being_counted() {
    let topic = format!("/{}", unique_name("dead_pub_topic"));
    let mut child = publishing_helper(&topic);

    let transport = Transport::new().expect("transport");
    let spec = TopicSpec::new(&topic).with_type("std_msgs/String").keeping(2);
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    assert_eq!(subscriber.publisher_count(), Ok(1), "the publisher of a live node is counted");

    child.kill().expect("kill crash_node_helper");
    child.wait().expect("reap killed helper");

    assert_eq!(subscriber.publisher_count(), Ok(0), "the publisher of a dead node is not counted");
}

/// A topic holds 64 publishers, one of them of a node that then dies: a 65th is refused
/// while that node lives, and admitted once its dead entry is reclaimed.
#[test]
fn a_64th_publisher_is_admitted_once_a_dead_one_is_reclaimed() {
    use hypha_core::port::PortError;
    use hypha_core::port::qos::MAX_PUBLISHERS;

    let topic = format!("/{}", unique_name("dead_pub_full"));
    let mut child = publishing_helper(&topic);
    let transport = Transport::new().expect("transport");
    let spec = TopicSpec::new(&topic).with_type("std_msgs/String").keeping(2);
    let publishers: Vec<_> = (1..MAX_PUBLISHERS)
        .map(|_| transport.publish(&spec).expect("a publisher below the limit"))
        .collect();
    assert_eq!(transport.publish(&spec).err(), Some(PortError::ResourceLimit), "the topic is full");

    child.kill().expect("kill crash_node_helper");
    child.wait().expect("reap killed helper");
    let last = transport.publish(&spec).expect("the dead publisher's entry is reclaimed");
    assert_eq!(transport.publish(&spec).err(), Some(PortError::ResourceLimit), "full again");
    drop((last, publishers));
}
