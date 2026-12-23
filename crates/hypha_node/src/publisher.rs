//! Sending: borrow a buffer, fill it, hand it back.

use std::sync::Arc;

use hypha_core::message::MessageIdentity;
use hypha_core::port::{PayloadCapacity, TopicSpec};
use hypha_msgs::hypha_msgs::NodeState;
use hypha_wire::frame::MAX_PAYLOAD_LEN;

use crate::node::HyphaNode;
use crate::status::Error;

pub(crate) type BackendPublisher = crate::backend::Publisher;
pub(crate) type BackendLoan = crate::backend::Loan;

/// A sending endpoint. Opaque to the caller.
pub struct HyphaPublisher {
    /// The node that made this publisher; `None` for a framework publisher.
    pub(crate) owner_node: Option<crate::node::NodeId>,
    /// The host clocks of the node, which the loans of this publisher stamp their frames with.
    pub(crate) clock: &'static dyn crate::timeline::HostClock,
    pub(crate) cycle_owned: std::sync::atomic::AtomicBool,
    pub(crate) port: BackendPublisher,
    pub(crate) max_payload_bytes: usize,
    /// The most loans this publisher may hold at once.
    pub(crate) loaned_samples: usize,
    pub(crate) schema_hash: u64,
    pub(crate) publisher_id: u64,
    /// The sequence number the last frame took. A publisher is still used from one thread
    /// at a time.
    pub(crate) next_sequence: Arc<std::sync::atomic::AtomicU64>,
    /// Set when the node that made this publisher left the bus: nothing is sent then.
    pub(crate) node_left: Arc<std::sync::atomic::AtomicBool>,
    /// The node's count of the samples its own publishers sent; `None` for a publisher of
    /// the framework, whose samples are no output of the application.
    pub(crate) node_sent: Option<Arc<std::sync::atomic::AtomicU64>>,
}

/// The largest message a cycle output of this publisher may stage: the port's bound, or for
/// a growable port (no bound) the largest message a frame can carry. A bound above that is
/// cut to it, as the transport does at the loan.
fn payload_bound(port_bound: Option<usize>) -> usize {
    port_bound.map_or(MAX_PAYLOAD_LEN, |bound| bound.min(MAX_PAYLOAD_LEN))
}

/// What `open_publisher` opens a publisher with, once the options are read. A topic's
/// service has one shape for every topic: a publisher says only what is its own.
pub struct PublisherSettings {
    /// True when the publisher latches its samples.
    pub latch: bool,
    /// Samples this publisher may hold on loan at once. Zero selects the default.
    pub loaned_samples: u32,
    /// The largest message of a variable-size type; a fixed-size type is bounded to its
    /// exact size.
    pub payload: PayloadCapacity,
    /// The first slot size, in bytes, of a growable publisher; zero is the default.
    pub initial_payload: usize,
}

impl PublisherSettings {
    /// A publisher that does not latch, holds the default loans and has the payload bound
    /// `payload`.
    #[must_use]
    pub const fn bounded_by(payload: PayloadCapacity) -> Self {
        Self { latch: false, loaned_samples: 0, payload, initial_payload: 0 }
    }
}

/// The payload bound of `max_payload` bytes as the C ABI states it: zero is growable.
///
/// # Errors
/// `InvalidArgument` for a bound that does not fit `usize`.
pub fn payload_capacity(max_payload: u64) -> Result<PayloadCapacity, Error> {
    if max_payload == 0 {
        return Ok(PayloadCapacity::Growable);
    }
    usize::try_from(max_payload).map(PayloadCapacity::Bounded).map_err(|_| Error::InvalidArgument)
}

/// The node's own report topics and the one type each carries.
const REPORT_TOPICS: [(&str, &str, &str); 1] = [(
    "state",
    <NodeState as MessageIdentity>::TYPE_NAME,
    <NodeState as MessageIdentity>::SCHEMA_HASH,
)];

/// Refuses a publisher of another type than the report's on the node's own `~/state`: a
/// tool reads that topic by its type.
fn refuse_a_foreign_report_type(
    node: &HyphaNode,
    name: &str,
    data_type: &str,
    md5: &str,
) -> Result<(), Error> {
    if node.kind == hypha_core::port::NodeKind::CliTool {
        return Ok(());
    }
    for (suffix, report_type, report_md5) in REPORT_TOPICS {
        let own = format!("~/{suffix}");
        let Ok(resolved_own) = node.resolve_name(&own) else {
            // COVERAGE: `~/state` of a node name that passed its check is always a valid topic,
            // and a CLI tool node returned above; if it did not resolve, the check would skip
            // the report topic.
            continue;
        };
        let foreign = name == resolved_own && !md5.eq_ignore_ascii_case(report_md5);
        if foreign {
            log::error!(target: "hypha", "hypha: '{name}' is refused: {own} carries {report_type}, not {data_type}");
            return Err(Error::InvalidTopic);
        }
    }
    Ok(())
}

/// The loans of a publisher of `settings` on `name`, once its limits are checked: zero is
/// the default, more than [`MAX_LOANED_SAMPLES`] is a resource limit, a payload bound above
/// what a frame carries ([`MAX_PAYLOAD_LEN`]) or a first slot size above the bound is an
/// invalid argument. Each refusal records its reason.
///
/// [`MAX_LOANED_SAMPLES`]: hypha_core::port::qos::MAX_LOANED_SAMPLES
fn endpoint_limits(name: &str, settings: &PublisherSettings) -> Result<usize, Error> {
    use crate::last_error::refuse;
    use hypha_core::port::qos::MAX_LOANED_SAMPLES;

    let loaned_samples = match usize::try_from(settings.loaned_samples) {
        Ok(0) => hypha_core::port::PUBLISHER_LOANED_SAMPLES,
        Ok(count) if count <= MAX_LOANED_SAMPLES => count,
        _ => {
            let reason = format!(
                "topic '{name}': {} loans are refused; a publisher holds 1 to {MAX_LOANED_SAMPLES} loans",
                settings.loaned_samples
            );
            return Err(refuse(Error::ResourceLimit, &reason));
        }
    };
    let limit = match settings.payload {
        PayloadCapacity::Bounded(limit) if limit > MAX_PAYLOAD_LEN => {
            let reason = format!(
                "topic '{name}': a payload bound of {limit} bytes is refused; a frame carries at \
                 most {MAX_PAYLOAD_LEN} bytes"
            );
            return Err(refuse(Error::InvalidArgument, &reason));
        }
        PayloadCapacity::Bounded(limit) => limit,
        PayloadCapacity::Growable => MAX_PAYLOAD_LEN,
    };
    if settings.initial_payload > limit {
        let reason = format!(
            "topic '{name}': a first slot of {} bytes is refused; it is above the payload bound \
             of {limit} bytes",
            settings.initial_payload
        );
        return Err(refuse(Error::InvalidArgument, &reason));
    }
    Ok(loaned_samples)
}

/// Open a publisher of `node` on `topic`, which may name the node (`~/x`).
///
/// The publisher has no `owner_node`: a framework publisher belongs to no application.
pub(crate) fn open_publisher(
    node: &HyphaNode,
    topic: &str,
    data_type: &str,
    md5: &str,
    definition: &str,
    settings: PublisherSettings,
) -> Result<HyphaPublisher, Error> {
    let resolved = node.resolve_name(topic)?;
    let name = resolved.as_str();
    refuse_a_foreign_report_type(node, name, data_type, md5)?;
    let loaned_samples = endpoint_limits(name, &settings)?;
    let mut spec = TopicSpec::new(name)
        .with_type(data_type)
        .with_md5(md5)
        .with_definition(definition)
        .with_loaned_samples(loaned_samples)
        .with_payload_capacity(settings.payload)
        .with_initial_payload(settings.initial_payload);
    if settings.latch {
        spec = spec.latched();
    }
    if !spec.has_valid_public_name() || !spec.has_valid_schema_identity() {
        return Err(Error::InvalidTopic);
    }
    let schema_hash = hypha_wire::schema_hash_from_md5(md5).ok_or(Error::InvalidTopic)?;
    let port = node.transport.publish(&spec).map_err(Error::from)?;
    let max_payload_bytes = payload_bound(port.max_payload());
    Ok(HyphaPublisher {
        owner_node: None,
        clock: node.host_clock(),
        cycle_owned: std::sync::atomic::AtomicBool::new(false),
        port,
        max_payload_bytes,
        loaned_samples,
        schema_hash,
        publisher_id: hypha_wire::integrity::next_publisher_id(
            crate::subscriber::host_now_nanos(node.host_clock()),
            std::process::id(),
        ),
        next_sequence: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        node_left: Arc::clone(&node.left),
        node_sent: None,
    })
}

/// Publish `topic` of `node`, which may name the node (`~/x`), with the type identity
/// and `settings`; see `hypha_publish`. The publisher belongs to `node`.
///
/// # Errors
/// `InvalidTopic` for a refused name or type identity, and the transport's error.
pub fn publish(
    node: &HyphaNode,
    topic: &str,
    data_type: &str,
    md5: &str,
    definition: &str,
    settings: PublisherSettings,
) -> Result<HyphaPublisher, Error> {
    let mut publisher = open_publisher(node, topic, data_type, md5, definition, settings)?;
    publisher.owner_node = Some(node.id);
    publisher.node_sent = Some(Arc::clone(&node.sent_samples));
    Ok(publisher)
}

/// The smallest queue size among the subscribers connected to `publisher`, or 0 when
/// none is connected.
#[must_use]
pub fn publisher_min_subscriber_buffer(publisher: &HyphaPublisher) -> usize {
    publisher.port.min_subscriber_buffer().unwrap_or(0)
}

/// Encode directly into a stack-owned loan. Failed writes release it unsent. A pool
/// with no free buffer drops the sample. With `stands_since` the sample stands since that
/// time ([`HyphaLoan::stand_since`](crate::loan::HyphaLoan::stand_since)).
pub(crate) fn send_frame_with(
    publisher: &HyphaPublisher,
    payload_len: usize,
    stands_since: Option<u64>,
    write: impl FnOnce(&mut [u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut loan =
        crate::loan::lend_frame_or_gap(publisher, payload_len, crate::loan::Fill::Unwritten)?;
    let payload = loan.payload_mut().ok_or(Error::Backend)?;
    if payload.len() != payload_len {
        // COVERAGE: the transport lends a slot that holds at least the bytes asked for, so the
        // payload is exactly `payload_len` long; a transport that lent less would give
        // `Backend` here and the loan would be dropped unsent.
        return Err(Error::Backend);
    }
    write(payload)?;
    if let Some(nanos) = stands_since {
        loan.stand_since(nanos);
    }
    loan.send_frame()?;
    Ok(())
}

/// The number of subscribers `publisher` reaches now, or `None` when the transport
/// cannot tell.
#[must_use]
pub fn publisher_subscriber_count(publisher: &HyphaPublisher) -> Option<usize> {
    publisher.port.subscriber_count()
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PAYLOAD_LEN, PayloadCapacity, PublisherSettings, endpoint_limits, payload_bound,
    };
    use crate::status::Error;

    #[test]
    fn a_growable_port_is_bounded_by_the_frame_not_unbounded() {
        assert_eq!(payload_bound(Some(8)), 8);
        assert_eq!(payload_bound(None), MAX_PAYLOAD_LEN);
        assert_eq!(payload_bound(Some(usize::MAX)), MAX_PAYLOAD_LEN);
    }

    /// The largest bound a frame carries is accepted and one byte more is refused, checked
    /// before any shared memory is reserved.
    #[test]
    fn the_payload_bound_is_accepted_up_to_what_a_frame_carries() {
        let settings = |payload| PublisherSettings {
            latch: false,
            loaned_samples: 0,
            payload,
            initial_payload: 0,
        };
        assert!(
            endpoint_limits("/t", &settings(PayloadCapacity::Bounded(MAX_PAYLOAD_LEN))).is_ok()
        );
        assert!(matches!(
            endpoint_limits("/t", &settings(PayloadCapacity::Bounded(MAX_PAYLOAD_LEN + 1))),
            Err(Error::InvalidArgument)
        ));
    }
}
