//! The policy of a topic. The rules are `hypha_core::port::qos`; this module sizes them in
//! this transport's layout.

use hypha_core::port::{PortError, QosPolicy, QosRequest};

pub use hypha_core::port::qos::{
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_PUBLISHERS, DEFAULT_MAX_SUBSCRIBERS, FRAMEWORK_MAX_DEPTH,
    FRAMEWORK_MAX_PUBLISHERS, FRAMEWORK_MAX_SUBSCRIBERS, FRAMEWORK_TOPICS, PoolSize,
    RESERVED_OBSERVER_SUBSCRIBERS, default_policy, framework_policy, is_framework_topic,
    pool_samples, subscriber_capacity, undeclared_creation_policy,
};

/// The pool of one publisher of `policy` whose messages are at most `payload` bytes,
/// holding `loaned_samples` loans: [`pool_samples`] slots of the frame header and `payload`.
#[must_use]
pub fn pool_size(
    topic: &str,
    policy: &QosPolicy,
    loaned_samples: usize,
    payload: usize,
) -> PoolSize {
    hypha_core::port::qos::pool_size(
        topic,
        policy,
        loaned_samples,
        crate::layout::slot_size(payload),
    )
}

/// Checks the policy an endpoint declares.
///
/// # Errors
/// [`PortError::InvalidArgument`] when the declared policy is outside the hard bounds.
pub(crate) fn check_request(topic: &str, request: &QosRequest) -> Result<(), PortError> {
    let QosRequest::Declared(policy) = request else {
        return Ok(());
    };
    policy.validate().map_err(|cause| {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{topic}': {cause}");
        PortError::InvalidArgument
    })
}
