//! A stop of the process ends a wait outside any run. The stop is process-wide and nothing
//! clears it, so this test has a binary of its own.
#![cfg(test)]

use hypha_node::safe;
use hypha_node::timeline::{FrameworkInput, FrameworkTopic, HostOnly};

#[test]
fn a_stop_of_the_process_ends_the_wait_of_a_frame_watch() {
    let name = hypha_testkit::unique_name("watch_stop");
    let node = safe::node_create(&HostOnly, &name, None, None).expect("a node");
    let clock = FrameworkTopic {
        topic: "/clock",
        data_type: "rosgraph_msgs/Clock",
        md5: "a9c97c1d230cfc112e270351a944ee47",
    };
    let input = FrameworkInput::open(&node, clock, 1).expect("an input");
    let mut watch = input.watch(&node).expect("a watch");
    // The stop comes before the wait sleeps, and nothing rings the watch again.
    hypha_sys::signal::request_stop();
    // A wait that misses the stop lasts its whole limit, which the limit of the test run ends.
    assert_eq!(watch.wait(std::time::Duration::from_secs(3600)), Ok(false));
    safe::node_destroy(&node);
}
