//! The C ABI for hypha.
//!
//! Every function here is callable from C. The rules the boundary keeps:
//!
//! * A Rust panic ends the process: no entry point catches it. A foreign callback
//!   that fails by throwing is reported as [`HyphaStatus::Panic`].
//! * No Rust type crosses. Handles are opaque pointers; everything else is a
//!   primitive or a `#[repr(C)]` struct.
//! * One create, one destroy. A borrowed buffer is released by sending it or by
//!   dropping it, never by forgetting it.
//! * A work item's sample lives until its `hypha_waitset_done`.
//!
//! C and C++ consumers include the installed `hypha_ffi.h`. This crate exports the
//! shared library and is not a safe Rust client API.

mod abi;
mod boundary;
mod callbacks;
mod clock;
mod config;
mod cycle;
mod fieldbus;
mod loan;
mod log;
mod node;
mod publisher;
mod replay;
mod step_cycle;
mod subscriber;
pub mod waitset;

pub use abi::{
    HYPHA_ACTION_CONTINUE, HYPHA_ACTION_FAIL, HYPHA_ACTION_STOP, HYPHA_CONFIG_VALUE_BOOL,
    HYPHA_CONFIG_VALUE_FLOAT, HYPHA_CONFIG_VALUE_INT, HYPHA_CONFIG_VALUE_TEXT,
    HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE,
    HYPHA_DEFAULT_ARRIVALS_PER_STEP, HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS,
    HYPHA_FAULT_STAGNANT, HYPHA_FAULT_STALE, HYPHA_PORT_INPUT, HYPHA_PORT_OUTPUT,
    HYPHA_PORT_TOPIC_OPTIONAL, HYPHA_PORT_TOPIC_REQUIRED, HYPHA_RUN_REASON_DEADLINE,
    HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED, HYPHA_RUN_REASON_STOPPED,
    HYPHA_WORK_END, HYPHA_WORK_SAMPLE, HYPHA_WORK_TIMER, hypha_abi_revision,
};
pub use boundary::hypha_last_error;
pub use clock::{
    hypha_clock_advance_sim_time, hypha_clock_disable_sim_time, hypha_clock_enable_sim_time,
    hypha_clock_is_sim_time, hypha_clock_now_nanos, hypha_clock_set_sim_time,
    hypha_clock_steady_now_nanos,
};
pub use config::{
    hypha_config_create, hypha_config_destroy, hypha_config_ignore, hypha_config_key_hint,
    hypha_config_list_len, hypha_config_list_value, hypha_config_resolve_key,
    hypha_config_unread_keys, hypha_config_value, hypha_node_config, hypha_param_topic,
    hypha_param_validate_nonempty, hypha_param_validate_number,
};
pub use cycle::{HyphaCycle, cycle_timer_tick};
pub use cycle::{
    hypha_cycle_bind_input, hypha_cycle_bind_input_supervision, hypha_cycle_bind_output,
    hypha_cycle_binding, hypha_cycle_commit, hypha_cycle_create, hypha_cycle_destroy,
    hypha_cycle_emission_commit, hypha_cycle_emission_lend, hypha_cycle_emission_reserve,
    hypha_cycle_emission_return, hypha_cycle_emission_send, hypha_cycle_emission_set_deadline,
    hypha_cycle_expect_participant, hypha_cycle_health, hypha_cycle_image_alive,
    hypha_cycle_image_binding, hypha_cycle_image_held, hypha_cycle_image_reject_sample,
    hypha_cycle_image_sample, hypha_cycle_set_class_based, hypha_cycle_set_clock_driver,
    hypha_cycle_set_trigger, hypha_input_source_create, hypha_input_source_destroy,
};
pub use fieldbus::{
    hypha_fieldbus_endpoint_param_info, hypha_fieldbus_execute_rx, hypha_fieldbus_execute_tx,
    hypha_fieldbus_field_info, hypha_fieldbus_manifest_destroy, hypha_fieldbus_manifest_info,
    hypha_fieldbus_manifest_load, hypha_fieldbus_plan_compile, hypha_fieldbus_plan_destroy,
    hypha_fieldbus_plan_health, hypha_fieldbus_plan_info, hypha_fieldbus_route_info,
};
pub use hypha_node::config::HyphaConfig;
pub use hypha_node::cycle::{
    HyphaClockDriverOptions, HyphaCycleBindingHealth, HyphaCycleBindingOptions,
    HyphaCycleBindingReport, HyphaCycleBindingView, HyphaCycleEmission, HyphaCycleHealth,
    HyphaCycleHeldReport, HyphaCycleImage, HyphaCycleInputMode, HyphaCycleSampleView,
    HyphaCycleStep, HyphaCycleTime, HyphaInputSource, HyphaInputSupervisionRequest,
    HyphaInputSupervisionResult, HyphaSupervisionLimits, HyphaSupervisionReport,
};
pub use hypha_node::fieldbus::{
    HyphaFieldbusDirection, HyphaFieldbusEndianness, HyphaFieldbusEndpointParamInfo,
    HyphaFieldbusFieldInfo, HyphaFieldbusHealth, HyphaFieldbusManifest, HyphaFieldbusManifestInfo,
    HyphaFieldbusParamKind, HyphaFieldbusPlan, HyphaFieldbusPlanInfo, HyphaFieldbusRouteInfo,
    HyphaFieldbusScalar,
};

pub use hypha_node::loan::HyphaLoan;
pub use hypha_node::log::{HyphaLogLevel, HyphaLogModule};
pub use hypha_node::node::HyphaNode;
pub use hypha_node::node_checks::HyphaNodeCheck;
pub use hypha_node::safe::HyphaStepCycle;
pub use loan::{
    hypha_loan_drop, hypha_loan_send, hypha_loan_shrink, hypha_publisher_loan_frame,
    hypha_publisher_reserve_frame,
};
pub use log::{hypha_log_enabled, hypha_log_module_register, hypha_log_write};
pub use node::{
    HyphaGraph, HyphaNodeInfo, HyphaTopicInfo, hypha_graph_destroy, hypha_graph_node,
    hypha_graph_snapshot, hypha_graph_snapshot_nodes, hypha_graph_topic, hypha_node_create,
    hypha_node_destroy, hypha_node_name, hypha_node_ok, hypha_node_set_checks, hypha_node_shutdown,
    hypha_node_state, hypha_topic_validate_public_name,
};

pub use hypha_node::parameter_parse::{HyphaConfigValue, HyphaNumberConstraint, HyphaParamResult};
pub use hypha_node::publisher::{HyphaPublisher, HyphaPublisherOptions};
pub use hypha_node::qos::HyphaQos;
pub use hypha_node::status::HyphaStatus;
pub use hypha_node::subscriber::{
    HyphaSampleIdentity, HyphaSubscriber, HyphaSubscriberCounters, HyphaSubscriberOptions,
};
pub use publisher::{
    hypha_publish_with_qos, hypha_publisher_destroy, hypha_publisher_subscriber_count,
};
pub use step_cycle::{
    HYPHA_STEP_SET_NEVER_ARRIVED, HYPHA_STEP_SET_NOT_STAGNANT, HYPHA_STEP_SET_STAGNANT,
    HYPHA_STEP_SET_STALE, HYPHA_STEP_SET_USABLE, HyphaStepBytesCallback, HyphaStepCycleStep,
    HyphaStepInputSpec, HyphaStepOutputSpec, HyphaStepPayload, hypha_step_cycle_bind_input,
    hypha_step_cycle_bind_output, hypha_step_cycle_create, hypha_step_cycle_deadline,
    hypha_step_cycle_deliver_input, hypha_step_cycle_destroy, hypha_step_cycle_input_silence,
    hypha_step_cycle_sent_outputs, hypha_step_cycle_set_input, hypha_step_cycle_step,
};
pub use subscriber::{
    hypha_subscribe_typed, hypha_subscriber_counters, hypha_subscriber_destroy,
    hypha_subscriber_missing_sequences, hypha_subscriber_topic,
};
pub use waitset::{
    HyphaAttachmentId, HyphaCallbackResult, HyphaContextRelease, HyphaDelivery, HyphaWaitSet,
    HyphaWaitSetRunReport, HyphaWork, hypha_node_default_waitset,
    hypha_waitset_attach_subscription, hypha_waitset_attach_timer, hypha_waitset_detach,
    hypha_waitset_done, hypha_waitset_next, hypha_waitset_request_failure,
    hypha_waitset_request_stop,
};
