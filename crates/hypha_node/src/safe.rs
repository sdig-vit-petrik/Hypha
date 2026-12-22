//! The safe Rust functions behind the C ABI, for Rust programs of this workspace.
//!
//! Each exported `hypha_*` function that the Rust SDK uses wraps the function of the same
//! name without the `hypha_` prefix. A Rust program that calls these shares this crate's
//! process-wide state with the C path, so it must not also load the shared library.

pub use crate::clock::{
    clock_advance_sim_time, clock_disable_sim_time, clock_enable_sim_time, clock_is_sim_time,
    clock_now_nanos, clock_scheduling_now_nanos, clock_set_sim_time, clock_steady_now_nanos,
};
pub use crate::config::{
    HyphaConfig, config_check_unread, config_create, config_ignore, config_key_hint,
    config_resolve_key, config_unread_keys, node_config,
};
pub use crate::cycle::{
    CycleId, CycleSnapshots, EmissionView, HyphaInputSource, ImageView, StepInputSpec,
    StepOutputSpec, StepStart, cycle_bind_input, cycle_bind_input_supervision, cycle_bind_output,
    cycle_commit, cycle_create, cycle_destroy, cycle_expect_participant, cycle_release,
    cycle_set_class_based, cycle_set_clock_driver, cycle_set_trigger, cycle_snapshots, cycle_state,
    cycle_step_access, cycle_step_close, cycle_step_open, cycle_tick, emission_commit,
    emission_lend, emission_reserve, emission_return, emission_send, emission_set_deadline,
    image_alive, image_binding, image_held, image_reject_sample, image_sample, input_source_create,
    input_source_destroy, input_source_in_place, input_source_release,
};
#[cfg(feature = "testing")]
pub use crate::cycle::{HyphaStepCycle, step_cycle_create};
pub use crate::domain::domain;
pub use crate::last_error::last_error;
pub use crate::lifecycle::{Exit, Failure, LifecyclePhase, Outcome, end as lifecycle_end};
pub use crate::loan::{
    HyphaLoan, loan_send, loan_shrink, publisher_loan_frame, publisher_reserve_frame,
};
pub use crate::node::{HyphaNode, node_create, node_destroy, node_name, node_ok, node_shutdown};
pub use crate::node_checks::{
    CheckDeclaration, CheckId, node_check_declare, node_check_release, node_check_set,
    node_checks_tick,
};
pub use crate::node_discovery::{
    GraphWatch, ListedNode, ListedServicePort, graph_watch, list_nodes, list_service_ports,
};
pub use crate::node_state::{
    NodeRecord, diagnostics_definition, node_record, node_state, node_state_definition,
};
pub use crate::param_topic::param_topic;
pub use crate::parameter_parse::{ParamRead, config_list_len, config_list_value, config_value};
pub use crate::publisher::{
    HyphaPublisher, PublisherSettings, payload_capacity, publish, publisher_min_subscriber_buffer,
    publisher_subscriber_count,
};
pub use crate::sample::{HyphaReceivedSample, sample_identity, sample_payload};
pub use crate::schema::{schema_lookup, schema_resolve_hash, schema_resolve_hash_now};
pub use crate::status::{CallbackAction, Error};
pub use crate::subscriber::{
    FrameIdentity, HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS, HyphaSubscriber, SubscriberIdentity,
    SubscriberSettings, subscribe_stream, subscribe_typed, subscriber_counters,
    subscriber_publisher_count, subscriber_receive, subscriber_state, subscriber_topic,
};
pub use crate::waitset::{
    HYPHA_RUN_REASON_DEADLINE, HYPHA_RUN_REASON_RUNTIME_FAILED, HYPHA_RUN_REASON_SETUP_FAILED,
    HYPHA_RUN_REASON_STOPPED, HyphaWaitSet, HyphaWaitSetRunReport, Next, SampleDelivery,
    WaitSetClaim, WaitSetId, WaitSetLease, WaitSetShared, Work, WorkKind, mint_token,
    node_default_waitset, token_was_minted, waitset_attach_data_wake, waitset_attach_subscription,
    waitset_attach_timer, waitset_detach, waitset_done, waitset_native_waits, waitset_next,
    waitset_next_wake, waitset_request_stop, waitset_turns,
};
pub use hypha_cycle::check_freshness::{Freshness, SetLevel};
/// The log engine's level, its one-line report and what its file sinks wrote, for the Rust SDK.
pub use hypha_log::{Entry as LogEntry, Level as LogLevel, LogFiles, report as log_report};

// The items of the crates below this one that the Rust SDK (`hypha_sdk`) re-exports or
// takes: it depends on `hypha_node` alone.
pub use crate::backend::qos::{
    DEFAULT_QUEUE, MAX_LOANED_SAMPLES, MAX_PUBLISHERS, MAX_QUEUE, MAX_QUEUE_BYTES, MAX_SUBSCRIBERS,
    PoolSize, PortBytes, effective_queue,
};
pub use hypha_core::port::{
    PUBLISHER_LOANED_SAMPLES, PayloadCapacity, is_cli_node_name, topic_matches_pattern,
};
pub use hypha_core::{locked, message, parameters};
pub use hypha_cycle::{HistorySample, ResolvedIdentity};
pub use hypha_msgdef as msgdef;
pub use hypha_msgs as msgs;
pub use hypha_sys::{FilesystemSpace, Policy, Scheduling, filesystem_space, set_scheduling};
#[cfg(target_os = "linux")]
pub use hypha_sys::{process_cpu_time, set_parent_death_signal};
pub use hypha_wire::codec;
pub use hypha_wire::crc32c::crc32c;
pub use hypha_wire::ros_time::{RosDuration, RosTime};
pub use hypha_wire::{is_valid_md5, schema_hash_from_md5};

/// The pool of one publisher of a topic whose subscribers keep queues of `depths`, for
/// messages of at most `payload` serialized bytes, holding `loaned_samples` loans: the rule
/// of the transport (`qos::pool_size` of the backend), the numbers of the "may need" warning
/// and of the start-up line of a publisher.
///
/// # Errors
/// A message that names the first count outside what a topic admits: more than
/// [`MAX_SUBSCRIBERS`] subscribers, a queue of 0 or more than [`MAX_QUEUE`], loans of 0 or
/// more than [`MAX_LOANED_SAMPLES`], or a payload above what a frame carries
/// (`hypha_wire::frame::MAX_PAYLOAD_LEN`).
pub fn pool_size(
    depths: &[usize],
    loaned_samples: usize,
    payload: usize,
) -> Result<PoolSize, String> {
    if depths.len() > MAX_SUBSCRIBERS {
        return Err(format!(
            "{} subscribers exceed the {MAX_SUBSCRIBERS} a topic admits",
            depths.len()
        ));
    }
    if let Some(depth) = depths.iter().find(|depth| !(1..=MAX_QUEUE).contains(*depth)) {
        return Err(format!("a queue of {depth} is outside 1 to {MAX_QUEUE}"));
    }
    if !(1..=MAX_LOANED_SAMPLES).contains(&loaned_samples) {
        return Err(format!("{loaned_samples} loans are outside 1 to {MAX_LOANED_SAMPLES}"));
    }
    let max_payload = hypha_wire::frame::MAX_PAYLOAD_LEN;
    if payload > max_payload {
        return Err(format!(
            "a payload of {payload} bytes is above the {max_payload} bytes a frame carries"
        ));
    }
    Ok(crate::backend::qos::pool_size(depths.iter().copied(), loaned_samples, payload))
}

/// What one publisher's port maps and reserves on this host, for subscribers whose queues
/// hold `depths`, messages of at most `payload` bytes and `loaned_samples` loans: the
/// function the transport sizes its chunks with (`qos::port_bytes` of the backend), on the
/// host's page size. `hypha topic pool` prints it.
///
/// # Errors
/// As [`pool_size`].
pub fn port_bytes(
    depths: &[usize],
    loaned_samples: usize,
    payload: usize,
) -> Result<PortBytes, String> {
    pool_size(depths, loaned_samples, payload)?;
    let page = usize::try_from(hypha_sys::shm::page_size()).unwrap_or(4096);
    Ok(crate::backend::qos::port_bytes(depths, loaned_samples, payload, page))
}

#[cfg(test)]
mod tests {
    use super::{pool_size, port_bytes};

    /// The port's figures come from the transport's own function, and a count outside the
    /// shape is refused as for the pool.
    #[test]
    fn port_bytes_are_the_transport_s_and_refuse_what_the_pool_refuses() {
        let page = usize::try_from(hypha_sys::shm::page_size()).expect("a page");
        let port = port_bytes(&[32], 2, 64).expect("a port");
        assert_eq!(port, crate::backend::qos::port_bytes(&[32], 2, 64, page));
        assert_eq!(port.slots, 3 + 34);
        assert!(port_bytes(&[0], 2, 64).is_err());
    }

    #[test]
    fn a_pool_follows_its_subscribers_and_a_count_outside_the_shape_is_named() {
        let pool = pool_size(&[2, 2], 2, 5_000_048).expect("a camera's pool");
        assert_eq!(pool.samples, 11, "two queues of 2 and their borrows, the latch, two loans");
        assert!(pool.sample_bytes > 5_000_048, "a sample holds the payload and its headers");
        let total = pool.samples.checked_mul(pool.sample_bytes);
        assert_eq!(total.and_then(|bytes| u64::try_from(bytes).ok()), Some(pool.bytes));
        let refused = [
            (vec![2; 65], "65 subscribers exceed the 64 a topic admits"),
            (vec![0], "a queue of 0 is outside 1 to 256"),
            (vec![257], "a queue of 257 is outside 1 to 256"),
        ];
        for (depths, message) in refused {
            let error = pool_size(&depths, 2, 100).expect_err("refused");
            assert!(error.contains(message), "{error}");
        }
        let limits = [
            (0, 100, "0 loans are outside 1 to 64"),
            (65, 100, "65 loans are outside 1 to 64"),
            (usize::MAX, 100, "loans are outside 1 to 64"),
            (2, usize::MAX, "bytes is above the 4294967295 bytes a frame carries"),
        ];
        for (loans, payload, message) in limits {
            let error = pool_size(&[2], loans, payload).expect_err("refused");
            assert!(error.contains(message), "{error}");
        }
        // A queue holds at most 64 MiB of samples: 256 of 1 MiB are held to 63.
        let held = pool_size(&[256], 2, 1 << 20).expect("a pool");
        assert_eq!(held.samples, 63 + 2 + 1 + 2, "{held:?}");
    }
}
