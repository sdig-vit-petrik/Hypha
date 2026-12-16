//! The node of a boundary test or a bench over `hypha_node::safe`, as the C functions that have
//! not moved to the bridge take it. Shared by `tests/common` and the bench.
#![allow(dead_code, reason = "each user of this file needs some of it")]

/// A node on the bus, as the C functions that have not moved take it: the data pointer of its
/// `Arc`, which [`destroy_node`] takes back.
pub(crate) fn create_node_with_file(
    name: &str,
    parameters: Option<&std::path::Path>,
) -> *mut hypha_ffi::HyphaNode {
    let file = parameters.map(|file| file.to_str().expect("a UTF-8 path"));
    let node = hypha_node::safe::node_create(hypha_replay::source(), name, file, None)
        .expect("the node is created");
    std::sync::Arc::into_raw(node).cast_mut()
}

/// Leave the bus and drop the handle of [`create_node`], as the destroy of a node did.
///
/// # Safety
/// `node` came from [`create_node`] and is destroyed once.
pub(crate) unsafe fn destroy_node(node: *mut hypha_ffi::HyphaNode) {
    // SAFETY: the pointer came from `Arc::into_raw`, once.
    let node = unsafe { std::sync::Arc::from_raw(node) };
    hypha_node::safe::node_destroy(&node);
}

/// The default `WaitSet` of `node` as the C functions that have not moved take it.
///
/// # Safety
/// `node` is live.
pub(crate) unsafe fn default_waitset(
    node: *mut hypha_ffi::HyphaNode,
) -> *mut hypha_ffi::waitset::HyphaWaitSet {
    // SAFETY: live by the caller; the extra share is given back at once.
    unsafe { std::sync::Arc::increment_strong_count(node) };
    // SAFETY: the count was raised above, so this handle owns a share of its own.
    let shared = unsafe { std::sync::Arc::from_raw(node) };
    hypha_node::waitset::configuration::with_default_waitset(&shared, |set| {
        std::ptr::from_ref(set).cast_mut()
    })
    .expect("the default WaitSet")
}
