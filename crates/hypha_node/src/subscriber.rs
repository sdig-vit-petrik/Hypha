//! Receiving: callback delivery remains ephemeral; owning receive keeps one
//! transport sample until its explicit release.
//!
//! [`subscribe`] opens a subscriber by type and MD5, and [`subscribe_stream`] by the hash of
//! one stream.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

mod no_publisher;
use no_publisher::NoPublisherWatch;
pub mod framework;
pub(crate) mod loan_budget;
pub(crate) use framework::create_framework_subscriber;

use crate::node::HyphaNode;
use crate::sample::HyphaReceivedSample;
use hypha_core::frame_validation::FrameValidator;
use hypha_core::port::TopicSpec;
use loan_budget::LoanBudget;

use crate::status::Error;

type BackendSubscriber = crate::backend::Subscriber;
pub(crate) type BackendSample = crate::backend::Sample;

const MAX_BORROWED_SAMPLES: usize = crate::backend::MAX_BORROWED_SAMPLES;
pub(crate) const MODE_UNSET: u8 = 0;
pub(crate) const MODE_RECEIVE: u8 = 1;
/// A `WaitSet` attachment dispatches this subscriber's samples.
pub(crate) const MODE_DISPATCH: u8 = 2;
/// A cycle input drains this subscriber into its history.
pub(crate) const MODE_SOURCE: u8 = 3;
/// The node drains this framework input (`/clock`, `/clock_progress`) itself.
pub(crate) const MODE_FRAMEWORK: u8 = 4;

/// The refused-frame warning: one line per subscriber per second.
pub(crate) const REJECTION_REPORT_NANOS: u64 = 1_000_000_000;

/// The identity of one received frame, borrowed from the sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameIdentity<'a> {
    /// The subscription topic.
    pub topic: &'a str,
    /// Host monotonic time, in nanoseconds, at which the publisher sent the frame.
    pub transport_sent_nanos: u64,
    /// Framework time, in nanoseconds, at which the publisher sent the frame.
    pub framework_sent_nanos: u64,
    /// 64-bit schema hash prefix from MD5.
    pub schema_hash: u64,
}

/// A receiving endpoint. Opaque to the caller.
///
/// It has one delivery style: owning receive (Rust SDK only), `WaitSet` dispatch or a cycle
/// input. The first claim fixes the style and a detach does not release it; the others then
/// return `InvalidOperation` and consume no sample. A notification is a wake hint, never data.
pub struct HyphaSubscriber {
    /// The node that created this subscriber; `None` for a framework subscriber.
    pub(crate) owner_node: Option<crate::node::NodeId>,
    /// The host clocks of the node, which this subscriber reads for its warnings.
    pub(crate) clock: &'static dyn crate::timeline::HostClock,
    pub(crate) topic: String,
    /// The message type it was opened with, empty for none.
    pub(crate) data_type: String,
    /// The MD5 of that type, empty for none.
    pub(crate) md5: String,
    pub(crate) port: BackendSubscriber,
    budget: Arc<LoanBudget>,
    pub(crate) mode: AtomicU8,
    /// True while one `WaitSet` registration dispatches this subscriber.
    attached: AtomicBool,
    validator: FrameValidator,
    /// The warning when this subscriber's stream has no publisher.
    no_publisher_watch: NoPublisherWatch,
    /// Rate limit of the refused-frame warning.
    rejection_report: hypha_time::Throttle,
    /// Whether the last drain receive failed in the transport: the failing episode of
    /// [`HyphaSubscriber::receive_validated_with`], which logs its start once.
    transport_failing: AtomicBool,
}

impl HyphaSubscriber {
    /// Check, once per second at most, whether the stream has a publisher port, and warn
    /// once it has had none for the warning delay. A check reads the stream's publisher
    /// ports: no syscall, no open. A port of a crashed publisher counts until the backend
    /// reclaims its node. `now_nanos` is the host time the caller read.
    pub(crate) fn check_no_publisher_warning(&self, now_nanos: u64) {
        let watch = &self.no_publisher_watch;
        if !watch.due(now_nanos) {
            return;
        }
        if !watch.observe(self.port.has_publisher_ports(), self.clock.instant()) {
            return;
        }
        let domain = match crate::backend::domain::domain() {
            Ok("") => "<default>".to_owned(),
            Ok(domain) => domain.to_owned(),
            // COVERAGE: a subscriber exists only on a domain that was valid when it opened; the
            // text would name the domain error instead.
            Err(cause) => format!("<unavailable: {cause:?}>"),
        };
        log::warn!(target: "hypha/subscriber",
            "hypha: no publisher connected to topic '{}' in domain '{domain}' after {} ms; if the publisher runs in another container, check that {} shared",
            self.topic,
            watch.after.as_millis(),
            crate::backend::SHARED_PATHS
        );
    }

    /// The cumulative count of frames this subscriber lost before it read them. It only grows.
    #[must_use]
    pub fn missing_sequences(&self) -> u64 {
        self.validator.missing_sequences()
    }

    /// Frames sent before the first accepted from each publisher.
    #[must_use]
    pub fn validator_sent_before_first(&self) -> u64 {
        self.validator.sent_before_first()
    }

    /// One receive of a drain: the next valid sample, or `None` when the drain is over.
    ///
    /// A transport failure took nothing, so repeating it makes no progress: it ends the
    /// drain as an empty queue does. It is logged at ERROR once, when its episode starts,
    /// and again after a receive that did not fail and then fails anew.
    ///
    /// # Errors
    /// The status of a frame that validation refused. It was taken from the queue and
    /// counted, and the drain may continue.
    pub(crate) fn receive_validated(&self) -> Result<Option<BackendSample>, Error> {
        self.receive_validated_with(|_| (), || false)
            .map(|received| received.map(|(sample, ())| sample))
    }

    /// [`HyphaSubscriber::receive_validated`], processing the authenticated frame while its
    /// sample is borrowed. `free_a_slot` is asked to give back a borrowed sample when one is
    /// queued and the borrow budget is spent; it says whether it did.
    ///
    /// # Errors
    /// As [`HyphaSubscriber::receive_validated`].
    pub(crate) fn receive_validated_with<T>(
        &self,
        consume: impl FnOnce(hypha_wire::frame::ParsedFrame<'_>) -> T,
        free_a_slot: impl FnMut() -> bool,
    ) -> Result<Option<(BackendSample, T)>, Error> {
        let received = self.receive_checked_with(consume, free_a_slot);
        let failed = matches!(received, Err(ReceiveFailure::Transport(_)));
        let (result, starts) =
            end_drain_on_failure(received, self.transport_failing.swap(failed, Ordering::Relaxed));
        if let Some(status) = starts {
            // COVERAGE: the transport fails a receive only on a corrupt segment, which no
            // test builds; `end_drain_on_failure` is tested for the rule.
            log::error!(target: "hypha/subscriber", "hypha: subscriber of topic '{}' lost its transport: status {status:?}; \
                        its samples are not received until the transport recovers", self.topic);
        }
        result
    }

    /// Take one sample and validate its header, payload and sequence; process its frame
    /// while the sample is borrowed.
    ///
    /// # Errors
    /// [`ReceiveFailure::Transport`] when no sample could be taken, and
    /// [`ReceiveFailure::Refused`] when validation rejected one.
    fn receive_checked_with<T>(
        &self,
        consume: impl FnOnce(hypha_wire::frame::ParsedFrame<'_>) -> T,
        mut free_a_slot: impl FnMut() -> bool,
    ) -> Result<Option<(BackendSample, T)>, ReceiveFailure> {
        let received = loop {
            match self.port.try_receive() {
                Err(hypha_core::port::PortError::BorrowLimit) if free_a_slot() => {}
                received => break received,
            }
        };
        match received {
            Ok(Some(sample)) => match validate_integrity(self, &sample) {
                Ok(frame) => {
                    let value = consume(frame);
                    Ok(Some((sample, value)))
                }
                Err(status) => Err(ReceiveFailure::Refused(status)),
            },
            Ok(None) => Ok(None),
            // COVERAGE: the transport fails a receive only when it cannot map a publisher's pool
            // (`ResourceLimit`, tested in `hypha_shm`) or on a corrupt segment, which no test
            // builds here; the failure goes to the caller as ReceiveFailure::Transport.
            Err(cause) => Err(ReceiveFailure::Transport(Error::from(cause))),
        }
    }

    /// Fix the one style that drains this subscriber's queue.
    ///
    /// The first claim decides; a claim of another style returns `InvalidOperation`.
    /// `Ok` carries the style held before the claim.
    pub(crate) fn claim(&self, mode: u8) -> Result<u8, Error> {
        let claimed =
            self.mode.compare_exchange(MODE_UNSET, mode, Ordering::AcqRel, Ordering::Acquire);
        match claimed {
            Ok(previous) => Ok(previous),
            Err(held) if held == mode => Ok(held),
            Err(_) => Err(Error::InvalidOperation),
        }
    }

    /// Claim this subscriber for one cycle input, which alone drains it from then on.
    ///
    /// Any earlier claim returns `InvalidOperation`.
    pub(crate) fn claim_for_input(&self) -> Result<(), Error> {
        let previous = self.claim(MODE_SOURCE)?;
        if previous == MODE_SOURCE { Err(Error::InvalidOperation) } else { Ok(()) }
    }

    /// Claim this subscriber for dispatch by one `WaitSet` registration.
    ///
    /// Another style returns `InvalidOperation`, a second registration `InvalidState`.
    /// `Ok` carries the style held before.
    pub(crate) fn attach_for_dispatch(&self) -> Result<u8, Error> {
        let previous = self.claim(MODE_DISPATCH)?;
        if self.attached.swap(true, Ordering::AcqRel) {
            return Err(Error::InvalidState);
        }
        Ok(previous)
    }

    /// Record that the registration that dispatched this subscriber is gone.
    /// The dispatch style stays claimed; another `WaitSet` may now attach the subscriber.
    pub(crate) fn end_dispatch(&self) {
        self.attached.store(false, Ordering::Release);
    }

    /// Undo [`HyphaSubscriber::attach_for_dispatch`] for an attach that failed.
    // COVERAGE: its one caller, the failure of the native attach, is marked in
    // `waitset/registrations.rs`; the claim would go back to its earlier style.
    pub(crate) fn undo_attach(&self, previous: u8) {
        self.attached.store(false, Ordering::Release);
        self.mode.store(previous, Ordering::Release);
    }
}

/// Why the owning receive produced no usable sample.
///
/// A refused frame was taken from the queue; a transport failure took nothing. A drain
/// never sees the difference: [`HyphaSubscriber::receive_validated`] ends it on the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReceiveFailure {
    /// The transport could not produce a sample.
    Transport(Error),
    /// A sample arrived and validation rejected it.
    Refused(Error),
}

impl ReceiveFailure {
    /// The error a caller reports for this failure.
    pub(crate) fn error(self) -> Error {
        match self {
            Self::Transport(status) | Self::Refused(status) => status,
        }
    }
}

/// The rule of a drain receive: a transport failure ends the drain as an empty queue does. The
/// second answer is the status to log: set when the failure starts an episode, which `was_failing`
/// says the receive before did not already begin.
fn end_drain_on_failure<T>(
    received: Result<Option<T>, ReceiveFailure>,
    was_failing: bool,
) -> (Result<Option<T>, Error>, Option<Error>) {
    match received {
        Ok(received) => (Ok(received), None),
        Err(ReceiveFailure::Refused(status)) => (Err(status), None),
        Err(ReceiveFailure::Transport(status)) => {
            let starts = hypha_core::dispatch::transport_failure_starts(was_failing, true);
            (Ok(None), starts.then_some(status))
        }
    }
}

/// The SDK default of `SubscriberSettings::no_publisher_warning_after_nanos`: 5 s.
/// The ABI value zero disables the warning.
pub const HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS: u64 = 5_000_000_000;

/// The message identity a subscriber names: type, accepted MD5 and definition.
#[derive(Debug, Clone, Copy)]
pub struct SubscriberIdentity<'a> {
    /// The message type, empty for none.
    pub data_type: &'a str,
    /// The MD5 the subscriber accepts, or `None` for any.
    pub expected_md5: Option<&'a str>,
    /// The message definition of `expected_md5`, empty for none.
    pub definition: &'a str,
}

/// The endpoint and resource options of a subscriber.
#[derive(Debug, Clone)]
pub struct SubscriberSettings {
    /// Pending samples retained: 1 to 256 (`hypha_core::port::qos::MAX_QUEUE`). Zero
    /// selects the default queue of 32; a deeper one is `InvalidArgument`.
    pub depth: usize,
    /// Warn once after this many nanoseconds without a publisher. Zero disables it.
    pub no_publisher_warning_after_nanos: u64,
}

/// Subscribe on `node` to `topic` (a literal topic or a wildcard pattern). See
/// `hypha_subscribe_typed`.
///
/// # Errors
/// `InvalidSchema` for an invalid MD5 or a definition without type and MD5,
/// `InvalidTopic` for a refused name, and the transport's error otherwise.
pub fn subscribe_typed(
    node: &HyphaNode,
    topic: &str,
    identity: &SubscriberIdentity<'_>,
    settings: SubscriberSettings,
) -> Result<Arc<HyphaSubscriber>, Error> {
    let SubscriberIdentity { data_type, expected_md5, definition } = *identity;
    let expected_schema_hash = match expected_md5 {
        None => None,
        Some(md5) => Some(hypha_wire::schema_hash_from_md5(md5).ok_or(Error::InvalidSchema)?),
    };
    let resolved = node.resolve_name(topic)?;
    let name = resolved.as_str();
    let mut spec = TopicSpec::new(name);
    if !data_type.is_empty() {
        spec = spec.with_type(data_type);
    }
    // An MD5 selects the stream of its schema; without one the subscriber reads them all.
    spec = match expected_md5 {
        Some(md5) => spec.with_md5(md5),
        None => spec.reading_every_schema(),
    };
    if !definition.is_empty() {
        if expected_md5.is_none() || data_type.is_empty() {
            return Err(Error::InvalidSchema);
        }
        spec = spec.with_definition(definition);
    }
    let md5 = expected_md5.unwrap_or_default();
    open(node, spec, &settings, Own { data_type, md5, schema_hash: expected_schema_hash })
}

/// Subscribe on `node` to the one stream of `schema_hash` on the literal `topic`, which the
/// subscriber names no MD5 for: a reader that follows the streams a listing shows, such as
/// a tool, reads each by its hash whether or not its schema is known. It reads no other
/// stream, and a frame on it that names another hash is refused as in any typed subscriber.
///
/// # Errors
/// `InvalidTopic` for a refused name or a pattern, `NotAvailable` when the stream does not
/// exist, and the transport's error otherwise.
pub fn subscribe_stream(
    node: &HyphaNode,
    topic: &str,
    schema_hash: u64,
    settings: SubscriberSettings,
) -> Result<Arc<HyphaSubscriber>, Error> {
    let resolved = node.resolve_name(topic)?;
    if resolved.contains('*') {
        return Err(Error::InvalidTopic);
    }
    let spec = TopicSpec::new(resolved.as_str()).reading_stream(schema_hash);
    open(node, spec, &settings, Own { data_type: "", md5: "", schema_hash: Some(schema_hash) })
}

/// What a subscriber says it reads: the type and MD5 its node state names, and the
/// hash every frame on its stream must carry; `None` for a reader of several streams.
struct Own<'a> {
    data_type: &'a str,
    md5: &'a str,
    schema_hash: Option<u64>,
}

/// The subscriber of `spec`, with the type and MD5 its node state names. Its frames
/// must carry the hash of the one stream it reads, when it reads one.
fn open(
    node: &HyphaNode,
    mut spec: TopicSpec,
    settings: &SubscriberSettings,
    own: Own<'_>,
) -> Result<Arc<HyphaSubscriber>, Error> {
    let Own { data_type, md5, schema_hash: expected_schema_hash } = own;
    if hypha_core::port::qos::queue_depth(settings.depth).is_err() {
        let reason = format!(
            "topic '{}': a queue of {} samples is refused; a subscriber's queue holds 1 to {} samples",
            spec.name,
            settings.depth,
            hypha_core::port::qos::MAX_QUEUE
        );
        return Err(crate::last_error::refuse(Error::InvalidArgument, &reason));
    }
    if settings.depth > 0 {
        spec = spec.keeping(settings.depth);
    }
    let name = spec.name.clone();
    let port = node.transport.subscribe(&spec).map_err(Error::from)?;
    let depth = port.buffer_size();
    let budget = Arc::new(LoanBudget {
        budget: AtomicUsize::new(depth.min(MAX_BORROWED_SAMPLES)),
        held: AtomicUsize::new(0),
        refused: AtomicU64::new(0),
    });
    Ok(Arc::new(HyphaSubscriber {
        owner_node: Some(node.id),
        clock: node.host_clock(),
        topic: name.clone(),
        data_type: data_type.to_owned(),
        md5: md5.to_owned(),
        port,
        budget,
        mode: AtomicU8::new(MODE_UNSET),
        attached: AtomicBool::new(false),
        validator: FrameValidator::new(expected_schema_hash),
        no_publisher_watch: NoPublisherWatch::new(
            no_publisher_delay(&name, settings.no_publisher_warning_after_nanos),
            node.host_clock().instant(),
        ),
        rejection_report: hypha_time::Throttle::new(REJECTION_REPORT_NANOS),
        transport_failing: AtomicBool::new(false),
    }))
}

/// The delay before the no-publisher warning of a subscription on `topic`.
///
/// A wildcard pattern with no match at creation never warns.
fn no_publisher_delay(topic: &str, warning_after_nanos: u64) -> Duration {
    let is_pattern = topic.contains('*');
    if is_pattern {
        return Duration::ZERO;
    }
    Duration::from_nanos(warning_after_nanos)
}

pub(crate) fn host_now_nanos(clock: &dyn crate::timeline::HostClock) -> u64 {
    // The monotonic clock counts from a fixed start and is never negative.
    u64::try_from(clock.steady().nanos())
        .unwrap_or_else(|_| hypha_sys::fail_stop("the steady clock read a negative time"))
}

/// Validate one received sample. Every rejection is counted before it is returned and
/// logged at most once per second per subscriber.
fn validate_integrity<'a>(
    endpoint: &HyphaSubscriber,
    sample: &'a BackendSample,
) -> Result<hypha_wire::frame::ParsedFrame<'a>, Error> {
    let header = sample.header();
    endpoint
        .validator
        .validate_with(sample.topic_code(), &header, sample.payload(), || {
            endpoint.port.publisher_came_after(sample)
        })
        .inspect_err(|rejection| {
            if let Some(more) = endpoint.rejection_report.due(host_now_nanos(endpoint.clock)) {
                log::warn!(target: "hypha/subscriber",
                    "hypha: topic '{}' refused a frame: {rejection}; {more} more refused since the last report",
                    endpoint.topic);
            }
        })
        .map_err(Error::from)
}

/// The number of publishers currently connected to the subscriber's topic.
///
/// # Errors
/// The transport's error when the count cannot be read.
pub fn subscriber_publisher_count(subscriber: &HyphaSubscriber) -> Result<usize, Error> {
    subscriber.port.publisher_count().map_err(Error::from)
}

/// The topic `subscriber` resolved at creation, such as `/<node>/x` for `~/x`.
#[must_use]
pub fn subscriber_topic(subscriber: &HyphaSubscriber) -> &str {
    &subscriber.topic
}

/// An owning receive: one sample, or `None` when the queue is empty. The sample stays
/// valid until it is dropped. The first receive claims the subscriber.
///
/// # Errors
/// `InvalidOperation` for a subscriber a `WaitSet` claimed, `BorrowLimit` while it holds
/// its budget of samples, and the validation or transport error of the receive.
pub fn subscriber_receive(
    endpoint: &HyphaSubscriber,
) -> Result<Option<HyphaReceivedSample>, Error> {
    endpoint.claim(MODE_RECEIVE)?;
    if !endpoint.budget.reserve() {
        endpoint.budget.refused.fetch_add(1, Ordering::Relaxed);
        return Err(Error::BorrowLimit);
    }
    match endpoint
        .receive_checked_with(|_| (), || false)
        .map(|received| received.map(|(sample, ())| sample))
    {
        Ok(Some(sample)) => Ok(Some(HyphaReceivedSample {
            sample: Some(sample),
            budget: Arc::clone(&endpoint.budget),
        })),
        Ok(None) => {
            endpoint.budget.release();
            Ok(None)
        }
        Err(ReceiveFailure::Transport(Error::BorrowLimit)) => {
            // COVERAGE: the node's loan budget refuses a receive before the transport can run
            // out of samples to lend; had the transport refused, the budget is released and
            // BorrowLimit goes to the caller.
            endpoint.budget.release();
            endpoint.budget.refused.fetch_add(1, Ordering::Relaxed);
            Err(Error::BorrowLimit)
        }
        Err(failure) => {
            endpoint.budget.release();
            Err(failure.error())
        }
    }
}

/// The transport counters of one subscriber, as `hypha_subscriber_state` writes them in
/// `HyphaInputState.transport`. Every counter but `loan_budget` and `loan_held` only grows,
/// and wraps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Transport {
    /// `not_newer`: frames refused because their sequence was not newer
    /// than the last accepted one of their publisher. A lost frame is not one.
    pub not_newer: u64,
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
    /// `waiting_publishers`: the live publishers of the subscriber's streams that have not
    /// admitted it yet; a state, not a counter. Its stream from each starts at admission.
    pub waiting_publishers: u64,
}

impl Transport {
    /// The frames refused for what they hold. `not_newer` is not in it.
    #[must_use]
    pub const fn rejected(&self) -> u64 {
        self.invalid_frame.wrapping_add(self.corrupt_payload).wrapping_add(self.schema_mismatch)
    }
}

/// The counters of `endpoint`. Each counter is read atomically, the eight not at one instant.
#[must_use]
pub fn subscriber_counters(endpoint: &HyphaSubscriber) -> Transport {
    let validation = endpoint.validator.stats();
    Transport {
        not_newer: validation.not_newer,
        invalid_frame: validation.invalid_frame,
        corrupt_payload: validation.corrupt_payload,
        schema_mismatch: validation.schema_mismatch,
        // `usize` is at most 64 bits on every supported target.
        loan_budget: u64::try_from(endpoint.budget.budget.load(Ordering::Acquire)).unwrap_or(0),
        loan_held: u64::try_from(endpoint.budget.held.load(Ordering::Acquire)).unwrap_or(0),
        loan_refused: endpoint.budget.refused.load(Ordering::Acquire),
        waiting_publishers: u64::try_from(endpoint.port.waiting_publishers()).unwrap_or(u64::MAX),
    }
}

/// The state of `endpoint` as a bare reader: its identity, its transport counters and the
/// frames its sequences lost. It has no capture and does not count for a node.
#[must_use]
pub fn subscriber_state(endpoint: &HyphaSubscriber) -> crate::cycle::InputState {
    crate::cycle::InputState {
        topic: endpoint.topic.clone(),
        data_type: endpoint.data_type.clone(),
        md5: endpoint.md5.clone(),
        loss: crate::cycle::Loss { sequence: endpoint.missing_sequences(), ..Default::default() },
        transport: subscriber_counters(endpoint),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests;
