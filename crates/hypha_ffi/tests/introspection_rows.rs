//! The size rule of `hypha_node_introspect`. The rows of the snapshot are tested over the
//! safe function in `hypha_node/tests/runtime/introspection.rs`.

mod common;
use crate::common::{create_node, unique};

use std::ptr;

use hypha_ffi::*;

#[test]
fn the_snapshot_call_reports_the_required_length_when_the_buffer_is_too_small() {
    let node = create_node(&unique("introspection_len"));
    let mut required = 0_usize;
    assert_eq!(
        unsafe { hypha_node_introspect(node, ptr::null_mut(), 0, &raw mut required) },
        HyphaStatus::TooLarge
    );
    assert!(required > 0);
    let mut small = vec![0_u8; required - 1];
    let mut reported = 0_usize;
    assert_eq!(
        unsafe { hypha_node_introspect(node, small.as_mut_ptr(), small.len(), &raw mut reported) },
        HyphaStatus::TooLarge
    );
    assert_eq!(reported, required);
    let mut buffer = vec![0_u8; required];
    assert_eq!(
        unsafe {
            hypha_node_introspect(node, buffer.as_mut_ptr(), buffer.len(), &raw mut reported)
        },
        HyphaStatus::Ok
    );
    assert_eq!(reported, required);
    unsafe { hypha_node_destroy(node) };
}
