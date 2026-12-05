#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires"
)]
//! The buffer and out-parameter rules of `hypha_param_topic` and
//! `hypha_cycle_bind_input_supervision`. The port-table rules are tested over the safe
//! functions in `hypha_node/tests/runtime/ports.rs` and `cycle_rules.rs`.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::supervision::{bind_with_capacity, cycle_with_input};
use crate::common::unique;

use std::os::raw::c_char;
use std::ptr;

use hypha_ffi::*;

/// A name no other test of this process, or another process, uses.
struct Node {
    handle: *mut HyphaNode,
}

impl Node {
    fn with_parameters(text: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{}.toml", unique("param_topic")));
        std::fs::write(&path, text).expect("parameter file");
        let name = unique("param_topic");
        let path_text = path.to_str().expect("UTF-8 path");
        let mut handle = ptr::null_mut();
        let status = unsafe {
            hypha_node_create(
                name.as_ptr().cast::<c_char>(),
                name.len(),
                path_text.as_ptr().cast::<c_char>(),
                path_text.len(),
                ptr::null(),
                &raw mut handle,
            )
        };
        std::fs::remove_file(&path).expect("remove parameter file");
        assert_eq!(status, HyphaStatus::Ok);
        Self { handle }
    }

    fn topic(
        &self,
        direction: u32,
        name: &str,
        rule: u32,
        capacity: usize,
    ) -> (HyphaStatus, String, usize) {
        let mut buffer = vec![0_u8; capacity];
        let mut length = 0_usize;
        let status = unsafe {
            hypha_param_topic(
                self.handle,
                direction,
                name.as_ptr().cast::<c_char>(),
                name.len(),
                rule,
                buffer.as_mut_ptr().cast::<c_char>(),
                buffer.len(),
                &raw mut length,
            )
        };
        let text = buffer
            .get(..length.min(capacity))
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
        (status, text.unwrap_or_default(), length)
    }
}

const REQUIRED: u32 = HYPHA_PORT_TOPIC_REQUIRED;

/// The checks of one call to `hypha_param_port_supervision`.
#[derive(Clone, Copy)]
#[expect(clippy::struct_excessive_bools, reason = "the four flags of the C call")]
struct Check {
    silence: bool,
    stagnation: bool,
    takes_topic: bool,
    read_limits: bool,
}

/// Both checks declared, a port that takes a topic, limits read.
const ALL: Check = Check { silence: true, stagnation: true, takes_topic: true, read_limits: true };

#[derive(Debug)]
struct Outcome {
    status: HyphaStatus,
    detail: String,
    length: usize,
    limits: HyphaSupervisionLimits,
}

impl Node {
    fn supervision(&self, direction: u32, name: &str, check: Check, capacity: usize) -> Outcome {
        assert_eq!(direction, HYPHA_PORT_INPUT, "supervision is bound to inputs");
        let cycle = unsafe { cycle_with_input(self.handle, check.read_limits) };
        let bound = unsafe {
            bind_with_capacity(
                cycle,
                self.handle,
                0,
                name,
                (check.silence, check.stagnation, check.takes_topic),
                capacity,
            )
        };
        Outcome {
            status: bound.status,
            detail: bound.detail,
            length: bound.length,
            limits: bound.limits,
        }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        unsafe { hypha_node_destroy(self.handle) };
    }
}

const PARAMETERS: &str = "[ports.inputs.speed]\ntopic = \"/odom_speed\"\n";

#[test]
fn a_too_small_buffer_reports_the_length() {
    let node = Node::with_parameters(PARAMETERS);
    let (status, _, length) = node.topic(HYPHA_PORT_INPUT, "speed", REQUIRED, 4);
    assert_eq!((status, length), (HyphaStatus::TooLarge, 11));
    assert_eq!(
        node.topic(HYPHA_PORT_INPUT, "speed", REQUIRED, 64),
        (HyphaStatus::Ok, "/odom_speed".to_string(), 11)
    );
}

const KEYS_PARAMETERS: &str = r#"[ports.inputs.colour_port]
topic = "/colour"
colour = "red"

[ports.inputs.unlimited]
topic = "/unlimited"
"#;

#[test]
fn a_too_small_buffer_for_a_detail_reports_the_length() {
    let node = Node::with_parameters(KEYS_PARAMETERS);
    let outcome = node.supervision(HYPHA_PORT_INPUT, "colour_port", ALL, 3);
    assert_eq!((outcome.status, outcome.length), (HyphaStatus::TooLarge, 20));
    let outcome = node.supervision(HYPHA_PORT_INPUT, "colour_port", ALL, 128);
    assert_eq!(outcome.detail, "unknown key 'colour'");
}

/// Call with every output filled with a value that a correct call must overwrite.
fn call_over_garbage(node: &Node, name: &str) -> (HyphaStatus, HyphaSupervisionLimits, usize) {
    let outcome = node.supervision(HYPHA_PORT_INPUT, name, ALL, 128);
    (outcome.status, outcome.limits, outcome.length)
}

#[test]
fn a_refusal_leaves_the_limits_zero_and_reports_its_detail_length() {
    let node = Node::with_parameters(KEYS_PARAMETERS);
    let (status, limits, length) = call_over_garbage(&node, "");
    assert_eq!(status, HyphaStatus::InvalidArgument);
    let reason = "supervision needs a named port";
    assert_eq!((limits, length), (HyphaSupervisionLimits::default(), reason.len()));
    let (status, limits, length) = call_over_garbage(&node, "colour_port");
    assert_eq!(status, HyphaStatus::InvalidArgument);
    assert_eq!((limits, length), (HyphaSupervisionLimits::default(), 20));
    let (status, limits, length) = call_over_garbage(&node, "unlimited");
    assert_eq!(status, HyphaStatus::NotAvailable);
    assert_eq!(limits, HyphaSupervisionLimits::default());
    assert!(length > 0);
}
