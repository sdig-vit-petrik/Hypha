//! Sending: borrow a buffer, fill it, hand it back.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use hypha_wire::frame::FrameMetadata;

use crate::publisher::{BackendLoan, HyphaPublisher};
use crate::status::Error;

/// A borrowed buffer. Opaque to the caller.
///
/// It is released by `hypha_loan_send` or by `hypha_loan_drop`. Losing the pointer
/// holds a transport buffer until the publisher is released.
pub struct HyphaLoan {
    inner: Option<BackendLoan>,
    schema_hash: u64,
    publisher_id: u64,
    /// The publisher's sequence numbering. A loan that is dropped unsent takes no number.
    sequence: Arc<Sequence>,
    /// Set by `stamp_transport_sent`. `None` stamps the host monotonic clock.
    transport_sent_nanos: Option<u64>,
    /// Set by `hypha_loan_send`. `None` stamps the framework clock.
    framework_sent_nanos: Option<u64>,
    /// The publisher's node has left the bus once this is set: the loan is not sent.
    node_left: Arc<std::sync::atomic::AtomicBool>,
    /// The node's count of the samples its own publishers sent, which a sent frame adds to.
    node_sent: Option<Arc<AtomicU64>>,
}

/// Borrow a frame of `payload_size` payload bytes from `publisher`. A pool with no free
/// buffer drops the sample, which the subscribers count as lost. The bytes are not zeroed:
/// the caller writes every byte it sends.
///
/// # Errors
/// `InvalidState` once the publisher's node has left the bus, or for a loan whose payload
/// is not exactly `payload_size` bytes; the transport's refusal, such as `PoolExhausted`
/// or `TooLarge`.
pub fn publisher_loan_frame(
    publisher: &HyphaPublisher,
    payload_size: usize,
) -> Result<HyphaLoan, Error> {
    let mut held = lend_frame_or_gap(publisher, payload_size, Fill::Unwritten)?;
    let payload = held.payload_mut().ok_or(Error::InvalidState)?;
    if payload.len() != payload_size {
        // COVERAGE: the transport lends a slot that holds at least the bytes asked for, so the
        // payload is exactly `payload_size` long; a transport that lent less would give
        // `InvalidState` here and the loan would be dropped unsent.
        return Err(Error::InvalidState);
    }
    Ok(held)
}

/// [`publisher_loan_frame`] for a loan its caller may ask for again: a refusal takes no
/// sequence number, so the subscribers count no lost frame. The typed loan uses it.
///
/// # Errors
/// As [`publisher_loan_frame`]: `PoolExhausted` for a full pool, `LoanLimit` when the
/// publisher's callers hold all its loans.
pub fn publisher_reserve_frame(
    publisher: &HyphaPublisher,
    payload_size: usize,
) -> Result<HyphaLoan, Error> {
    let mut held = lend_frame(publisher, payload_size)?;
    let payload = held.payload_mut().ok_or(Error::InvalidState)?;
    if payload.len() != payload_size {
        // COVERAGE: the transport lends a slot that holds at least the bytes asked for, so the
        // payload is exactly `payload_size` long; a transport that lent less would give
        // `InvalidState` here and the loan would be dropped unsent.
        return Err(Error::InvalidState);
    }
    Ok(held)
}

/// Send a filled loan. A negative `framework_sent_nanos` stamps framework time on this
/// thread: the time of the step or the replayed callback that sends, else the clock. The
/// loan is released whatever the result.
///
/// # Errors
/// The transport's error; `InvalidState` for a clock that cannot be stamped, once the
/// publisher's node has left the bus, or while another thread sends on the same
/// publisher. None of these sends anything.
pub fn loan_send(mut loan: HyphaLoan, framework_sent_nanos: i64) -> Result<(), Error> {
    if let Ok(nanos) = u64::try_from(framework_sent_nanos) {
        loan.stamp_framework_sent(nanos);
    }
    loan.send_frame()
}

/// Shorten a loan to its first `payload_size` bytes, for a message that came out shorter
/// than the bytes it reserved. The bytes kept are not moved.
///
/// # Errors
/// `InvalidArgument` for a size longer than the loan, which is unchanged; `InvalidState`
/// for a loan already sent.
pub fn loan_shrink(loan: &mut HyphaLoan, payload_size: usize) -> Result<(), Error> {
    let inner = loan.inner.as_mut().ok_or(Error::InvalidState)?;
    inner.shrink(payload_size).map_err(|_| Error::InvalidArgument)
}

/// Borrow a frame of `payload_size` payload bytes from `endpoint`, zeroed.
///
/// The frame takes its sequence number when it is sent, so a loan that is refused or
/// dropped leaves no gap.
pub(crate) fn lend_frame(
    endpoint: &HyphaPublisher,
    payload_size: usize,
) -> Result<HyphaLoan, Error> {
    lend_with(endpoint, payload_size, Fill::Zeroed)
}

/// What a lent frame holds before its caller writes it.
#[derive(Clone, Copy)]
pub(crate) enum Fill {
    /// Zeros, for a loan the application writes as much of as it likes.
    Zeroed,
    /// The slot's earlier bytes: the caller encodes every byte it sends.
    Unwritten,
}

/// [`lend_frame`] with the fill of the bytes chosen.
pub(crate) fn lend_with(
    endpoint: &HyphaPublisher,
    payload_size: usize,
    fill: Fill,
) -> Result<HyphaLoan, Error> {
    if endpoint.node_left.load(Ordering::Acquire) {
        return Err(Error::InvalidState);
    }
    let loan = match fill {
        Fill::Zeroed => endpoint.port.loan(payload_size),
        Fill::Unwritten => endpoint.port.loan_unwritten(payload_size),
    }
    .map_err(Error::from)?;
    Ok(HyphaLoan {
        inner: Some(loan),
        schema_hash: endpoint.schema_hash,
        publisher_id: endpoint.publisher_id,
        sequence: Arc::clone(&endpoint.sequence),
        transport_sent_nanos: None,
        framework_sent_nanos: None,
        node_left: Arc::clone(&endpoint.node_left),
        node_sent: endpoint.node_sent.clone(),
    })
}

/// [`lend_frame`] for a caller that sends its frame at once. A pool with no free buffer, or
/// a publisher whose loans are all held, drops that sample, so it takes a sequence number
/// that the subscribers count as lost.
pub(crate) fn lend_frame_or_gap(
    endpoint: &HyphaPublisher,
    payload_size: usize,
    fill: Fill,
) -> Result<HyphaLoan, Error> {
    lend_with(endpoint, payload_size, fill).or_else(|error| {
        if matches!(error, Error::PoolExhausted | Error::LoanLimit) {
            endpoint.sequence.skip()?;
        }
        Err(error)
    })
}

/// The sequence numbering of one publisher, which its loans share.
///
/// A publisher sends from one thread at a time (Threading in
/// `docs/interface-specification/runtime.md`). A send holds a [`SendClaim`] from the number
/// it takes to the push, so two frames never reach a ring out of the order of their
/// numbers. A send that starts while another thread's send holds the claim is refused,
/// where it would otherwise be dropped unseen by the subscriber's order check (#743).
#[derive(Debug, Default)]
pub(crate) struct Sequence {
    /// The number the last frame took.
    last: AtomicU64,
    /// Set while a send holds the claim.
    sending: AtomicBool,
}

impl Sequence {
    /// Claim the numbering for one send.
    ///
    /// # Errors
    /// `InvalidState` while another thread's send holds the claim.
    pub(crate) fn claim(&self) -> Result<SendClaim<'_>, Error> {
        // Acquire pairs with the Release of the claim before, so `last` reads its number.
        if self.sending.swap(true, Ordering::Acquire) {
            return Err(Error::InvalidState);
        }
        Ok(SendClaim(self))
    }

    /// Take a number for a frame that is never sent, which the subscribers count as lost.
    ///
    /// # Errors
    /// As [`Sequence::claim`].
    pub(crate) fn skip(&self) -> Result<(), Error> {
        self.claim()?.take();
        Ok(())
    }
}

/// One send's hold on its publisher's [`Sequence`], released when dropped.
pub(crate) struct SendClaim<'a>(&'a Sequence);

impl SendClaim<'_> {
    /// Advance the numbering and return the number of the frame that takes it.
    pub(crate) fn take(&self) -> u64 {
        let next = hypha_wire::integrity::next_sequence(self.0.last.load(Ordering::Relaxed));
        self.0.last.store(next, Ordering::Relaxed);
        next
    }
}

impl Drop for SendClaim<'_> {
    fn drop(&mut self) {
        self.0.sending.store(false, Ordering::Release);
    }
}

impl HyphaLoan {
    /// The message bytes of the loan, which the caller writes the message into.
    pub fn payload_mut(&mut self) -> Option<&mut [u8]> {
        Some(self.inner.as_mut()?.as_mut_bytes())
    }

    /// Set the host monotonic send stamp, in place of the host monotonic clock.
    pub(crate) fn stamp_transport_sent(&mut self, nanos: u64) {
        self.transport_sent_nanos = Some(nanos);
    }

    /// Set the framework send stamp, in place of the framework clock.
    pub(crate) fn stamp_framework_sent(&mut self, nanos: u64) {
        self.framework_sent_nanos = Some(nanos);
    }

    /// Stamp the frame, seal its header over the payload and send it. The loan is
    /// released whatever the result, and a send that fails leaves a gap.
    pub(crate) fn send_frame(mut self) -> Result<(), Error> {
        if self.node_left.load(Ordering::Acquire) {
            return Err(Error::InvalidState);
        }
        let inner = self.inner.take().ok_or(Error::InvalidArgument)?;
        // Held to the end of the push; a refused send drops the loan with no number.
        let claim = self.sequence.claim()?;
        let sequence = claim.take();
        let stamp = match self.transport_sent_nanos {
            Some(nanos) => nanos,
            None => {
                u64::try_from(hypha_time::steady_now().nanos()).map_err(|_| Error::InvalidState)?
            }
        };
        // Framework time on this thread: the time of the step or of the replayed callback
        // that sends, else the clock.
        let framework_stamp = match self.framework_sent_nanos {
            Some(nanos) => nanos,
            None => u64::try_from(hypha_time::framework_now().nanos())
                .map_err(|_| Error::InvalidState)?,
        };
        let metadata = FrameMetadata {
            schema_hash: self.schema_hash,
            publisher_id: self.publisher_id,
            sequence,
            transport_sent_nanos: stamp,
            framework_sent_nanos: framework_stamp,
        };
        // The transport adds the latch flag, so the sealed header covers it.
        inner.send_frame(metadata, 0).map_err(Error::from)?;
        if let Some(sent) = self.node_sent.as_ref() {
            sent.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::safe::{
        self, Declaration, PayloadCapacity, PublisherSettings, QosPolicy, QosRequest,
        SubscriberIdentity, SubscriberSettings,
    };
    use crate::status::Error;

    use super::Sequence;

    #[test]
    fn a_claim_numbers_its_send_and_refuses_another_until_it_is_released() {
        let sequence = Sequence::default();
        let claim = sequence.claim().expect("the first claim");
        assert_eq!(claim.take(), 1);
        assert_eq!(sequence.claim().err(), Some(Error::InvalidState), "a second send");
        assert_eq!(sequence.skip(), Err(Error::InvalidState), "a gap meanwhile");
        drop(claim);
        sequence.skip().expect("a gap after the release");
        assert_eq!(sequence.claim().expect("the next claim").take(), 3);
    }

    /// A send that meets another thread's send in progress (#743) is refused, takes no
    /// number and sends nothing; the next send arrives with no gap.
    #[test]
    fn a_send_that_overlaps_another_is_refused_and_leaves_no_gap() {
        const TYPE: &str = "std_msgs/Counter";
        const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
        let name = hypha_testkit::unique_name("overlap");
        let node = safe::node_create(&name, None, None).expect("a node");
        let topic = format!("/{name}");
        let declaration = Declaration {
            request: QosRequest::Declared(QosPolicy::new("test_deep", 32, 32, 32)),
            payload: PayloadCapacity::Bounded(8),
            initial_payload: 0,
        };
        let settings = PublisherSettings { latch: false, loaned_samples: 0, declaration };
        let publisher =
            safe::publish_with_qos(&node, &topic, TYPE, MD5, "", settings).expect("a publisher");
        let identity =
            SubscriberIdentity { data_type: TYPE, expected_md5: Some(MD5), definition: "" };
        let settings = SubscriberSettings {
            depth: 4,
            no_publisher_warning_after_nanos: 0,
            request: QosRequest::Undeclared,
        };
        let subscriber =
            safe::subscribe_typed(&node, &topic, &identity, settings).expect("a subscriber");
        let send = || {
            let loan = safe::publisher_loan_frame(&publisher, 4).expect("a loan");
            safe::loan_send(loan, -1)
        };

        let other_thread = publisher.sequence.claim().expect("a send in progress");
        assert_eq!(send(), Err(Error::InvalidState));
        drop(other_thread);
        send().expect("a send after the other");
        assert!(safe::subscriber_receive(&subscriber).expect("a receive").is_some());
        assert!(safe::subscriber_receive(&subscriber).expect("a receive").is_none());
        assert_eq!(subscriber.missing_sequences(), 0, "the refused send took no number");
        safe::node_destroy(&node);
    }
}
