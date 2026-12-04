//! Subscriber depth must fit the service buffer limit; unset, it is the limit.
#![cfg(target_os = "linux")]

use hypha_core::port::{PortError, TopicSpec};
use hypha_shm::Transport;

#[test]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
fn subscriber_depth_above_the_service_limit_is_refused() {
    let transport = Transport::new().expect("a transport: /dev/shm must be writable");
    let dir = std::env::temp_dir().join(format!("hypha_depth_log_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("log dir");
    let table: toml::Table =
        "console = false\n[sink.main]\npath = \"depth.log\"\n".parse().expect("log table");
    hypha_log::commit(hypha_log::prepare(&table, &dir.join("node.toml")).expect("prepare"))
        .expect("commit");

    let _publisher = transport
        .publish(&TopicSpec::new("/subscriber_depth_limit").with_type("std_msgs/String"))
        .expect("publisher creates the service");
    let spec = TopicSpec::new("/subscriber_depth_limit").with_type("std_msgs/String").keeping(33);
    assert!(matches!(transport.subscribe(&spec), Err(PortError::ResourceLimit)));
    let text = std::fs::read_to_string(dir.join("depth.log")).expect("log file");
    assert!(
        text.contains("depth 33 exceeds the 32 the stream's QoS policy allows"),
        "log file holds: {text}"
    );
    assert!(!text.contains("hypha clean"), "log file holds: {text}");
    std::fs::remove_dir_all(&dir).expect("remove log dir");
}

#[test]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
fn an_unset_subscriber_depth_is_the_service_maximum() {
    let transport = Transport::new().expect("a transport: /dev/shm must be writable");
    let _publisher = transport
        .publish(&TopicSpec::new("/subscriber_depth_unset").with_type("std_msgs/String"))
        .expect("publisher creates the service");
    let spec = TopicSpec::new("/subscriber_depth_unset").with_type("std_msgs/String");
    let subscriber = transport.subscribe(&spec).expect("a subscriber with no depth");
    assert_eq!(subscriber.buffer_size(), hypha_shm::qos::DEFAULT_MAX_DEPTH);
}
