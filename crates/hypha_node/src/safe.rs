//! The safe Rust functions behind the C ABI, for Rust programs of this workspace.
//!
//! Each exported `hypha_*` function that the Rust SDK uses wraps the function of the same
//! name without the `hypha_` prefix. A Rust program that calls these shares this crate's
//! process-wide state with the C path, so it must not also load the shared library.

pub use crate::clock::{
    clock_advance_sim_time, clock_disable_sim_time, clock_enable_sim_time, clock_is_sim_time,
    clock_is_valid, clock_now_nanos, clock_set_sim_time, clock_steady_now_nanos,
};
pub use crate::config::{
    HyphaConfig, config_create, config_ignore, config_resolve_key, config_table_names,
    config_unread_keys, node_config,
};
pub use crate::cycle::{
    CycleId, CycleSnapshots, CycleStepHandler, EmissionView, HyphaInputSource, ImageView,
    cycle_bind_input, cycle_bind_input_supervision, cycle_bind_output, cycle_bind_transforms,
    cycle_binding, cycle_commit, cycle_create, cycle_destroy, cycle_expect_participant,
    cycle_health, cycle_set_class_based, cycle_set_clock_driver, cycle_set_host_clock,
    cycle_set_trigger, cycle_tick, emission_call, emission_commit, emission_lend,
    emission_next_result, emission_requests, emission_reserve, emission_return, emission_send,
    emission_unread_results, image_alive, image_binding, image_clear, image_held,
    image_lookup_transform, image_reject_sample, image_sample, image_set_ignored,
    input_source_create, input_source_destroy, input_source_in_place,
};
pub use crate::domain::domain;
pub use crate::introspection_abi::{config_record_config, node_introspect, node_record_config};
pub use crate::last_error::last_error;
pub use crate::loan::{
    HyphaLoan, loan_send, loan_shrink, publisher_loan_frame, publisher_reserve_frame,
};
pub use crate::metrics::{node_metrics, subscriber_metrics};
pub use crate::node::{HyphaNode, node_create, node_destroy, node_name, node_ok, node_shutdown};
pub use crate::node_checks::{HyphaNodeCheck, check_row, node_set_checks};
pub use crate::node_discovery::{
    GraphWatch, ListedNode, ListedServicePort, graph_watch, list_nodes, list_service_ports,
};
pub use crate::node_state::node_state;
pub use crate::param_topic::param_topic;
pub use crate::parameter_parse::{ParamRead, config_list_len, config_list_value, config_value};
pub use crate::publisher::{
    HyphaPublisher, PublisherSettings, publish_with_qos, publisher_min_subscriber_buffer,
    publisher_subscriber_count,
};
pub use crate::qos::Declaration;
pub use crate::sample::{
    HyphaDeliveryHolder, HyphaReceivedSample, delivery_retain, sample_identity, sample_payload,
};
pub use crate::schema::{schema_lookup, schema_resolve_hash, schema_resolve_hash_now};
pub use crate::service::{
    Answer, CallDone, CallOutcome, CallResult, CallStatus, ClientStatus, FedAnswer, FedCall,
    HyphaClient, HyphaRequest, HyphaServer, HyphaStepServices, ListedService, MAX_LOGGED_BYTES,
    RequestState, RequestView, ServeHandler, ServiceDecl, ServiceDefinitions, StepRequest,
    call_log_topic, client_call, client_status, client_wait_for_server, cycle_bind_client,
    cycle_bind_server, list_services, log_pool_bytes, record_bound, request_answer, request_defer,
    service_client_create, service_client_destroy, service_definitions, service_serve,
    service_server_destroy, step_services_create,
};
pub use crate::status::Error;
pub use crate::subscriber::{
    FrameIdentity, HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS, HyphaSubscriber, SubscriberIdentity,
    SubscriberSettings, subscribe_stream, subscribe_typed, subscriber_counters,
    subscriber_publisher_count, subscriber_receive, subscriber_topic,
};
pub use crate::transforms::buffer::{
    HyphaTransformBuffer, transform_buffer_create, transform_buffer_create_fed,
    transform_buffer_destroy, transform_buffer_feed, transform_buffer_lookup,
};
pub use crate::transforms::{HyphaSentTransform, TransformLookup, transform_check};
pub use crate::waitset::registrations::waitset_attach_foreign;
pub use crate::waitset::{
    CallbackAction, DeliveryHandler, ForeignCallbacks, HYPHA_RUN_REASON_DEADLINE,
    HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED, HYPHA_RUN_REASON_STOPPED,
    HyphaTimerState, HyphaWaitSet, HyphaWaitSetRunReport, IntervalHandler, SampleDelivery,
    SubscriptionHandler, WaitSetClaim, WaitSetLease, WaitSetShared, node_default_waitset,
    waitset_attach_subscription, waitset_detach, waitset_request_stop, waitset_run,
    waitset_timer_cancel, waitset_timer_reset, waitset_timer_state,
};

// The items of the crates below this one that the Rust SDK (`hypha_sdk`) re-exports or
// takes: it depends on `hypha_node` alone.
pub use hypha_core::port::{
    PUBLISHER_LOANED_SAMPLES, PayloadCapacity, QosRequest, ServicePolicy, is_cli_node_name,
    topic_matches_pattern,
};
pub use hypha_core::{message, parameters};
pub use hypha_iceoryx2::qos::{DEFAULT_MAX_DEPTH, PoolSize, RESERVED_OBSERVER_SUBSCRIBERS};
pub use hypha_msgdef as msgdef;
pub use hypha_msgs as msgs;
pub use hypha_runtime::{ResolvedIdentity, clock_barrier};
#[cfg(target_os = "linux")]
pub use hypha_sys::set_parent_death_signal;
pub use hypha_sys::{ReadOnlyMap, map_read_only};
pub use hypha_wire::codec;
pub use hypha_wire::ros_time::{RosDuration, RosTime};
pub use hypha_wire::{is_valid_md5, schema_hash_from_md5};

/// The pool of one publisher of a topic whose policy has these limits, for messages of at most
/// `payload` serialized bytes, holding `loaned_samples` loans: the rule of the transport
/// (`hypha_iceoryx2::qos::pool_size`), the numbers of the "may need" warning and of the
/// start-up line of a publisher. The topic is an ordinary one: the subscribers include the
/// slots reserved for observers.
///
/// # Errors
/// A message that names the first limit outside what a policy admits.
pub fn pool_size(
    max_publishers: usize,
    max_subscribers: usize,
    max_depth: usize,
    loaned_samples: usize,
    payload: usize,
) -> Result<PoolSize, String> {
    let policy =
        hypha_core::port::QosPolicy::new("pool", max_publishers, max_subscribers, max_depth);
    policy.validate()?;
    Ok(hypha_iceoryx2::qos::pool_size("/topic", &policy, loaned_samples, payload))
}
