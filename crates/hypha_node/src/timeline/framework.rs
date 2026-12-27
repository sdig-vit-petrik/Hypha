//! The framework endpoints of a timeline: `/clock` and `/clock_progress`, as inputs and
//! outputs that belong to no application. A timeline reaches the bus only through these.

use std::sync::Mutex;

use hypha_core::port::PayloadCapacity;
use hypha_core::port::dispatch::{EventOutcome, Progression, StopReason, Trigger};

use crate::backend::waitset::{Answer, Call, Next, WaitSet};

use crate::node::HyphaNode;
use crate::publisher::{HyphaPublisher, PublisherSettings, open_publisher, send_frame_with};
use crate::status::Error;
use crate::subscriber::{BackendSample, HyphaSubscriber};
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
    /// No frame is queued, or the transport failed ([`HyphaSubscriber::receive_validated`]).
    Empty,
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
        clock: &'static dyn super::HostClock,
        topic: FrameworkTopic<'_>,
        depth: usize,
    ) -> Result<Self, Error> {
        let subscriber =
            crate::subscriber::create_framework_subscriber(transport, clock, topic, depth)?;
        Ok(Self { subscriber: Mutex::new(subscriber) })
    }

    /// Open `topic` for `node`, keeping `depth` samples of each publisher.
    ///
    /// # Errors
    /// The transport's error, or `InvalidSchema` for an MD5 that is no MD5.
    pub fn open(node: &HyphaNode, topic: FrameworkTopic<'_>, depth: usize) -> Result<Self, Error> {
        Self::open_on(&node.transport, node.host_clock(), topic, depth)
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
            // validation; the reader then gets `Refused` and skips it.
            Err(_) => Received::Refused,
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

    /// A watch of this input on `node`, for a wait outside any `WaitSet` run. A frame that
    /// arrives after this call ends the next [`FrameWatch::wait`]; open the watch before
    /// the first [`Self::receive`] that finds the input empty, so no frame is missed.
    ///
    /// # Errors
    /// The transport's error.
    pub fn watch(&self, node: &HyphaNode) -> Result<FrameWatch, Error> {
        let listeners = crate::locked(&self.subscriber).port.open_listeners();
        let mut set = node.transport.waitset()?;
        set.attach(listeners, Trigger::Wake)?;
        Ok(FrameWatch { set })
    }

    /// The subscriber, which a `WaitSet` turn drains in one bounded batch.
    pub(crate) const fn subscriber(&self) -> &Mutex<Box<HyphaSubscriber>> {
        &self.subscriber
    }
}

/// A wait for the next frame of one [`FrameworkInput`], from [`FrameworkInput::watch`].
pub struct FrameWatch {
    set: WaitSet,
}

impl FrameWatch {
    /// Sleep until a frame arrives, `limit` passes or the process is asked to stop. True
    /// when a frame arrived. The calling thread sleeps on the input's wake-up; it reads no
    /// clock of its own.
    ///
    /// # Errors
    /// The transport's error when the wait fails.
    pub fn wait(&mut self, limit: std::time::Duration) -> Result<bool, Error> {
        let mut run = self.set.start_run(Some(limit));
        let mut arrived = false;
        let report = loop {
            // Asked before each sleep, after the run read the word it sleeps on: a stop recorded
            // earlier is seen here, and a later one rings that word.
            if crate::process_stop::stop_requested() {
                return Ok(false);
            }
            let call = match run.next(&self.set, |_| None) {
                Next::Call(call) => call,
                Next::End(report) => break report,
            };
            let answer = match call {
                // The first frame ends the run.
                Call::Event(_) => {
                    arrived = true;
                    Answer::Event(EventOutcome::Stop)
                }
                Call::Timers | Call::Tick => Answer::Progress(Progression::Continue),
            };
            if let Some(report) = run.answer(answer) {
                break report;
            }
        };
        let report = self.set.end_run(report);
        match (report.reason, report.error) {
            (StopReason::Requested | StopReason::Deadline, _) => Ok(arrived),
            // COVERAGE: a watch run ends in another way only on a failed native wait, which no
            // test can cause.
            (_, cause) => Err(cause.map_or(Error::InvalidState, Error::from)),
        }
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
        let settings = PublisherSettings::bounded_by(capacity);
        let FrameworkTopic { topic, data_type, md5 } = topic;
        let publisher = open_publisher(node, topic, data_type, md5, definition, settings)?;
        Ok(Self { publisher })
    }

    /// Send one frame of `payload_len` bytes, which `write` fills in the transport's loan.
    /// With `stands_since` the sample stands since that host monotonic time
    /// ([`HyphaLoan::stand_since`](crate::loan::HyphaLoan::stand_since)).
    ///
    /// # Errors
    /// The status of the loan, of `write` or of the send.
    pub fn send_with(
        &self,
        payload_len: usize,
        stands_since: Option<u64>,
        write: impl FnOnce(&mut [u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        send_frame_with(&self.publisher, payload_len, stands_since, write)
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
