//! The policy of a topic. The rules are `hypha_core::port::qos`; this module sizes them in
//! this transport's layout.

use hypha_core::port::{PayloadCapacity, PortError, QosPolicy, QosRequest, TopicSpec};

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

/// The payload capacity of a publisher of `spec`: the encoded size of a fixed-size type,
/// else what the spec asks.
///
/// # Errors
/// [`PortError::InvalidTopic`] for a definition that does not describe its type or does not
/// hash to its MD5, [`PortError::InvalidArgument`] for a limit of zero on a variable type.
pub(crate) fn resolve_payload(spec: &TopicSpec) -> Result<PayloadCapacity, PortError> {
    use hypha_msgdef::size::{EncodedSize, SizeError, verified_encoded_size};

    let refuse = |what: String| {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{}': the definition of {} {what}",
            spec.name, spec.data_type);
        PortError::InvalidTopic
    };
    let fixed = match verified_encoded_size(&spec.data_type, &spec.md5, &spec.definition) {
        Ok(EncodedSize::Fixed(size)) => Some(size),
        Ok(EncodedSize::Variable) => None,
        // Only an empty message has empty text, and its MD5 says so.
        Err(_) if spec.definition.is_empty() => None,
        Err(SizeError::Unreadable) => return Err(refuse("does not fully describe it".to_owned())),
        Err(SizeError::Md5Mismatch { computed }) => {
            return Err(refuse(format!("hashes to {computed}, not to its MD5 {}", spec.md5)));
        }
        Err(SizeError::NestingTooDeep { limit }) => {
            return Err(refuse(format!("nests deeper than {limit} levels")));
        }
        Err(SizeError::TooLarge) => {
            return Err(refuse(format!(
                "expands to more than {} nested messages or {} bytes",
                hypha_msgdef::spec::MAX_EXPANDED_MESSAGES,
                usize::MAX
            )));
        }
    };
    hypha_core::port::qos::resolve_payload(spec.payload_capacity, fixed)
}
