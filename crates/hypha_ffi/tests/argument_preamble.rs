#![cfg(test)]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "each block calls the C ABI with handles and buffers this test made and keeps live, as the called function's `# Safety` section requires; a block may make several such calls on the same handles"
)]
//! The argument preamble of every exported function, in one table.
//! A function the header declares and the table does not name fails
//! `every_header_function_has_a_row`.

mod common;
use crate::common::replay::{create_pubsub, create_waitset};
use crate::common::{c_text, create_node, empty_config_value, unique};

use std::ptr::{null, null_mut};

use hypha_ffi::*;

/// Live handles that a row with a valid handle and one invalid argument uses.
struct Live {
    node: *mut HyphaNode,
    config: *const HyphaConfig,
    waitset: *mut HyphaWaitSet,
    publisher: *mut HyphaPublisher,
    subscriber: *mut HyphaSubscriber,
}

impl Live {
    fn new() -> Self {
        let node = create_node(&unique("preamble"));
        let config = unsafe { hypha_node_config(node) };
        let waitset = unsafe { create_waitset(node) };
        let (publisher, subscriber) =
            unsafe { create_pubsub(node, &format!("/{}", unique("preamble")), 1) };
        Self { node, config, waitset, publisher, subscriber }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        unsafe {
            hypha_subscriber_destroy(self.subscriber);
            hypha_publisher_destroy(self.publisher);
            hypha_node_destroy(self.node);
        }
    }
}

const INVALID: HyphaStatus = HyphaStatus::InvalidArgument;

/// The functions that take no pointer and no code to refuse. Each names its reason.
const NO_PREAMBLE: &[(&str, &str)] = &[
    ("hypha_abi_revision", "no argument"),
    ("hypha_clock_now_nanos", "no argument"),
    ("hypha_clock_steady_now_nanos", "no argument"),
    ("hypha_clock_is_sim_time", "no argument"),
    ("hypha_clock_disable_sim_time", "no argument"),
    ("hypha_clock_enable_sim_time", "a negative start is refused; abi_boundary_values"),
    ("hypha_clock_set_sim_time", "a negative time is refused; abi_boundary_values"),
    ("hypha_clock_advance_sim_time", "a negative span is refused; abi_boundary_values"),
    ("hypha_log_enabled", "an unknown level or a null output is refused; log_boundary"),
    ("hypha_log_write", "an unknown level or a null text with a length is refused; log_boundary"),
];

/// Headless step cycle with no configuration and no port, for the rows that need a live one.
fn step_cycle() -> *mut HyphaStepCycle {
    let mut out = null_mut();
    // SAFETY: a null configuration is allowed; the name and `out` are valid.
    let status = unsafe { hypha_step_cycle_create(null(), 0, &raw mut out) };
    assert_eq!(status, HyphaStatus::Ok);
    out
}

/// A listing of the bus seen from `node`, with its node and topic counts.
fn snapshot(node: *const HyphaNode) -> (*mut HyphaGraph, usize, usize) {
    let (mut graph, mut nodes, mut topics) = (null_mut(), 0, 0);
    let status =
        unsafe { hypha_graph_snapshot(node, &raw mut graph, &raw mut nodes, &raw mut topics) };
    assert_eq!(status, HyphaStatus::Ok);
    (graph, nodes, topics)
}

struct Row {
    name: &'static str,
    check: fn(&Live),
}

macro_rules! rows {
    ($($name:ident => |$live:ident| $body:block)*) => {
        &[$(Row { name: stringify!($name), check: |$live: &Live| $body }),*]
    };
}

/// Every function with a preamble, in header order.
static ROWS: &[Row] = rows! {
    hypha_config_create => |_live| {
        assert_eq!(unsafe { hypha_config_create(null(), 0, null_mut()) }, INVALID);
    }
    hypha_config_destroy => |_live| { unsafe { hypha_config_destroy(null_mut()) } }
    hypha_node_config => |_live| { assert_eq!(unsafe { hypha_node_config(null()) }, null()) }
    hypha_config_unread_keys => |live| {
        assert_eq!(
            unsafe { hypha_config_unread_keys(null(), null(), 0, null_mut(), 0, &mut 0) },
            INVALID
        );
        assert_eq!(
            unsafe { hypha_config_unread_keys(live.config, null(), 0, null_mut(), 0, null_mut()) },
            INVALID
        );
    }
    hypha_config_key_hint => |live| {
        let key = "a".as_ptr().cast();
        assert_eq!(
            unsafe { hypha_config_key_hint(null(), key, 1, null_mut(), 0, &mut 0) },
            INVALID
        );
        assert_eq!(
            unsafe { hypha_config_key_hint(live.config, null(), 1, null_mut(), 0, &mut 0) },
            INVALID
        );
        assert_eq!(
            unsafe { hypha_config_key_hint(live.config, key, 1, null_mut(), 0, null_mut()) },
            INVALID
        );
    }
    hypha_config_ignore => |live| {
        let key = "a".as_ptr().cast();
        let reason = "b".as_ptr().cast();
        // SAFETY: a null configuration is refused before either text is read.
        let null_config = unsafe { hypha_config_ignore(null(), key, 1, reason, 1) };
        assert_eq!(null_config, INVALID);
        // SAFETY: a null key with a length is refused before it is read.
        let null_key = unsafe { hypha_config_ignore(live.config, null(), 1, reason, 1) };
        assert_eq!(null_key, INVALID);
        // SAFETY: a null reason with a length is refused before it is read.
        let null_reason = unsafe { hypha_config_ignore(live.config, key, 1, null(), 1) };
        assert_eq!(null_reason, INVALID);
    }
    hypha_config_resolve_key => |live| {
        let mut length = 0_usize;
        let name = "map";
        assert_eq!(
            unsafe {
                hypha_config_resolve_key(
                    null(), name.as_ptr().cast(), name.len(), null_mut(), 0, &raw mut length,
                )
            },
            INVALID
        );
        assert_eq!(
            unsafe {
                hypha_config_resolve_key(live.config, null(), 0, null_mut(), 0, &raw mut length)
            },
            INVALID,
            "an empty key"
        );
        assert_eq!(
            unsafe {
                hypha_config_resolve_key(
                    live.config, name.as_ptr().cast(), name.len(), null_mut(), 0, null_mut(),
                )
            },
            INVALID,
            "a null length"
        );
    }
    hypha_cycle_set_clock_driver => |_live| {
        assert_eq!(unsafe { hypha_cycle_set_clock_driver(null_mut(), null()) }, INVALID);
    }
    hypha_cycle_expect_participant => |_live| {
        assert_eq!(unsafe { hypha_cycle_expect_participant(null_mut(), null(), 0) }, INVALID);
    }
    hypha_cycle_image_sample => |_live| {
        assert_eq!(unsafe { hypha_cycle_image_sample(0, 0, 0, null_mut()) }, INVALID);
    }
    hypha_cycle_emission_reserve => |_live| {
        assert_eq!(unsafe { hypha_cycle_emission_reserve(0, 0, 0, null_mut()) }, INVALID);
    }
    hypha_cycle_emission_lend => |_live| {
        let mut out = null_mut();
        let mut token = 7;
        assert_eq!(
            unsafe { hypha_cycle_emission_lend(0, 0, 8, &raw mut out, &raw mut token) },
            INVALID
        );
    }
    hypha_cycle_emission_send => |_live| {
        assert_eq!(unsafe { hypha_cycle_emission_send(0, 0, 0) }, INVALID);
    }
    hypha_cycle_emission_return => |_live| {
        assert_eq!(unsafe { hypha_cycle_emission_return(0, 0) }, INVALID);
    }
    hypha_cycle_emission_set_deadline => |_live| {
        assert_eq!(unsafe { hypha_cycle_emission_set_deadline(0, 0, 1) }, INVALID);
    }
    hypha_cycle_emission_commit => |_live| {
        assert_eq!(unsafe { hypha_cycle_emission_commit(0) }, INVALID);
    }
    hypha_cycle_image_binding => |_live| {
        assert_eq!(unsafe { hypha_cycle_image_binding(0, 0, null_mut()) }, INVALID);
    }
    hypha_cycle_image_held => |_live| {
        assert_eq!(unsafe { hypha_cycle_image_held(0, 0, null_mut()) }, INVALID);
    }
    hypha_cycle_image_reject_sample => |_live| {
        assert_eq!(unsafe { hypha_cycle_image_reject_sample(0, 0, 0, null_mut()) }, INVALID);
    }
    hypha_cycle_image_alive => |_live| {
        assert_eq!(unsafe { hypha_cycle_image_alive(0, 0, 0) }, INVALID);
    }
    hypha_cycle_bind_input_supervision => |_live| {
        assert_eq!(
            unsafe {
                hypha_cycle_bind_input_supervision(
                    null_mut(), 0, null(), null_mut(), null_mut(), 0, &mut 0,
                )
            },
            INVALID
        );
    }
    hypha_cycle_health => |_live| {
        assert_eq!(unsafe { hypha_cycle_health(null(), null_mut()) }, INVALID);
    }
    hypha_cycle_binding => |_live| {
        assert_eq!(unsafe { hypha_cycle_binding(null(), 0, null_mut()) }, INVALID);
    }
    hypha_cycle_create => |_live| {
        assert_eq!(
            unsafe {
                hypha_cycle_create(null_mut(), null(), 0, 0, &mut null_mut(), &mut 0)
            },
            INVALID
        );
    }
    hypha_cycle_bind_input => |_live| {
        assert_eq!(
            unsafe { hypha_cycle_bind_input(null_mut(), null_mut(), null(), &mut 0) },
            INVALID
        );
    }
    hypha_cycle_bind_output => |_live| {
        assert_eq!(
            unsafe { hypha_cycle_bind_output(null_mut(), null_mut(), 1, &mut 0) },
            INVALID
        );
    }
    hypha_cycle_set_trigger => |_live| {
        assert_eq!(unsafe { hypha_cycle_set_trigger(null_mut(), 0) }, INVALID);
    }
    hypha_cycle_set_class_based => |_live| {
        assert_eq!(unsafe { hypha_cycle_set_class_based(null_mut(), 1) }, INVALID);
    }
    hypha_cycle_commit => |_live| { assert_eq!(unsafe { hypha_cycle_commit(null_mut()) }, INVALID) }
    hypha_cycle_destroy => |_live| { unsafe { hypha_cycle_destroy(null_mut()) } }
    hypha_input_source_create => |_live| {
        assert_eq!(
            unsafe { hypha_input_source_create(null_mut(), null_mut(), &mut null_mut()) },
            INVALID
        );
    }
    hypha_input_source_destroy => |_live| { unsafe { hypha_input_source_destroy(null_mut()) } }
    hypha_fieldbus_manifest_load => |_live| {
        assert_eq!(unsafe { hypha_fieldbus_manifest_load(null(), 1, &mut null_mut()) }, INVALID);
        assert_eq!(unsafe { hypha_fieldbus_manifest_load(c"m.toml".as_ptr(), 6, null_mut()) }, INVALID);
    }
    hypha_fieldbus_manifest_destroy => |_live| { unsafe { hypha_fieldbus_manifest_destroy(null_mut()) } }
    hypha_fieldbus_manifest_info => |_live| {
        assert_eq!(unsafe { hypha_fieldbus_manifest_info(null(), null_mut()) }, INVALID);
    }
    hypha_fieldbus_route_info => |_live| {
        assert_eq!(unsafe { hypha_fieldbus_route_info(null(), 0, null_mut()) }, INVALID);
    }
    hypha_fieldbus_endpoint_param_info => |_live| {
        assert_eq!(unsafe { hypha_fieldbus_endpoint_param_info(null(), 0, 0, null_mut()) }, INVALID);
    }
    hypha_fieldbus_field_info => |_live| {
        assert_eq!(unsafe { hypha_fieldbus_field_info(null(), 0, 0, null_mut()) }, INVALID);
    }
    hypha_fieldbus_plan_compile => |live| {
        assert_eq!(unsafe { hypha_fieldbus_plan_compile(live.node, null(), 0, &mut null_mut()) }, INVALID);
    }
    hypha_fieldbus_plan_destroy => |_live| { unsafe { hypha_fieldbus_plan_destroy(null_mut()) } }
    hypha_fieldbus_plan_info => |_live| {
        assert_eq!(unsafe { hypha_fieldbus_plan_info(null(), null_mut()) }, INVALID);
    }
    hypha_fieldbus_execute_rx => |_live| {
        let mut written = 0_usize;
        assert_eq!(
            unsafe { hypha_fieldbus_execute_rx(null(), null(), 0, null_mut(), 0, &raw mut written) },
            INVALID
        );
    }
    hypha_fieldbus_execute_tx => |_live| {
        let mut written = 0_usize;
        assert_eq!(
            unsafe { hypha_fieldbus_execute_tx(null_mut(), null(), 0, null_mut(), 0, &raw mut written) },
            INVALID
        );
    }
    hypha_fieldbus_plan_health => |_live| {
        let mut verdict = 0_u32;
        let mut supervision = HyphaSupervisionReport::default();
        let health = |plan, verdict, supervision| unsafe {
            hypha_fieldbus_plan_health(plan, verdict, supervision)
        };
        assert_eq!(health(null(), &raw mut verdict, &raw mut supervision), INVALID);
        assert_eq!(health(null(), null_mut(), null_mut()), INVALID);
    }
    hypha_node_state => |live| {
        let mut length = 0_usize;
        assert_eq!(unsafe { hypha_node_state(null(), null_mut(), 0, &raw mut length) }, INVALID);
        assert_eq!(
            unsafe { hypha_node_state(live.node, null_mut(), 0, null_mut()) },
            INVALID,
            "a null length"
        );
        assert_eq!(
            unsafe { hypha_node_state(live.node, null_mut(), 8, &raw mut length) },
            INVALID,
            "a null buffer with a capacity"
        );
        assert_eq!(
            unsafe { hypha_node_state(live.node, null_mut(), 0, &raw mut length) },
            HyphaStatus::TooLarge,
            "the size query"
        );
        assert!(length > 0);
    }
    hypha_node_set_checks => |live| {
        let name = c_text("Device");
        let one = HyphaNodeCheck {
            name: name.as_ptr(),
            name_len: 6,
            level: 0,
            message: null(),
            message_len: 0,
        };
        assert_eq!(unsafe { hypha_node_set_checks(null(), 1, &raw const one, 1) }, INVALID);
        assert_eq!(
            unsafe { hypha_node_set_checks(live.node, 1, null(), 1) },
            INVALID,
            "a null array with a count"
        );
        let null_name = HyphaNodeCheck { name: null(), ..one };
        assert_eq!(
            unsafe { hypha_node_set_checks(live.node, 1, &raw const null_name, 1) },
            INVALID,
            "a null name"
        );
        let null_message = HyphaNodeCheck { message_len: 3, ..one };
        assert_eq!(
            unsafe { hypha_node_set_checks(live.node, 1, &raw const null_message, 1) },
            INVALID,
            "a null message with a length"
        );
        let not_utf8 = [0xff_u8, 0xfe];
        let bad_text = HyphaNodeCheck { name: not_utf8.as_ptr().cast(), name_len: 2, ..one };
        assert_eq!(
            unsafe { hypha_node_set_checks(live.node, 1, &raw const bad_text, 1) },
            INVALID,
            "a name that is not UTF-8"
        );
        assert_eq!(
            unsafe { hypha_node_set_checks(live.node, 1, null(), 0) },
            HyphaStatus::Ok,
            "no checks need no array"
        );
    }
    hypha_last_error => |_live| {
        assert_eq!(unsafe { hypha_last_error(null_mut(), 0, null_mut()) }, INVALID);
    }
    hypha_publisher_loan_frame => |_live| {
        assert_eq!(
            unsafe { hypha_publisher_loan_frame(null_mut(), 0, &mut null_mut(), &mut null_mut()) },
            INVALID
        );
    }
    hypha_publisher_reserve_frame => |_live| {
        assert_eq!(
            unsafe { hypha_publisher_reserve_frame(null_mut(), 0, &mut null_mut(), &mut null_mut()) },
            INVALID
        );
    }
    hypha_loan_send => |_live| { assert_eq!(unsafe { hypha_loan_send(null_mut(), -1) }, INVALID) }
    hypha_loan_drop => |_live| { unsafe { hypha_loan_drop(null_mut()) } }
    hypha_loan_shrink => |live| {
        assert_eq!(unsafe { hypha_loan_shrink(null_mut(), 0) }, INVALID);
        let mut loan = null_mut();
        let mut payload = null_mut();
        assert_eq!(
            unsafe { hypha_publisher_loan_frame(live.publisher, 8, &raw mut loan, &raw mut payload) },
            HyphaStatus::Ok
        );
        assert_eq!(unsafe { hypha_loan_shrink(loan, 9) }, INVALID);
        assert_eq!(unsafe { hypha_loan_shrink(loan, 3) }, HyphaStatus::Ok);
        unsafe { hypha_loan_drop(loan) };
    }
    hypha_log_module_register => |_live| {
        let mut id: HyphaLogModule = 0;
        assert_eq!(unsafe { hypha_log_module_register(null(), 3, &raw mut id) }, INVALID);
        assert_eq!(
            unsafe { hypha_log_module_register(c"abc".as_ptr(), 3, null_mut()) },
            INVALID
        );
    }
    hypha_node_name => |live| {
        assert_eq!(unsafe { hypha_node_name(null(), null_mut(), 0, &mut 0) }, INVALID);
        assert_eq!(unsafe { hypha_node_name(live.node, null_mut(), 0, null_mut()) }, INVALID);
    }
    hypha_node_create => |_live| {
        assert_eq!(
            unsafe { hypha_node_create(null(), 0, null(), 0, null(), null_mut()) },
            INVALID
        );
        let invalid_name = [0xff_u8];
        let mut node = null_mut();
        assert_eq!(
            unsafe {
                hypha_node_create(
                    invalid_name.as_ptr().cast(), 1, null(), 0, null(), &raw mut node,
                )
            },
            INVALID,
            "a name that is not UTF-8"
        );
        assert!(node.is_null());
    }
    hypha_node_destroy => |_live| { unsafe { hypha_node_destroy(null_mut()) } }
    hypha_node_ok => |live| {
        assert_eq!(unsafe { hypha_node_ok(null(), &mut 0) }, INVALID);
        assert_eq!(unsafe { hypha_node_ok(live.node, null_mut()) }, INVALID);
    }
    hypha_node_shutdown => |_live| { unsafe { hypha_node_shutdown(null_mut()) } }
    hypha_graph_snapshot => |live| {
        let (mut nodes, mut topics) = (0, 0);
        let mut graph = std::ptr::dangling_mut::<HyphaGraph>();
        assert_eq!(unsafe { hypha_graph_snapshot(null(), &raw mut graph, &raw mut nodes, &raw mut topics) }, INVALID);
        assert!(graph.is_null(), "a refused snapshot nulls the listing");
        assert_eq!(unsafe { hypha_graph_snapshot(live.node, null_mut(), &raw mut nodes, &raw mut topics) }, INVALID);
        assert_eq!(unsafe { hypha_graph_snapshot(live.node, &raw mut graph, null_mut(), &raw mut topics) }, INVALID);
        assert_eq!(unsafe { hypha_graph_snapshot(live.node, &raw mut graph, &raw mut nodes, null_mut()) }, INVALID);
        assert!(graph.is_null(), "a refused snapshot writes no listing");
    }
    hypha_graph_snapshot_nodes => |_live| {
        let mut nodes = 0;
        let mut graph = std::ptr::dangling_mut::<HyphaGraph>();
        assert_eq!(unsafe { hypha_graph_snapshot_nodes(null_mut(), &raw mut nodes) }, INVALID);
        assert_eq!(unsafe { hypha_graph_snapshot_nodes(&raw mut graph, null_mut()) }, INVALID);
        assert!(graph.is_null(), "a refused snapshot nulls the listing");
    }
    hypha_graph_node => |live| {
        let mut info = std::mem::MaybeUninit::<HyphaNodeInfo>::uninit();
        assert_eq!(unsafe { hypha_graph_node(null(), 0, info.as_mut_ptr()) }, INVALID);
        let (graph, nodes, _) = snapshot(live.node);
        assert_eq!(unsafe { hypha_graph_node(graph, nodes, info.as_mut_ptr()) }, INVALID, "past the end");
        assert_eq!(unsafe { hypha_graph_node(graph, 0, null_mut()) }, INVALID);
        unsafe { hypha_graph_destroy(graph) };
    }
    hypha_graph_topic => |live| {
        let mut info = std::mem::MaybeUninit::<HyphaTopicInfo>::uninit();
        assert_eq!(unsafe { hypha_graph_topic(null(), 0, info.as_mut_ptr()) }, INVALID);
        let (graph, _, topics) = snapshot(live.node);
        assert_eq!(unsafe { hypha_graph_topic(graph, topics, info.as_mut_ptr()) }, INVALID, "past the end");
        unsafe { hypha_graph_destroy(graph) };
    }
    hypha_graph_destroy => |_live| { unsafe { hypha_graph_destroy(null_mut()) } }
    hypha_topic_validate_public_name => |_live| {
        assert_eq!(unsafe { hypha_topic_validate_public_name(null(), 3) }, INVALID);
    }
    hypha_param_topic => |_live| {
        assert_eq!(
            unsafe {
                hypha_param_topic(
                    null(), HYPHA_PORT_INPUT, null(), 0, HYPHA_PORT_TOPIC_REQUIRED,
                    null_mut(), 0, &mut 0,
                )
            },
            INVALID
        );
    }
    hypha_param_validate_number => |_live| {
        assert_eq!(hypha_param_validate_number(1.0, 99, 0.0, 0.0), INVALID);
    }
    hypha_param_validate_nonempty => |_live| {
        assert_eq!(unsafe { hypha_param_validate_nonempty(null(), 3) }, INVALID);
    }
    hypha_config_value => |live| {
        let name = b"value";
        let mut out = empty_config_value();
        let result =
            unsafe { hypha_config_value(null(), name.as_ptr().cast(), name.len(), &raw mut out) };
        assert_eq!((result, out.kind), (HyphaStatus::InvalidArgument, u32::MAX));
        assert_eq!(
            unsafe { hypha_config_value(live.config, null(), 0, &raw mut out) },
            HyphaStatus::InvalidArgument,
            "a null name"
        );
        assert_eq!(
            unsafe { hypha_config_value(live.config, name.as_ptr().cast(), name.len(), null_mut()) },
            HyphaStatus::InvalidArgument,
            "a null output"
        );
    }
    hypha_config_list_len => |live| {
        let list = b"values";
        let mut out_len = 77_usize;
        let result = unsafe {
            hypha_config_list_len(null(), list.as_ptr().cast(), list.len(), &raw mut out_len)
        };
        assert_eq!((result, out_len), (HyphaStatus::InvalidArgument, 77));
        assert_eq!(
            unsafe { hypha_config_list_len(live.config, null(), 0, &raw mut out_len) },
            HyphaStatus::InvalidArgument,
            "a null name"
        );
        assert_eq!(
            unsafe { hypha_config_list_len(live.config, list.as_ptr().cast(), list.len(), null_mut()) },
            HyphaStatus::InvalidArgument,
            "a null output"
        );
    }
    hypha_config_list_value => |live| {
        let list = b"values";
        let field = b"";
        let mut out = empty_config_value();
        let result = unsafe {
            hypha_config_list_value(
                null(), list.as_ptr().cast(), list.len(), 0, field.as_ptr().cast(), 0, &raw mut out,
            )
        };
        assert_eq!((result, out.kind), (HyphaStatus::InvalidArgument, u32::MAX));
        assert_eq!(
            unsafe {
                hypha_config_list_value(
                    live.config, list.as_ptr().cast(), list.len(), 0, null(), 0, &raw mut out,
                )
            },
            HyphaStatus::InvalidArgument,
            "a null field is refused; an empty field is the element itself"
        );
        assert_eq!(
            unsafe {
                hypha_config_list_value(
                    live.config, list.as_ptr().cast(), list.len(), 0, field.as_ptr().cast(), 0,
                    null_mut(),
                )
            },
            HyphaStatus::InvalidArgument,
            "a null output"
        );
    }
    hypha_publish_with_qos => |_live| {
        assert_eq!(
            unsafe {
                hypha_publish_with_qos(
                    null_mut(), null(), 0, null(), 0, null(), 0, null(), 0, null(), &mut null_mut(),
                )
            },
            INVALID
        );
    }
    hypha_publisher_destroy => |_live| { unsafe { hypha_publisher_destroy(null_mut()) } }
    hypha_publisher_subscriber_count => |live| {
        let mut count = 77_usize;
        assert_eq!(unsafe { hypha_publisher_subscriber_count(null(), &raw mut count) }, INVALID);
        assert_eq!(count, 77, "an unanswered count writes nothing");
        let status = unsafe { hypha_publisher_subscriber_count(live.publisher, null_mut()) };
        assert_eq!(status, INVALID);
    }
    hypha_subscribe_typed => |_live| {
        assert_eq!(
            unsafe {
                hypha_subscribe_typed(
                    null_mut(), null(), 0, null(), 0, null(), 0, std::ptr::null(), 0, null(), &mut null_mut(),
                )
            },
            INVALID
        );
    }
    hypha_subscriber_counters => |live| {
        let mut out = HyphaSubscriberCounters { loan_budget: 7, ..HyphaSubscriberCounters::default() };
        assert_eq!(unsafe { hypha_subscriber_counters(null(), &raw mut out) }, INVALID);
        assert_eq!(out.loan_budget, 7, "a refused call writes nothing");
        assert_eq!(unsafe { hypha_subscriber_counters(live.subscriber, null_mut()) }, INVALID);
    }
    hypha_subscriber_missing_sequences => |live| {
        let mut count = u64::MAX;
        assert_eq!(unsafe { hypha_subscriber_missing_sequences(null(), &raw mut count) }, INVALID);
        assert_eq!(count, u64::MAX, "a refused call writes nothing");
        assert_eq!(
            unsafe { hypha_subscriber_missing_sequences(live.subscriber, null_mut()) },
            INVALID
        );
    }
    hypha_subscriber_topic => |live| {
        assert_eq!(unsafe { hypha_subscriber_topic(null(), null_mut(), 0, &mut 0) }, INVALID);
        assert_eq!(
            unsafe { hypha_subscriber_topic(live.subscriber, null_mut(), 0, null_mut()) },
            INVALID
        );
    }
    hypha_subscriber_destroy => |_live| { unsafe { hypha_subscriber_destroy(null_mut()) } }
    hypha_step_cycle_create => |live| {
        assert_eq!(unsafe { hypha_step_cycle_create(live.config, 0, null_mut()) }, INVALID);
    }
    hypha_step_cycle_destroy => |_live| { unsafe { hypha_step_cycle_destroy(null_mut()) } }
    hypha_step_cycle_bind_input => |_live| {
        let spec: HyphaStepInputSpec = unsafe { std::mem::zeroed() };
        let (mut index, mut enabled) = (7_u32, 9_u8);
        assert_eq!(unsafe { hypha_step_cycle_bind_input(null_mut(), &raw const spec, &raw mut index, &raw mut enabled) }, INVALID);
        assert_eq!((index, enabled), (0, 0));
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_bind_input(cycle, null(), &raw mut index, &raw mut enabled) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_bind_output => |_live| {
        let spec: HyphaStepOutputSpec = unsafe { std::mem::zeroed() };
        let (mut index, mut enabled) = (7_u32, 9_u8);
        assert_eq!(unsafe { hypha_step_cycle_bind_output(null_mut(), &raw const spec, &raw mut index, &raw mut enabled) }, INVALID);
        assert_eq!((index, enabled), (0, 0));
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_bind_output(cycle, null(), &raw mut index, &raw mut enabled) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_begin => |_live| {
        let (mut step, mut at_deadline) = (7_u64, 7_u8);
        assert_eq!(unsafe { hypha_step_cycle_begin(null_mut(), 0, &raw mut step, &raw mut at_deadline) }, INVALID);
        assert_eq!((step, at_deadline), (0, 0));
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_begin(cycle, 0, null_mut(), &raw mut at_deadline) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_end => |_live| {
        assert_eq!(unsafe { hypha_step_cycle_end(null_mut(), 1, 0) }, INVALID);
    }
    hypha_step_cycle_sent_count => |_live| {
        assert_eq!(unsafe { hypha_step_cycle_sent_count(null(), 0, &mut 0) }, INVALID);
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_sent_count(cycle, 0, null_mut()) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_sent_message => |_live| {
        let mut message = HyphaStepPayload { data: null(), len: 7 };
        assert_eq!(unsafe { hypha_step_cycle_sent_message(null(), 0, 0, &raw mut message) }, INVALID);
        assert_eq!(message.len, 0);
    }
    hypha_step_cycle_deadline => |_live| {
        let (mut armed, mut nanos) = (9_u8, 9_i64);
        assert_eq!(unsafe { hypha_step_cycle_deadline(null(), &raw mut armed, &raw mut nanos) }, INVALID);
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_deadline(cycle, null_mut(), &raw mut nanos) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_input_silence => |_live| {
        let mut nanos = 9_i64;
        assert_eq!(unsafe { hypha_step_cycle_input_silence(null(), 0, &raw mut nanos) }, INVALID);
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_input_silence(cycle, 0, null_mut()) }, INVALID);
        assert_eq!(unsafe { hypha_step_cycle_input_silence(cycle, 0, &raw mut nanos) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_deliver_input => |_live| {
        assert_eq!(unsafe { hypha_step_cycle_deliver_input(null_mut(), 0, null(), 0, 0, null_mut()) }, INVALID);
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_deliver_input(cycle, 0, null(), 1, 0, null_mut()) }, INVALID);
        assert_eq!(unsafe { hypha_step_cycle_deliver_input(cycle, 0, null(), 0, 0, null_mut()) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_step_cycle_set_input => |_live| {
        assert_eq!(unsafe { hypha_step_cycle_set_input(null_mut(), 0, HYPHA_STEP_SET_USABLE, null(), 0, null_mut()) }, INVALID);
        let cycle = step_cycle();
        assert_eq!(unsafe { hypha_step_cycle_set_input(cycle, 0, 99, null(), 0, null_mut()) }, INVALID);
        unsafe { hypha_step_cycle_destroy(cycle) };
    }
    hypha_node_default_waitset => |live| {
        assert_eq!(unsafe { hypha_node_default_waitset(null_mut(), &mut null_mut()) }, INVALID);
        assert_eq!(unsafe { hypha_node_default_waitset(live.node, null_mut()) }, INVALID);
    }
    hypha_waitset_attach_subscription => |live| {
        let mut out: HyphaAttachmentId = 0;
        let attach = |w, s, out| unsafe { hypha_waitset_attach_subscription(w, s, out) };
        assert_eq!(attach(null_mut(), live.subscriber, &raw mut out), INVALID);
        assert_eq!(attach(live.waitset, null_mut(), &raw mut out), INVALID);
        assert_eq!(attach(live.waitset, live.subscriber, null_mut()), INVALID);
    }
    hypha_waitset_attach_timer => |live| {
        let mut out: HyphaAttachmentId = 0;
        assert_eq!(unsafe { hypha_waitset_attach_timer(null_mut(), 1_000_000, &raw mut out) }, INVALID);
        assert_eq!(unsafe { hypha_waitset_attach_timer(live.waitset, 1_000_000, null_mut()) }, INVALID);
    }
    hypha_waitset_detach => |_live| { assert_eq!(unsafe { hypha_waitset_detach(null_mut(), 0) }, INVALID) }
    hypha_waitset_next => |live| {
        assert_eq!(unsafe { hypha_waitset_next(null_mut(), 0, &mut HyphaWork::none()) }, INVALID);
        assert_eq!(unsafe { hypha_waitset_next(live.waitset, 0, null_mut()) }, INVALID);
    }
    hypha_waitset_done => |_live| { assert_eq!(unsafe { hypha_waitset_done(null_mut(), 1, 0) }, INVALID) }
    hypha_waitset_request_stop => |_live| {
        assert_eq!(unsafe { hypha_waitset_request_stop(null_mut()) }, INVALID);
    }
    hypha_waitset_request_failure => |_live| {
        assert_eq!(unsafe { hypha_waitset_request_failure(null_mut()) }, INVALID);
    }
};

#[test]
fn every_row_refuses_its_invalid_argument() {
    let live = Live::new();
    for row in ROWS {
        eprintln!("{}", row.name);
        (row.check)(&live);
    }
}

/// The functions `hypha_ffi.h` declares: a line that starts with a return type and
/// contains `hypha_<name>(`.
fn header_functions() -> Vec<String> {
    let header = concat!(env!("CARGO_MANIFEST_DIR"), "/include/hypha/hypha_ffi.h");
    let text = std::fs::read_to_string(header).unwrap_or_default();
    let mut names = Vec::new();
    for line in text.lines() {
        let Some(first) = line.chars().next() else { continue };
        if !first.is_ascii_alphabetic() || line.starts_with("typedef") {
            continue;
        }
        let Some(start) = line.find("hypha_") else { continue };
        let name: String = line
            .get(start..)
            .unwrap_or_default()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if line.get(start.saturating_add(name.len())..).unwrap_or_default().starts_with('(') {
            names.push(name);
        }
    }
    names
}

#[test]
fn every_header_function_has_a_row() {
    let declared = header_functions();
    assert!(declared.len() >= 80, "the header parse found {} functions", declared.len());
    let mut known: Vec<&str> = ROWS.iter().map(|row| row.name).collect();
    known.extend(NO_PREAMBLE.iter().map(|(name, _)| *name));
    let missing: Vec<&String> =
        declared.iter().filter(|name| !known.contains(&name.as_str())).collect();
    assert!(missing.is_empty(), "functions without a row: {missing:?}");
    let stale: Vec<&&str> =
        known.iter().filter(|name| !declared.contains(&(**name).to_owned())).collect();
    assert!(stale.is_empty(), "rows without a header function: {stale:?}");
    let mut sorted = known.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), known.len(), "a function has two rows");
}

#[test]
fn the_header_revision_is_the_library_revision() {
    let header = concat!(env!("CARGO_MANIFEST_DIR"), "/include/hypha/hypha_ffi.h");
    let text = std::fs::read_to_string(header).unwrap_or_default();
    let defined = text
        .lines()
        .find_map(|line| line.strip_prefix("#define HYPHA_ABI_REVISION "))
        .and_then(|value| value.trim().parse::<u32>().ok());
    assert_eq!(defined, Some(hypha_abi_revision()));
}
