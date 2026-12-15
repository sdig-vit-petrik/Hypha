//! A bounded publisher says at start what its pool reserves, so a pool that is far too large
//! is read in the log and not found in `/dev/shm` (issue 241).

use hypha_core::port::{PayloadCapacity, TopicSpec};
use hypha_shm::Transport;
use hypha_testkit::unique_name;

#[test]
fn a_large_publisher_logs_its_pool_and_a_small_one_does_not_at_info() {
    let dir = std::env::temp_dir().join(unique_name("hypha_pool_log"));
    std::fs::create_dir_all(&dir).expect("log dir");
    let table: toml::Table =
        "console = false\nlevel = \"info\"\n[sink.main]\npath = \"pool.log\"\n"
            .parse()
            .expect("log table");
    hypha_log::commit(hypha_log::prepare(&table, &dir.join("node.toml")).expect("prepare"))
        .expect("commit");

    let transport = Transport::with_name(&unique_name("pool_log")).expect("transport");
    let camera = format!("/{}", unique_name("pool_camera"));
    let tiny = format!("/{}", unique_name("pool_tiny"));
    // A publisher with no subscriber names the port of one default subscriber: its queue of
    // 32 and 2 borrowed samples, the latch and 2 loans: 37 slots.
    let _camera = transport
        .publish(
            &TopicSpec::new(&camera)
                .with_type("hypha_test/Data")
                .with_payload_capacity(PayloadCapacity::Bounded(50_000)),
        )
        .expect("camera publisher");
    let _tiny = transport
        .publish(
            &TopicSpec::new(&tiny)
                .with_type("hypha_test/Data")
                .with_payload_capacity(PayloadCapacity::Bounded(64)),
        )
        .expect("tiny publisher");

    let text = std::fs::read_to_string(dir.join("pool.log")).expect("log file");
    let page = usize::try_from(hypha_sys::shm::page_size()).expect("a page");
    let port = hypha_shm::qos::port_bytes(&[32], 2, 50_000, page);
    let expected = format!(
        "topic '{camera}' publisher port: 37 slots of 50056 bytes, {} bytes of shared memory for \
         one subscriber of the default queue (it has none yet);",
        port.shm
    );
    assert!(text.contains(&expected), "log file holds: {text}");
    assert!(!text.contains(&format!("topic '{tiny}' publisher port")), "log file holds: {text}");
    std::fs::remove_dir_all(&dir).expect("remove log dir");
}
