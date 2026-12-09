//! The `#[repr(C)]` options and views of the endpoint calls, and their conversions from and
//! to the plain types of `hypha_node`.

use std::os::raw::c_char;

use hypha_node::QosSettings;
use hypha_node::safe::FrameIdentity;

use crate::HyphaStatus;
use crate::boundary::borrow_str;

/// The service policy an endpoint declares, and the payload bound of a publisher.
/// The struct holds no allocation and needs no destruction. The name is UTF-8, not
/// NUL-terminated, borrowed for the call that receives it and copied before that call
/// returns. A refused limit or name is `HYPHA_STATUS_INVALID_ARGUMENT`. A policy declared
/// on a framework topic (`/clock`, `/clock_progress`) is checked for validity only.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaQos {
    /// The policy name bytes, or null when `name_len` is zero. The name is 1 to 32
    /// letters, digits, `_`, `-` or `.`, starting with a letter or digit.
    ///
    /// `name_len == 0` declares no policy; the endpoint adopts the topic's service. A
    /// publisher creates a missing service with hypha's `default` policy. A subscriber
    /// gets `HYPHA_STATUS_NOT_AVAILABLE` until a publisher has opened a non-framework topic.
    ///
    /// `name_len > 0`: the service must carry the same name and limits, or the endpoint is
    /// refused with `HYPHA_STATUS_QOS_MISMATCH`. A missing service is created with them.
    pub name: *const c_char,
    /// The byte count of `name`. Zero declares no policy.
    pub name_len: usize,
    /// Publishers the policy admits: 1 to 256 (`default`: 8; a framework topic: 32).
    /// Ignored when `name_len` is zero.
    pub max_publishers: u32,
    /// Subscribers the policy admits: 1 to 256 (`default`: 16; a framework topic: 32).
    /// Ignored when `name_len` is zero.
    pub max_subscribers: u32,
    /// The deepest queue a subscriber of the policy may ask for: 1 to 1024 (`default`
    /// and a framework topic: 32). Ignored when `name_len` is zero.
    pub max_depth: u32,
    /// The payload bound of a publisher, in bytes, for a type whose size varies. Zero
    /// means growable. A fixed-size type is bounded to its exact encoded size, and a
    /// larger loan or publish than the bound is `HYPHA_STATUS_TOO_LARGE`. A subscriber
    /// ignores it.
    pub max_payload_dynamic: u64,
    /// The first slot size, in bytes, of a growable publisher: a hint, not a bound. Zero
    /// takes the framework default (4096). A value that does not fit `size_t` is
    /// `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub initial_payload: u64,
}

impl Default for HyphaQos {
    /// An endpoint that declares no policy and has no payload bound.
    fn default() -> Self {
        Self {
            name: std::ptr::null(),
            name_len: 0,
            max_publishers: 0,
            max_subscribers: 0,
            max_depth: 0,
            max_payload_dynamic: 0,
            initial_payload: 0,
        }
    }
}

/// Endpoint options of a publisher, passed to `hypha_publish_with_qos`.
///
/// The payload bound is `qos.max_payload_dynamic`: zero is growable, and a fixed-size
/// type is bounded to its exact encoded size. A bound that does not fit `size_t` is
/// `HYPHA_STATUS_INVALID_ARGUMENT`; a larger loan or publish fails with
/// `HYPHA_STATUS_TOO_LARGE` and sends nothing. A growable publisher's first slot size is
/// `qos.initial_payload`, 4096 bytes when zero.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct HyphaPublisherOptions {
    /// 1 enables late-joiner replay, 0 does not. Any other value is
    /// `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub latch: i32,
    /// Samples this publisher may hold on loan at once. Zero selects the framework
    /// default, `PUBLISHER_LOANED_SAMPLES` (2). A value that does not fit is
    /// `HYPHA_STATUS_RESOURCE_LIMIT`.
    pub loaned_samples: u32,
    /// The service policy this publisher declares, and its payload bound.
    pub qos: HyphaQos,
}

/// Identity joined from the subscription topic and the frame header.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaSampleIdentity {
    /// Subscription topic bytes.
    pub topic: *const c_char,
    /// Topic byte count.
    pub topic_len: usize,
    /// Host monotonic time, in nanoseconds, at which the publisher sent the frame.
    pub transport_sent_nanos: u64,
    /// Framework time, in nanoseconds, at which the publisher sent the frame: simulated
    /// time on a sim-time node, and wall time otherwise.
    pub framework_sent_nanos: u64,
    /// 64-bit schema hash prefix from MD5.
    pub schema_hash: u64,
}

/// Endpoint and resource options of a subscriber, passed to `hypha_subscribe_typed`.
///
/// `qos` declares the service policy the topic must carry, or none. Its payload bound
/// does not apply to a subscriber.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaSubscriberOptions {
    /// Number of pending samples retained for this subscriber. Zero selects the
    /// service's maximum depth. A depth above the service's `max_depth` is refused
    /// with `HYPHA_STATUS_RESOURCE_LIMIT`.
    pub depth: usize,
    /// Warn once after this many nanoseconds without a connected publisher. Zero disables it.
    /// A wildcard pattern never warns.
    pub no_publisher_warning_after_nanos: u64,
    /// The service policy this subscriber declares, or none.
    pub qos: HyphaQos,
}

/// The counters of one subscriber, as `hypha_subscriber_counters` writes them: seven
/// `uint64_t`, 56 bytes, owned by the caller, with nothing to destroy. Every counter but
/// `loan_budget` and `loan_held` only grows, and wraps.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaSubscriberCounters {
    /// `sequence_gap`: frames refused because their sequence was not newer
    /// than the last accepted one of their publisher. A lost frame is not one.
    pub sequence_gap: u64,
    /// `invalid_frame`: frames whose layout is not an hypha frame.
    pub invalid_frame: u64,
    /// `corrupt_payload`: frames whose CRC-32C does not match.
    pub corrupt_payload: u64,
    /// `schema_mismatch`: frames whose header names another schema than the
    /// stream they arrived on, a fault of their sender.
    pub schema_mismatch: u64,
    /// `loan_budget`: the owning samples the subscriber may hold at once.
    pub loan_budget: u64,
    /// `loan_held`: the owning samples it holds now.
    pub loan_held: u64,
    /// `loan_refused`: owning receives refused because the budget was full.
    pub loan_refused: u64,
}

impl HyphaQos {
    /// The policy as `hypha_node` reads it. The name is not read when `name_len` is zero.
    ///
    /// # Errors
    /// `InvalidArgument` for a null or non-UTF-8 name.
    ///
    /// # Safety
    /// `name` points to `name_len` readable bytes when that is not zero.
    pub(crate) unsafe fn settings(&self) -> Result<QosSettings<'_>, HyphaStatus> {
        let name = if self.name_len == 0 {
            ""
        } else {
            // SAFETY: the caller guarantees `name_len` readable bytes at `name`.
            unsafe { borrow_str(self.name, self.name_len) }?
        };
        Ok(QosSettings {
            name,
            max_publishers: self.max_publishers,
            max_subscribers: self.max_subscribers,
            max_depth: self.max_depth,
            max_payload_dynamic: self.max_payload_dynamic,
            initial_payload: self.initial_payload,
        })
    }
}

impl From<&FrameIdentity<'_>> for HyphaSampleIdentity {
    /// The C view of `identity`, which borrows its topic.
    fn from(identity: &FrameIdentity<'_>) -> Self {
        let topic = identity.topic.as_bytes();
        Self {
            topic: topic.as_ptr().cast::<c_char>(),
            topic_len: topic.len(),
            transport_sent_nanos: identity.transport_sent_nanos,
            framework_sent_nanos: identity.framework_sent_nanos,
            schema_hash: identity.schema_hash,
        }
    }
}

impl From<hypha_node::HyphaSubscriberCounters> for HyphaSubscriberCounters {
    fn from(counters: hypha_node::HyphaSubscriberCounters) -> Self {
        Self {
            sequence_gap: counters.sequence_gap,
            invalid_frame: counters.invalid_frame,
            corrupt_payload: counters.corrupt_payload,
            schema_mismatch: counters.schema_mismatch,
            loan_budget: counters.loan_budget,
            loan_held: counters.loan_held,
            loan_refused: counters.loan_refused,
        }
    }
}
