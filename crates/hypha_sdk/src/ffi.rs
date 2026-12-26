//! The runtime items this SDK uses, from the safe Rust API of `hypha_node`.
//!
//! The integer constants the SDK compares against are defined from the status variant
//! with the same number.

pub(crate) use hypha_node::safe::{
    CheckDeclaration, Error, FrameIdentity, GraphWatch, HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS,
    HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED,
    HyphaNode, HyphaPublisher, HyphaReceivedSample, HyphaSubscriber, HyphaWaitSet,
    HyphaWaitSetRunReport, ListedNode, ListedServicePort, Next, PublisherSettings,
    SubscriberIdentity, SubscriberSettings, WaitSetLease, WorkKind, clock_now_nanos,
    clock_scheduling_now_nanos, clock_steady_now_nanos, diagnostics_definition, domain,
    graph_watch, list_nodes, list_service_ports, loan_send, node_check_declare, node_check_set,
    node_checks_tick, node_create, node_default_waitset, node_destroy, node_name, node_ok,
    node_set_state, node_shutdown, node_state, node_state_definition, publish,
    publisher_loan_frame, publisher_min_subscriber_buffer, publisher_subscriber_count,
    sample_identity, sample_payload, schema_lookup, schema_resolve_hash, schema_resolve_hash_now,
    subscribe_stream, subscribe_typed, subscriber_publisher_count, subscriber_receive,
    subscriber_state, waitset_attach_data_wake, waitset_attach_subscription, waitset_attach_timer,
    waitset_detach, waitset_done, waitset_next, waitset_request_stop,
};

pub(crate) const HYPHA_STATUS_OK: i32 = 0;
pub(crate) const HYPHA_STATUS_INVALID_ARGUMENT: i32 = Error::InvalidArgument as i32;
pub(crate) const HYPHA_STATUS_INVALID_TOPIC: i32 = Error::InvalidTopic as i32;
pub(crate) const HYPHA_STATUS_TOO_LARGE: i32 = Error::TooLarge as i32;
pub(crate) const HYPHA_STATUS_DISCONNECTED: i32 = Error::Disconnected as i32;
pub(crate) const HYPHA_STATUS_BACKEND: i32 = Error::Backend as i32;
pub(crate) const HYPHA_STATUS_INVALID_SCHEMA: i32 = Error::InvalidSchema as i32;
pub(crate) const HYPHA_STATUS_RESOURCE_LIMIT: i32 = Error::ResourceLimit as i32;

/// The C ABI status number of `error`, as the SDK's messages and errors name it.
pub(crate) fn status_code(error: Error) -> i32 {
    error as i32
}
