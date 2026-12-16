#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! C ABI boundary values and invalid arguments, called as a C client calls them.

mod common;
use crate::common::{create_node, unique};

use std::ptr;

use hypha_ffi::*;

#[test]
fn a_node_listing_includes_the_node_that_asks() {
    let node = create_node(&unique("node_listed"));
    let (mut graph, mut nodes) = (ptr::null_mut(), 0);
    let status = unsafe { hypha_graph_snapshot_nodes(&raw mut graph, &raw mut nodes) };
    assert_eq!(status, HyphaStatus::Ok);
    assert!(nodes > 0, "this node is listed");
    unsafe { hypha_graph_destroy(graph) };
    unsafe { crate::common::destroy_node(node) };
}

#[test]
fn a_topic_listing_counts_the_ports_of_other_nodes_only() {
    let topic = format!("/{}", unique("listed"));
    let (owner, reader) =
        (create_node(&unique("lists_owner")), create_node(&unique("lists_reader")));
    let (publisher, subscriber) = unsafe { common::replay::create_pubsub(owner, &topic, 1) };
    let listing = |node: *mut HyphaNode| {
        let (mut graph, mut nodes, mut topics) = (ptr::null_mut(), 0, 0);
        let status =
            unsafe { hypha_graph_snapshot(node, &raw mut graph, &raw mut nodes, &raw mut topics) };
        assert_eq!(status, HyphaStatus::Ok);
        let listed = (0..topics)
            .filter_map(|index| {
                let mut info = std::mem::MaybeUninit::<HyphaTopicInfo>::uninit();
                assert_eq!(
                    unsafe { hypha_graph_topic(graph, index, info.as_mut_ptr()) },
                    HyphaStatus::Ok
                );
                let info = unsafe { info.assume_init() };
                let name =
                    unsafe { std::slice::from_raw_parts(info.name.cast::<u8>(), info.name_len) };
                (name == topic.as_bytes()).then_some((info.publishers, info.subscribers))
            })
            .collect::<Vec<_>>();
        unsafe { hypha_graph_destroy(graph) };
        listed
    };
    assert_eq!(listing(reader), [(1, 1)], "the other node's publisher and subscriber");
    assert_eq!(listing(owner), [(0, 0)], "a node's own ports are left out");
    unsafe {
        hypha_subscriber_destroy(subscriber);
        hypha_publisher_destroy(publisher);
        crate::common::destroy_node(owner);
        crate::common::destroy_node(reader);
    }
}
