//! The framework endpoints of a timeline: `/clock` and `/clock_progress`, as inputs and
//! outputs that belong to no application. A timeline reaches the bus only through these.

use std::sync::{Arc, Mutex};

use hypha_core::port::PayloadCapacity;

use crate::node::HyphaNode;
use crate::publisher::{HyphaPublisher, PublisherSettings, open_publisher, send_frame_with};
use crate::qos::Declaration;
use crate::status::{Error, HyphaStatus};
use crate::subscriber::{BackendSample, HyphaSubscriber, ReceiveFailure};
use crate::waitset::HyphaWaitSet;

/// The identity of a framework topic: its name, its type and the MD5 of the type.
#[derive(Clone, Copy, Debug)]
pub struct FrameworkTopic<'a> {
    /// The topic name, such as `/clock`.
    pub topic: &'a str,
    /// The message type, such as `rosgraph_msgs/Clock`.
    pub data_type: &'a str,
    /// The MD5 of the message type: every frame is validated against it.
    pub md5: &'a str,
}

/// One frame of a framework input, borrowed for the call that reads it.
#[derive(Clone, Copy)]
pub struct FrameworkSample<'s>(&'s BackendSample);

impl<'s> FrameworkSample<'s> {
    pub(crate) const fn new(sample: &'s BackendSample) -> Self {
        Self(sample)
    }

    /// The message payload.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        self.0.payload()
    }

    /// The host monotonic time, in nanoseconds, at which the publisher sent the frame.
    #[must_use]
    pub fn sent_nanos(&self) -> u64 {
        self.0.header().metadata.transport_sent_nanos
    }
}

/// What one receive on a framework input found.
pub enum Received<T> {
    /// A valid frame, and what the reader made of it.
    Sample(T),
    /// A frame that failed validation. It was taken from the queue and counted.
    Refused,
    /// No frame is queued.
    Empty,
    /// The transport failed: no frame was taken.
    Failed(Error),
}

/// An input that the framework reads itself, such as `/clock`. Each frame is validated
/// against the topic's identity.
pub struct FrameworkInput {
    subscriber: Mutex<Box<HyphaSubscriber>>,
}

impl FrameworkInput {
    /// Open `topic` on `transport`, keeping `depth` samples of each publisher.
    pub(crate) fn open_on(
        transport: &crate::backend::Transport,
        introspection: &Arc<hypha_core::introspection::IntrospectionRegistry>,
        topic: FrameworkTopic<'_>,
        depth: usize,
    ) -> Result<Self, Error> {
        let subscriber =
            crate::subscriber::create_framework_subscriber(transport, introspection, topic, depth)?;
        Ok(Self { subscriber: Mutex::new(subscriber) })
    }

    /// Open `topic` for `node`, keeping `depth` samples of each publisher.
    ///
    /// # Errors
    /// The transport's error, or `InvalidSchema` for an MD5 that is no MD5.
    pub fn open(node: &HyphaNode, topic: FrameworkTopic<'_>, depth: usize) -> Result<Self, Error> {
        Self::open_on(&node.transport, &node.introspection, topic, depth)
    }

    /// How many samples the input keeps of each publisher.
    #[must_use]
    pub fn depth(&self) -> usize {
        crate::locked(&self.subscriber).port.buffer_size()
    }

    /// Take the oldest queued frame and give it to `read`.
    pub fn receive<T>(&self, read: impl FnOnce(FrameworkSample<'_>) -> T) -> Received<T> {
        let subscriber = crate::locked(&self.subscriber);
        match subscriber.receive_validated() {
            Ok(Some(sample)) => Received::Sample(read(FrameworkSample::new(&sample))),
            Ok(None) => Received::Empty,
            // COVERAGE: a framework input carries frames of the node's own peers, which pass
            // validation, and the transport fails a receive only on a corrupt segment; the
            // reader then gets `Refused` or `Failed` and skips or ends its turn.
            Err(ReceiveFailure::Refused(_)) => Received::Refused,
            Err(ReceiveFailure::Transport(status)) => Received::Failed(status),
        }
    }

    /// Attach the input's listener to `set`, so that a frame wakes it. The turn's timeline
    /// then drains the input ([`Turn::drain`](crate::timeline::Turn::drain)).
    ///
    /// # Errors
    /// The status of the attach.
    pub fn attach(&self, set: &HyphaWaitSet) -> Result<(), Error> {
        crate::waitset::attach_framework_input(set, &self.subscriber)
    }

    /// The subscriber, which a `WaitSet` turn drains in one bounded batch.
    pub(crate) const fn subscriber(&self) -> &Mutex<Box<HyphaSubscriber>> {
        &self.subscriber
    }
}

/// An output that the framework sends itself, such as `/clock_progress`.
pub struct FrameworkOutput {
    publisher: HyphaPublisher,
}

impl FrameworkOutput {
    /// Open `topic` for `node`, with `definition`, the message definition, and payloads of
    /// at most `capacity`.
    ///
    /// # Errors
    /// The status of the open.
    pub fn open(
        node: &HyphaNode,
        topic: FrameworkTopic<'_>,
        definition: &str,
        capacity: PayloadCapacity,
    ) -> Result<Self, Error> {
        let settings = PublisherSettings {
            latch: false,
            loaned_samples: 0,
            declaration: Declaration::undeclared(capacity),
        };
        let FrameworkTopic { topic, data_type, md5 } = topic;
        let publisher = open_publisher(node, topic, data_type, md5, definition, settings)?;
        Ok(Self { publisher })
    }

    /// Send one frame of `payload_len` bytes, which `write` fills in the transport's loan.
    ///
    /// # Errors
    /// The status of the loan, of `write` or of the send.
    pub fn send_with(
        &self,
        payload_len: usize,
        write: impl FnOnce(&mut [u8]) -> Result<(), HyphaStatus>,
    ) -> Result<(), HyphaStatus> {
        send_frame_with(&self.publisher, payload_len, write)
    }
}

/// Whether a process other than a dead one publishes `topic` in the node's domain, under
/// any schema.
///
/// # Errors
/// The transport's error.
pub fn topic_has_live_publisher(node: &HyphaNode, topic: &str) -> Result<bool, Error> {
    let listed = node.transport.list_service_ports().map_err(Error::from)?;
    let mut taken = false;
    for stream in listed.iter().filter(|stream| stream.name == topic && stream.publishers > 0) {
        let live = node.transport.live_publishers(&stream.name, stream.schema_hash);
        taken |= live.map_err(Error::from)?.is_some_and(|publishers| publishers > 0);
    }
    Ok(taken)
}
