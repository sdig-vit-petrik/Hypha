//! The C ABI wrappers of `hypha_node::introspection_abi`.

use crate::boundary::{borrow_bytes_mut, handle_ref, write_out};
use crate::status::try_guard;
use hypha_core::message::EncodeInto as _;
use hypha_node::safe::{HyphaNode, node_introspect};
use hypha_node::status::HyphaStatus;

/// Copy a snapshot of `node`, taken now, into `out` as a ROS 1 serialized
/// `hypha_msgs/NodeIntrospection`.
///
/// `out_len` receives the snapshot length. When `capacity` is smaller, nothing is copied
/// and `TooLarge` is returned; a retry takes a new snapshot, which may have grown. `out`
/// may be null only when `capacity` is 0. The caller owns `out`.
/// # Safety
/// `node` must be a live node. `out` must be null or point to `capacity`
/// writable bytes. `out_len` must point to a writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_introspect(
    node: *const HyphaNode,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard(|| {
        let session = unsafe { handle_ref(node) }?;
        if out_len.is_null() || (out.is_null() && capacity > 0) {
            return Err(HyphaStatus::InvalidArgument);
        }
        let message = node_introspect(session);
        let length = message.encoded_len();
        unsafe { write_out(out_len, length) }?;
        if length > capacity {
            return Err(HyphaStatus::TooLarge);
        }
        let buffer = unsafe { borrow_bytes_mut(out, length) }?;
        message.encode_into(buffer).map(drop).map_err(|_| HyphaStatus::Backend)
    })
}
