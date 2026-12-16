#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! A node created without a parameter file beside a prepared configuration shares it: the
//! C++ SDK's second `Node` of a process relies on this (#208). A node that names another
//! file is refused with its cause (`node_creation_error_lines.rs`).

mod common;
use crate::common::{c_text, unique};

use std::ptr;

use hypha_ffi::*;

#[test]
fn a_node_without_a_file_shares_the_configuration_loaded_from_one() {
    let path = std::env::temp_dir().join(format!("hypha_node_shares_{}.toml", std::process::id()));
    std::fs::write(&path, "gain = 1\n").expect("write the parameter file");
    let text = path.to_str().expect("a UTF-8 path");
    let config = Box::into_raw(Box::new(
        hypha_node::safe::config_create(Some(text)).expect("the parameter file loads"),
    ));

    let name = c_text(&unique("node_shares"));
    let mut node = ptr::null_mut();
    // SAFETY: the name holds its length, no file is named, `config` is live and `node` is
    // one writable pointer.
    let status = unsafe {
        hypha_node_create(
            name.as_ptr(),
            name.as_bytes().len(),
            ptr::null(),
            0,
            config,
            &raw mut node,
        )
    };
    assert_eq!(status, HyphaStatus::Ok);

    // SAFETY: `node` is live, and so is its configuration.
    let shared = unsafe { &*hypha_node_config(node) };
    let unread = hypha_node::safe::config_unread_keys(shared, "");
    assert_eq!(unread, "gain", "the node holds the file of the configuration");

    // SAFETY: `node` is live and not used afterwards; `config` came from `Box::into_raw` above.
    unsafe {
        hypha_node_destroy(node);
        drop(Box::from_raw(config));
    }
    std::fs::remove_file(&path).unwrap_or_default();
}
