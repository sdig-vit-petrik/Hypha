//! The service policy of a topic: the limits of its iceoryx2 service.
//!
//! The creator stamps its policy on the service as [`QOS_ATTRIBUTE`]. An opener
//! that declares another policy is refused, so the limits do not depend on which
//! process started first; an undeclared opener adopts the stamp. A framework topic
//! ([`FRAMEWORK_TOPICS`]) always has the framework's fixed limits. A payload bound
//! belongs to each endpoint, not the stamp.

use hypha_core::port::{PayloadCapacity, PortError, QosPolicy, QosRequest, TopicSpec};
use iceoryx2::prelude::SemanticString as _;
use iceoryx2::service::attribute::{
    AttributeKey, AttributeSet, AttributeSpecifier, AttributeValue,
};

pub use hypha_core::port::qos::{
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_PUBLISHERS, DEFAULT_MAX_SUBSCRIBERS, FRAMEWORK_MAX_DEPTH,
    FRAMEWORK_MAX_PUBLISHERS, FRAMEWORK_MAX_SUBSCRIBERS, FRAMEWORK_TOPICS, PoolSize,
    RESERVED_OBSERVER_SUBSCRIBERS, default_policy, framework_policy, is_framework_topic,
    pool_samples, subscriber_capacity, undeclared_creation_policy,
};
pub(crate) use hypha_core::port::qos::{
    HISTORY_SIZE, SubscriberSlots, creation_policy, subscriber_may_create, subscriber_slots,
};

/// The service attribute that names a data service's policy:
/// `name/publishers/subscribers/depth`.
pub const QOS_ATTRIBUTE: &str = "hypha.qos";

/// The service attribute that names the node which created a data service, so a
/// refused endpoint can say who holds the policy it differs from.
pub const CREATOR_ATTRIBUTE: &str = "hypha.qos_creator";

/// The start of an undeclared subscriber's port name: `hypha:observer:<node>`. A node
/// name cannot hold `:`, so no declared subscriber's port carries this prefix.
pub(crate) const OBSERVER_PORT_PREFIX: &str = "hypha:observer:";

/// iceoryx2 0.10's port name length limit, in bytes.
pub(crate) const MAX_PORT_NAME_BYTES: usize = 64;

/// The pool of one publisher of `policy` whose messages are at most `payload` bytes
/// serialized, holding `loaned_samples` loans: [`pool_samples`] samples of
/// `payload` plus the headers of a sample.
#[must_use]
pub fn pool_size(
    topic: &str,
    policy: &QosPolicy,
    loaned_samples: usize,
    payload: usize,
) -> PoolSize {
    let sample_bytes = crate::shm_capacity::sample_bytes(payload);
    hypha_core::port::qos::pool_size(topic, policy, loaned_samples, sample_bytes)
}

/// The node slots a service keeps beyond its endpoints, for the two ways a node opens a stream
/// for an instant without an endpoint: the probe that reads its live publishers, and the check
/// of its schema record when an endpoint drops. Each is a node of its own while it lasts, so
/// without these slots it could take the last one an endpoint needs. They admit no endpoint:
/// the publishers and the subscribers have limits of their own.
pub(crate) const PROBE_NODE_SLOTS: usize = 2;

/// The nodes one service admits: each endpoint may be a node of its own, and a probe and a
/// release check are two more.
#[must_use]
pub(crate) fn max_nodes(policy: &QosPolicy, subscribers: usize) -> usize {
    policy.max_publishers.saturating_add(subscribers).saturating_add(PROBE_NODE_SLOTS)
}

/// Refuses an endpoint whose declared policy is not the `stamped` one of its service.
/// `creator` is the node that created the service, when its stamp names one.
///
/// # Errors
/// [`PortError::QosMismatch`] when the declared policy differs in its name or any limit.
pub(crate) fn check_stamped(
    topic: &str,
    request: &QosRequest,
    stamped: &QosPolicy,
    creator: Option<&str>,
) -> Result<(), PortError> {
    match hypha_core::port::qos::stamp_mismatch(topic, request, stamped, creator) {
        None => Ok(()),
        Some(reason) => {
            log::error!(target: "hypha/transport", "hypha_iceoryx2: {reason}");
            Err(PortError::QosMismatch)
        }
    }
}

/// Refuses a wildcard endpoint that declares a policy a matching service does not carry.
///
/// # Errors
/// [`PortError::QosMismatch`] when the stamp is missing, unreadable or another policy.
pub(crate) fn check_declared_service(
    topic: &str,
    request: &QosRequest,
    attributes: &AttributeSet,
) -> Result<(), PortError> {
    let QosRequest::Declared(_) = request else {
        return Ok(());
    };
    let stamped = policy_of_service(attributes).inspect_err(|_| {
        log::error!(target: "hypha/transport", "hypha_iceoryx2: topic '{topic}' names no QoS policy of this hypha build \
                 in its attribute {QOS_ATTRIBUTE}");
    })?;
    let creator = creator_of_service(attributes);
    check_stamped(topic, request, &stamped, creator.as_deref())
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
        log::error!(target: "hypha/transport", "hypha_iceoryx2: topic '{topic}': {cause}");
        PortError::InvalidArgument
    })
}

pub(crate) fn corrupted() -> PortError {
    PortError::Backend(crate::service_open::BACKEND_SERVICE_CORRUPTED)
}

fn qos_attribute_key() -> Result<AttributeKey, PortError> {
    AttributeKey::try_from(QOS_ATTRIBUTE).map_err(|_| corrupted())
}

fn stamp_value(policy: &QosPolicy) -> Result<AttributeValue, PortError> {
    let text = hypha_core::port::qos::stamp_text(policy);
    AttributeValue::try_from(text.as_str()).map_err(|_| corrupted())
}

/// The attributes the endpoint that creates a data service stamps on it: its policy and
/// its node name, `creator`.
pub(crate) fn stamp_specifier(
    policy: &QosPolicy,
    creator: &str,
) -> Result<AttributeSpecifier, PortError> {
    let key = qos_attribute_key()?;
    let value = stamp_value(policy)?;
    let creator_key = AttributeKey::try_from(CREATOR_ATTRIBUTE).map_err(|_| corrupted())?;
    let creator_value = AttributeValue::try_from(creator).map_err(|_| corrupted())?;
    AttributeSpecifier::new()
        .define(&key, &value)
        .and_then(|stamp| stamp.define(&creator_key, &creator_value))
        .map_err(|_| corrupted())
}

/// The node that created a data service, read from its [`CREATOR_ATTRIBUTE`]; `None`
/// when the service stamps none (another build, or a stale segment).
pub(crate) fn creator_of_service(attributes: &AttributeSet) -> Option<String> {
    attribute_text(attributes, CREATOR_ATTRIBUTE)
}

/// The policy a data service was created with, read from its [`QOS_ATTRIBUTE`].
///
/// # Errors
/// [`PortError::QosMismatch`] when the attribute is missing, repeated, or names no
/// policy this build writes.
pub(crate) fn policy_of_service(attributes: &AttributeSet) -> Result<QosPolicy, PortError> {
    let text = attribute_text(attributes, QOS_ATTRIBUTE).ok_or(PortError::QosMismatch)?;
    hypha_core::port::qos::parse_stamp(&text).ok_or(PortError::QosMismatch)
}

/// The one value of attribute `key`, as text; `None` when it is missing, repeated or not
/// UTF-8. Topic and service stamps are read through it.
pub(crate) fn attribute_text(attributes: &AttributeSet, key: &str) -> Option<String> {
    let key = AttributeKey::try_from(key).ok()?;
    if attributes.number_of_key_values(&key) != 1 {
        return None;
    }
    let value = attributes.key_value(&key, 0)?;
    core::str::from_utf8(value.as_bytes()).ok().map(str::to_owned)
}

/// The payload limit of a publisher of `spec`.
///
/// A fixed-size type is bounded to its exact encoded size, whatever was asked.
///
/// # Errors
/// [`PortError::InvalidTopic`] for a definition that does not match its MD5,
/// [`PortError::InvalidArgument`] for a limit of zero on a variable-size type.
pub(crate) fn resolve_payload(spec: &TopicSpec) -> Result<PayloadCapacity, PortError> {
    use hypha_msgdef::size::{EncodedSize, SizeError, verified_encoded_size};

    let fixed = if spec.definition.is_empty() {
        // Only an empty message has empty text, and its MD5 says so.
        match verified_encoded_size(&spec.data_type, &spec.md5, "") {
            Ok(EncodedSize::Fixed(size)) => Some(size),
            _ => None,
        }
    } else {
        match verified_encoded_size(&spec.data_type, &spec.md5, &spec.definition) {
            Ok(EncodedSize::Fixed(size)) => Some(size),
            Ok(EncodedSize::Variable) => None,
            Err(SizeError::Unreadable) => {
                log::error!(target: "hypha/transport", "hypha_iceoryx2: topic '{}': the definition of {} does not fully \
                         describe it", spec.name, spec.data_type);
                return Err(PortError::InvalidTopic);
            }
            Err(SizeError::Md5Mismatch { computed }) => {
                log::error!(target: "hypha/transport", "hypha_iceoryx2: topic '{}': the definition of {} hashes to {computed}, \
                         not to its MD5 {}", spec.name, spec.data_type, spec.md5);
                return Err(PortError::InvalidTopic);
            }
            Err(SizeError::NestingTooDeep { limit }) => {
                log::error!(target: "hypha/transport", "hypha_iceoryx2: topic '{}': the definition of {} nests deeper than {limit} levels",
                         spec.name, spec.data_type);
                return Err(PortError::InvalidTopic);
            }
            Err(SizeError::TooLarge) => {
                log::error!(target: "hypha/transport", "hypha_iceoryx2: topic '{}': the definition of {} expands to more than {} \
                         nested messages or {} bytes", spec.name, spec.data_type,
                         hypha_msgdef::spec::MAX_EXPANDED_MESSAGES, usize::MAX);
                return Err(PortError::InvalidTopic);
            }
        }
    };
    hypha_core::port::qos::resolve_payload(spec.payload_capacity, fixed)
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failing test stops with its message")]
mod tests {
    use super::{
        QOS_ATTRIBUTE, RESERVED_OBSERVER_SUBSCRIBERS, creator_of_service, policy_of_service,
        pool_size, resolve_payload, stamp_specifier,
    };
    use hypha_core::port::qos::{default_policy, framework_policy};
    use hypha_core::port::{PayloadCapacity, PortError, QosPolicy, TopicSpec};
    use hypha_msgdef::md5::md5_from_definition;
    use iceoryx2::service::attribute::{AttributeKey, AttributeSpecifier, AttributeValue};

    #[test]
    fn a_stamp_names_its_policy_and_its_creator() {
        let policy = QosPolicy::new("camera", 4, 64, 256);
        let specifier = stamp_specifier(&policy, "camera_node").expect("specifier");
        assert_eq!(policy_of_service(specifier.attributes()), Ok(policy));
        assert_eq!(creator_of_service(specifier.attributes()), Some("camera_node".to_owned()));
        let unnamed = AttributeSpecifier::new();
        assert_eq!(creator_of_service(unnamed.attributes()), None);
    }

    #[test]
    fn a_foreign_or_missing_policy_stamp_is_refused() {
        // A stamp of an older build, or a missing stamp, is refused.
        let key = AttributeKey::try_from(QOS_ATTRIBUTE).expect("key");
        for old in ["generic/1", "a/b/c/d", "default/8/16/8/0", "/8/16/8", "default/8/x/8"] {
            let value = AttributeValue::try_from(old).expect("value");
            let stamped = AttributeSpecifier::new().define(&key, &value).expect("specifier");
            assert_eq!(
                policy_of_service(stamped.attributes()),
                Err(PortError::QosMismatch),
                "{old}"
            );
        }
        let none = AttributeSpecifier::new();
        assert_eq!(policy_of_service(none.attributes()), Err(PortError::QosMismatch));
    }

    #[test]
    fn a_pool_reserves_its_samples_of_payload_and_headers() {
        // The Arena camera port, by hand in issue 241: 1 publisher, 2 subscribers, depth 2.
        let camera = QosPolicy::new("camera", 1, 2, 2);
        let mono = pool_size("/image", &camera, 2, 5_000_048);
        assert_eq!(mono.samples, (2 + RESERVED_OBSERVER_SUBSCRIBERS) * (2 + 2) + 1 + 2);
        assert_eq!(mono.samples, 23);
        assert_eq!(mono.sample_bytes, 5_000_152, "104 bytes of headers, aligned to 8");
        assert_eq!(mono.bytes, 115_003_496);
        // The same topic of 15 MB rgb8 frames.
        assert_eq!(pool_size("/image", &camera, 2, 15_000_048).bytes, 345_003_496);
        // The default policy holds 649 samples: a megabyte-sized message takes 650 MB.
        let default = pool_size("/cloud", &default_policy(), 2, 1_000_000);
        assert_eq!(default.samples, 649);
        assert_eq!(default.bytes, 649 * 1_000_104);
        // A framework topic reserves no observer slots.
        assert_eq!(pool_size("/clock", &framework_policy(), 2, 8).samples, 32 * (32 + 2) + 1 + 2);
    }

    fn spec(data_type: &str, definition: &str, capacity: PayloadCapacity) -> TopicSpec {
        let md5 = md5_from_definition(data_type, definition).unwrap_or_default();
        TopicSpec::new("/t")
            .with_type(data_type)
            .with_md5(&md5)
            .with_definition(definition)
            .with_payload_capacity(capacity)
    }

    #[test]
    fn a_fixed_type_is_bounded_to_its_size_whatever_the_policy_says() {
        let clock =
            |capacity| resolve_payload(&spec("rosgraph_msgs/Clock", "time clock", capacity));
        assert_eq!(clock(PayloadCapacity::Growable), Ok(PayloadCapacity::Bounded(8)));
        assert_eq!(clock(PayloadCapacity::Bounded(4096)), Ok(PayloadCapacity::Bounded(8)));
        // A bound has no effect on a fixed-size type, also one below its size.
        assert_eq!(clock(PayloadCapacity::Bounded(7)), Ok(PayloadCapacity::Bounded(8)));
        assert_eq!(clock(PayloadCapacity::Bounded(0)), Ok(PayloadCapacity::Bounded(8)));
        // An empty message has empty text: it gets the smallest slot.
        let empty = spec("std_msgs/Empty", "", PayloadCapacity::Growable);
        assert_eq!(resolve_payload(&empty), Ok(PayloadCapacity::Bounded(1)));
        // A publisher that sends no definition gets no size from it: it stays growable.
        let mut bare = spec("rosgraph_msgs/Clock", "time clock", PayloadCapacity::Growable);
        bare.definition.clear();
        assert_eq!(resolve_payload(&bare), Ok(PayloadCapacity::Growable));
    }

    #[test]
    fn a_variable_type_is_growable_unless_it_names_a_bound() {
        let text = |capacity| resolve_payload(&spec("p/Text", "string data", capacity));
        assert_eq!(text(PayloadCapacity::Growable), Ok(PayloadCapacity::Growable));
        assert_eq!(text(PayloadCapacity::default()), Ok(PayloadCapacity::Growable));
        assert_eq!(text(PayloadCapacity::Bounded(300)), Ok(PayloadCapacity::Bounded(300)));
        assert_eq!(text(PayloadCapacity::Bounded(0)), Err(PortError::InvalidArgument));
    }

    #[test]
    fn a_definition_of_another_type_is_refused() {
        let mut wrong = spec("p/A", "int32 a", PayloadCapacity::Growable);
        wrong.definition = "int64 a".to_owned();
        assert_eq!(resolve_payload(&wrong), Err(PortError::InvalidTopic));
    }
}
