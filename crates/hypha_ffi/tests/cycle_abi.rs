#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! C ABI contracts of input sources and cycles: the arguments a call refuses, who owns a
//! handle after a refusal, the image and emission calls of a step, and what a destroy
//! detaches. The node's registration and step rules are tested in `hypha_node/tests/runtime`,
//! the capture and trigger rules in `hypha_cycle` and `hypha_cycle`.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::cycle::{CONTINUE, empty_step};
use crate::common::replay::{SERIAL, create_pubsub, create_waitset, send_payload};
use crate::common::{create_node, unique};

use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

use hypha_ffi::waitset::*;
use hypha_ffi::*;

#[path = "cycle_abi/boundary.rs"]
mod boundary;
#[path = "cycle_abi/emission.rs"]
mod emission;
#[path = "cycle_abi/execution.rs"]
mod execution;
#[path = "cycle_abi/trigger.rs"]
mod trigger;

/// A node with its `WaitSet`, and a fresh topic's publisher and subscriber, four deep. The
/// node goes with the rig; the test destroys or gives away the rest.
struct Rig {
    node: *mut HyphaNode,
    waitset: *mut HyphaWaitSet,
    publisher: *mut HyphaPublisher,
    subscriber: *mut HyphaSubscriber,
    _serial: MutexGuard<'static, ()>,
}

impl Rig {
    fn new(label: &str) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let node = create_node(&unique(label));
        // SAFETY: `node` is the live node just created.
        let waitset = unsafe { create_waitset(node) };
        // SAFETY: as above.
        let (publisher, subscriber) =
            unsafe { create_pubsub(node, &format!("/{}", unique(label)), 4) };
        Self { node, waitset, publisher, subscriber, _serial: serial }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: the node is live and destroyed once, after every handle of the test.
        unsafe { hypha_node_destroy(self.node) };
    }
}
