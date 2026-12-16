#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! C ABI boundary values and invalid arguments, called as a C client calls them.

mod common;
use crate::common::c_text_opt as c_text;
use crate::common::{create_node, unique};

use std::ptr;

use hypha_core::parameters::ParamValue;
use hypha_ffi::*;

unsafe fn create_node_with_parameters(name: &str, parameters: &str) -> *mut HyphaNode {
    let Some(name) = c_text(name) else { return ptr::null_mut() };
    let path = std::env::temp_dir().join(unique("parameters.toml"));
    if std::fs::write(&path, parameters).is_err() {
        return ptr::null_mut();
    }
    let Some(path_text) = path.to_str().and_then(c_text) else { return ptr::null_mut() };
    let mut node = ptr::null_mut();
    let status = unsafe {
        hypha_node_create(
            name.as_ptr(),
            name.as_bytes().len(),
            path_text.as_ptr(),
            path_text.as_bytes().len(),
            ptr::null(),
            &raw mut node,
        )
    };
    let _removed = std::fs::remove_file(path);
    assert_eq!(status, HyphaStatus::Ok);
    node
}

#[test]
fn node_and_parameter_apis_report_invalid_arguments() {
    let mut ok = 7_u8;
    assert_eq!(unsafe { hypha_node_ok(ptr::null(), &raw mut ok) }, HyphaStatus::InvalidArgument);
    assert_eq!(ok, 7, "a refused call writes nothing");
    unsafe { hypha_node_shutdown(ptr::null_mut()) };
    unsafe { hypha_node_destroy(ptr::null_mut()) };
    let node = unsafe { create_node_with_parameters(&unique("node_errors"), "name='value'\n") };
    assert!(!node.is_null());
    // SAFETY: `node` is live, and so is its configuration.
    let config = unsafe { &*hypha_node_config(node) };
    let name = hypha_node::safe::config_value(config, "name");
    assert_eq!(name, hypha_node::safe::ParamRead::Found(&ParamValue::Text("value".to_owned())));
    let (mut graph, mut nodes) = (ptr::null_mut(), 0);
    let status = unsafe { hypha_graph_snapshot_nodes(&raw mut graph, &raw mut nodes) };
    assert_eq!(status, HyphaStatus::Ok);
    assert!(nodes > 0, "this node is listed");
    unsafe { hypha_graph_destroy(graph) };
    unsafe { hypha_node_destroy(node) };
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
        hypha_node_destroy(owner);
        hypha_node_destroy(reader);
    }
}
