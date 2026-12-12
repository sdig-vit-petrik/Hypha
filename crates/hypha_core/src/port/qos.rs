//! The service policy of a topic, as every transport applies it.
//!
//! The endpoint that creates a stream stamps its policy on it. An opener that declares
//! another policy is refused, so the limits do not depend on which process started
//! first; an undeclared opener adopts the stamp. A framework topic ([`FRAMEWORK_TOPICS`])
//! always has the framework's fixed limits. A payload bound belongs to each endpoint, not
//! the stamp. A transport adds the layout of its samples ([`pool_size`]) and its own
//! diagnostics.

use crate::port::{PayloadCapacity, PortError, QosPolicy, QosRequest};

/// Publishers the `default` policy admits.
pub const DEFAULT_MAX_PUBLISHERS: usize = 8;

/// Subscribers the `default` policy admits.
pub const DEFAULT_MAX_SUBSCRIBERS: usize = 16;

/// The deepest queue the `default` policy admits, and the depth of a subscriber that
/// asks for none.
pub const DEFAULT_MAX_DEPTH: usize = 32;

/// Publishers the framework's limits admit: one per node of a domain.
pub const FRAMEWORK_MAX_PUBLISHERS: usize = 32;

/// Subscribers the framework's limits admit.
pub const FRAMEWORK_MAX_SUBSCRIBERS: usize = 32;

/// The deepest queue of the framework's limits.
pub const FRAMEWORK_MAX_DEPTH: usize = 32;

/// The topics the framework creates itself, always with the framework's limits.
pub const FRAMEWORK_TOPICS: [&str; 2] = ["/clock", "/clock_progress"];

/// The samples a publisher keeps for a late subscriber (the latch).
pub const HISTORY_SIZE: usize = 1;

/// The samples one subscriber may hold received and not yet released.
pub const MAX_BORROWED_SAMPLES: usize = 2;

/// Subscriber slots a stream keeps for undeclared subscribers (monitoring tools,
/// bridges) on top of the policy's `max_subscribers`, so an observer cannot take a
/// declared subscriber's slot. Framework topics reserve nothing. Each slot costs
/// `max_depth + 2` pool samples on every publisher of the topic.
pub const RESERVED_OBSERVER_SUBSCRIBERS: usize = 3;

/// The `default` policy: hypha's one built-in policy.
#[must_use]
pub fn default_policy() -> QosPolicy {
    QosPolicy::new("default", DEFAULT_MAX_PUBLISHERS, DEFAULT_MAX_SUBSCRIBERS, DEFAULT_MAX_DEPTH)
}

/// The limits of the framework's own topics.
#[must_use]
pub fn framework_policy() -> QosPolicy {
    QosPolicy::new(
        "framework",
        FRAMEWORK_MAX_PUBLISHERS,
        FRAMEWORK_MAX_SUBSCRIBERS,
        FRAMEWORK_MAX_DEPTH,
    )
}

/// True when `topic` is one of [`FRAMEWORK_TOPICS`].
#[must_use]
pub fn is_framework_topic(topic: &str) -> bool {
    FRAMEWORK_TOPICS.contains(&topic)
}

/// The policy an undeclared endpoint creates `topic`'s stream with.
#[must_use]
pub fn undeclared_creation_policy(topic: &str) -> QosPolicy {
    if is_framework_topic(topic) { framework_policy() } else { default_policy() }
}

/// The subscriber ports a stream of `topic` admits under `policy`, observer slots
/// included.
#[must_use]
pub fn subscriber_capacity(topic: &str, policy: &QosPolicy) -> usize {
    if is_framework_topic(topic) {
        return policy.max_subscribers;
    }
    policy.max_subscribers.saturating_add(RESERVED_OBSERVER_SUBSCRIBERS)
}

/// Samples in the pool of one publisher holding `loaned_samples` loans: every
/// subscriber's queue full, their borrowed samples, the latch and the loans. The policy's
/// worst case: `subscribers` queues of `max_depth`.
#[must_use]
pub fn pool_samples(policy: &QosPolicy, subscribers: usize, loaned_samples: usize) -> usize {
    pool_samples_for(std::iter::repeat_n(policy.max_depth, subscribers), loaned_samples)
}

/// Samples in the pool of one publisher for subscribers whose queues hold `depths`
/// samples: each queue full and its borrowed samples, the latch and the loans. A publisher
/// sizes its port by this for the subscribers it has, and grows it when more join.
#[must_use]
pub fn pool_samples_for(depths: impl IntoIterator<Item = usize>, loaned_samples: usize) -> usize {
    depths
        .into_iter()
        .map(|depth| depth.saturating_add(MAX_BORROWED_SAMPLES))
        .fold(0, usize::saturating_add)
        .saturating_add(HISTORY_SIZE)
        .saturating_add(loaned_samples)
}

/// What the pool of one publisher reserves: its samples and their size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSize {
    /// Samples in the pool ([`pool_samples`]).
    pub samples: usize,
    /// Bytes of one sample carrying the payload bound: the headers and the payload, aligned.
    pub sample_bytes: usize,
    /// `samples * sample_bytes`: the shared memory a full pool takes. A sample is resident
    /// once written, so it is the most a publisher takes, reached when every subscriber's
    /// queue is full.
    pub bytes: u64,
}

/// The pool of one publisher of `topic` under `policy`, holding `loaned_samples` loans,
/// whose samples take `sample_bytes` each in the transport's layout.
#[must_use]
pub fn pool_size(
    topic: &str,
    policy: &QosPolicy,
    loaned_samples: usize,
    sample_bytes: usize,
) -> PoolSize {
    let subscribers = subscriber_capacity(topic, policy);
    let samples = pool_samples(policy, subscribers, loaned_samples);
    let bytes = u64::try_from(samples.saturating_mul(sample_bytes)).unwrap_or(u64::MAX);
    PoolSize { samples, sample_bytes, bytes }
}

/// The subscriber slots one subscriber takes from its stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriberSlots {
    /// A declared subscriber: up to `limit` declared subscribers, observers not counted.
    Declared {
        /// The declared subscribers the stream admits.
        limit: usize,
    },
    /// An undeclared subscriber: up to `limit` observers.
    Observer {
        /// The observers the stream admits.
        limit: usize,
    },
    /// A framework topic: its limits are fixed and not split between the two kinds.
    Unsplit,
}

/// The slots a subscriber of `topic` with `request` takes under the `stamped` policy.
#[must_use]
pub fn subscriber_slots(topic: &str, request: &QosRequest, stamped: &QosPolicy) -> SubscriberSlots {
    if is_framework_topic(topic) {
        return SubscriberSlots::Unsplit;
    }
    match request {
        QosRequest::Declared(_) => SubscriberSlots::Declared { limit: stamped.max_subscribers },
        QosRequest::Undeclared => {
            SubscriberSlots::Observer { limit: RESERVED_OBSERVER_SUBSCRIBERS }
        }
    }
}

/// True when a subscriber may create `topic`'s stream: one that declares a policy, or
/// any on a framework topic. A monitoring tool started first must not lock a topic's
/// policy to `default`.
#[must_use]
pub fn subscriber_may_create(topic: &str, request: &QosRequest) -> bool {
    match request {
        QosRequest::Declared(_) => true,
        QosRequest::Undeclared => is_framework_topic(topic),
    }
}

/// The policy an endpoint creates a stream with.
#[must_use]
pub fn creation_policy(topic: &str, request: &QosRequest) -> QosPolicy {
    if is_framework_topic(topic) {
        return framework_policy();
    }
    match request {
        QosRequest::Declared(policy) => policy.clone(),
        QosRequest::Undeclared => undeclared_creation_policy(topic),
    }
}

/// Why an endpoint whose declared policy is not the `stamped` one of its stream is
/// refused, or `None` when it is accepted. `creator` is the node that created the stream,
/// when its stamp names one. The transport logs the reason and refuses with
/// [`PortError::QosMismatch`].
#[must_use]
pub fn stamp_mismatch(
    topic: &str,
    request: &QosRequest,
    stamped: &QosPolicy,
    creator: Option<&str>,
) -> Option<String> {
    if is_framework_topic(topic) {
        return None;
    }
    let QosRequest::Declared(declared) = request else {
        return None;
    };
    if declared == stamped {
        return None;
    }
    let created_by = match creator {
        Some(node) => format!("node '{node}'"),
        None => "a node that names none".to_owned(),
    };
    Some(format!(
        "topic '{topic}': the declared QoS policy {declared} differs from the policy {stamped} of \
         the service, created by {created_by}; this endpoint is refused"
    ))
}

/// The text of a policy stamp: `name/publishers/subscribers/depth`.
#[must_use]
pub fn stamp_text(policy: &QosPolicy) -> String {
    format!(
        "{}/{}/{}/{}",
        policy.name, policy.max_publishers, policy.max_subscribers, policy.max_depth
    )
}

/// The policy a stamp names, or `None` when it names none this build writes.
#[must_use]
pub fn parse_stamp(text: &str) -> Option<QosPolicy> {
    let mut fields = text.split('/');
    let name = fields.next()?;
    let max_publishers = fields.next()?.parse::<usize>().ok()?;
    let max_subscribers = fields.next()?.parse::<usize>().ok()?;
    let max_depth = fields.next()?.parse::<usize>().ok()?;
    if fields.next().is_some() {
        return None;
    }
    let policy = QosPolicy::new(name, max_publishers, max_subscribers, max_depth);
    policy.validate().ok()?;
    Some(policy)
}

/// The payload limit of a publisher that asked for `requested`, of a type whose encoded
/// size is `fixed` when it is fixed. A fixed-size type is bounded to its exact size,
/// whatever was asked, and to one byte at least (an empty message).
///
/// # Errors
/// [`PortError::InvalidArgument`] for a limit of zero on a variable-size type.
pub fn resolve_payload(
    requested: PayloadCapacity,
    fixed: Option<usize>,
) -> Result<PayloadCapacity, PortError> {
    match (requested, fixed) {
        (_, Some(size)) => Ok(PayloadCapacity::Bounded(size.max(1))),
        (PayloadCapacity::Bounded(0), None) => Err(PortError::InvalidArgument),
        (capacity, None) => Ok(capacity),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FRAMEWORK_TOPICS, RESERVED_OBSERVER_SUBSCRIBERS, SubscriberSlots, creation_policy,
        default_policy, framework_policy, parse_stamp, pool_samples, pool_size, resolve_payload,
        stamp_mismatch, stamp_text, subscriber_capacity, subscriber_slots,
        undeclared_creation_policy,
    };
    use crate::port::{PayloadCapacity, PortError, QosPolicy, QosRequest};

    #[test]
    fn the_built_in_policies_have_the_numbers_of_the_design() {
        assert_eq!(default_policy(), QosPolicy::new("default", 8, 16, 32));
        assert_eq!(framework_policy(), QosPolicy::new("framework", 32, 32, 32));
        assert_eq!(FRAMEWORK_TOPICS, ["/clock", "/clock_progress"]);
    }

    #[test]
    fn a_framework_topic_gets_the_framework_limits_and_others_the_default() {
        for topic in ["/clock", "/clock_progress"] {
            assert_eq!(undeclared_creation_policy(topic), framework_policy(), "{topic}");
        }
        for topic in ["/tf", "/clock_in", "/clock_seek", "/node/state", "/clock/extra"] {
            assert_eq!(undeclared_creation_policy(topic), default_policy(), "{topic}");
        }
    }

    #[test]
    fn a_declared_policy_does_not_decide_or_refuse_a_framework_topic() {
        let camera = QosPolicy::new("camera", 4, 64, 256);
        let declared = QosRequest::Declared(camera.clone());
        for topic in FRAMEWORK_TOPICS {
            assert_eq!(creation_policy(topic, &declared), framework_policy(), "{topic}");
            assert_eq!(stamp_mismatch(topic, &declared, &framework_policy(), None), None);
        }
        assert_eq!(creation_policy("/image", &declared), camera);
        assert_eq!(creation_policy("/image", &QosRequest::Undeclared), default_policy());
        let refused = stamp_mismatch("/image", &declared, &default_policy(), Some("cloud_source"));
        assert!(refused.is_some_and(|why| why.contains("node 'cloud_source'")));
        let anonymous = stamp_mismatch("/image", &declared, &default_policy(), None);
        assert!(anonymous.is_some_and(|why| why.contains("created by a node that names none")));
        assert_eq!(stamp_mismatch("/image", &QosRequest::Undeclared, &camera, None), None);
    }

    #[test]
    fn a_stamp_names_its_policy_and_refuses_a_foreign_one() {
        let policy = QosPolicy::new("camera", 4, 64, 256);
        assert_eq!(parse_stamp(&stamp_text(&policy)), Some(policy));
        for refused in [
            "generic/1",
            "a/b/c/d",
            "default/8/16/8/0",
            "/8/16/8",
            "default/8/x/8",
            "camera/0/16/8",
        ] {
            assert_eq!(parse_stamp(refused), None, "{refused}");
        }
        assert_eq!(parse_stamp("camera/8/16/2000"), None, "over the hard bound");
    }

    #[test]
    fn pools_follow_the_policy() {
        let default_subscribers = subscriber_capacity("/camera", &default_policy());
        assert_eq!(default_subscribers, 16 + RESERVED_OBSERVER_SUBSCRIBERS);
        assert_eq!(
            pool_samples(&default_policy(), default_subscribers, 2),
            (16 + RESERVED_OBSERVER_SUBSCRIBERS) * (32 + 2) + 1 + 2
        );
        assert_eq!(subscriber_capacity("/clock", &framework_policy()), 32);
        let camera = QosPolicy::new("camera", 1, 2, 2);
        let mono = pool_size("/image", &camera, 2, 5_000_152);
        assert_eq!(mono.samples, 23);
        assert_eq!(mono.bytes, 23 * 5_000_152);
    }

    #[test]
    fn observers_and_declared_subscribers_split_the_slots_of_a_topic() {
        let declared = QosRequest::Declared(default_policy());
        assert_eq!(
            subscriber_slots("/camera", &QosRequest::Undeclared, &default_policy()),
            SubscriberSlots::Observer { limit: RESERVED_OBSERVER_SUBSCRIBERS }
        );
        assert_eq!(
            subscriber_slots("/camera", &declared, &default_policy()),
            SubscriberSlots::Declared { limit: 16 }
        );
        assert_eq!(
            subscriber_slots("/clock", &declared, &framework_policy()),
            SubscriberSlots::Unsplit
        );
    }

    #[test]
    fn a_fixed_type_is_bounded_to_its_size_and_a_variable_one_keeps_its_request() {
        assert_eq!(
            resolve_payload(PayloadCapacity::Growable, Some(8)),
            Ok(PayloadCapacity::Bounded(8))
        );
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(7), Some(8)),
            Ok(PayloadCapacity::Bounded(8))
        );
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(0), Some(0)),
            Ok(PayloadCapacity::Bounded(1))
        );
        assert_eq!(resolve_payload(PayloadCapacity::Growable, None), Ok(PayloadCapacity::Growable));
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(300), None),
            Ok(PayloadCapacity::Bounded(300))
        );
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(0), None),
            Err(PortError::InvalidArgument)
        );
    }
}
