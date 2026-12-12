//! The service policy an endpoint declares.

use crate::status::Error;

use hypha_core::port::{PayloadCapacity, QosPolicy, QosRequest};

/// The service policy an endpoint declares, and the payload bound of a publisher. An empty
/// `name` declares no policy; the limits are then ignored.
#[derive(Debug, Clone, Copy, Default)]
pub struct QosSettings<'a> {
    /// The policy name: 1 to 32 letters, digits, `_`, `-` or `.`, or empty for none.
    pub name: &'a str,
    /// Publishers the policy admits.
    pub max_publishers: u32,
    /// Subscribers the policy admits.
    pub max_subscribers: u32,
    /// The deepest queue a subscriber of the policy may ask for.
    pub max_depth: u32,
    /// The payload bound of a publisher, in bytes; zero means growable.
    pub max_payload_dynamic: u64,
    /// The first slot size, in bytes, of a growable publisher; zero takes the default.
    pub initial_payload: u64,
}

/// What an endpoint asks of the service and of its payload, as the transport takes it.
pub struct Declaration {
    /// The service policy the endpoint declares, or none.
    pub request: QosRequest,
    /// The payload bound of a publisher. Unused by a subscriber.
    pub payload: PayloadCapacity,
    /// The first slot size of a growable publisher; zero is the default.
    pub initial_payload: usize,
}

impl Declaration {
    /// An endpoint that declares no policy, with the payload bound `payload`.
    #[must_use]
    pub fn undeclared(payload: PayloadCapacity) -> Self {
        Self { request: QosRequest::Undeclared, payload, initial_payload: 0 }
    }
}

/// Reads the declaration of an endpoint from its `qos`.
///
/// # Errors
/// `InvalidArgument` for a limit or payload bound that does not fit `usize`.
pub fn read_declaration(qos: &QosSettings<'_>) -> Result<Declaration, Error> {
    let payload = payload_capacity(qos.max_payload_dynamic)?;
    let initial_payload =
        usize::try_from(qos.initial_payload).map_err(|_| Error::InvalidArgument)?;
    let declares_nothing = qos.name.is_empty();
    if declares_nothing {
        return Ok(Declaration { request: QosRequest::Undeclared, payload, initial_payload });
    }
    let max_publishers = limit(qos.max_publishers)?;
    let max_subscribers = limit(qos.max_subscribers)?;
    let max_depth = limit(qos.max_depth)?;
    let policy = QosPolicy::new(qos.name, max_publishers, max_subscribers, max_depth);
    Ok(Declaration { request: QosRequest::Declared(policy), payload, initial_payload })
}

/// The payload bound of `max_payload_dynamic`: zero is growable.
fn payload_capacity(max_payload_dynamic: u64) -> Result<PayloadCapacity, Error> {
    if max_payload_dynamic == 0 {
        return Ok(PayloadCapacity::Growable);
    }
    usize::try_from(max_payload_dynamic)
        .map(PayloadCapacity::Bounded)
        .map_err(|_| Error::InvalidArgument)
}

/// A limit as a count. The transport checks its bounds.
fn limit(value: u32) -> Result<usize, Error> {
    usize::try_from(value).map_err(|_| Error::InvalidArgument)
}
