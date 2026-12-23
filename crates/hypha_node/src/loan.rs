//! Sending: borrow a buffer, fill it, hand it back.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_wire::frame::{FLAG_LATCHED, FrameMetadata};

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
    /// The host clocks of the publisher's node.
    clock: &'static dyn crate::timeline::HostClock,
    /// The publisher's sequence counter. A loan that is dropped unsent takes no number.
    sequence_counter: Arc<AtomicU64>,
    /// Set by `stamp_transport_sent`. `None` stamps the host monotonic clock.
    transport_sent_nanos: Option<u64>,
    /// The frame's flags, beside those that the transport sets.
    flags: u32,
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
/// The transport's error; `InvalidState` for a clock that cannot be stamped, or once the
/// publisher's node has left the bus, which sends nothing.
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
        clock: endpoint.clock,
        sequence_counter: Arc::clone(&endpoint.next_sequence),
        transport_sent_nanos: None,
        flags: 0,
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
    lend_with(endpoint, payload_size, fill).inspect_err(|error| {
        if matches!(error, Error::PoolExhausted | Error::LoanLimit) {
            take_sequence(&endpoint.next_sequence);
        }
    })
}

/// Advance `counter` and return the number of the frame that takes it.
///
/// A compare-exchange loop, not `fetch_update`: newer Rust deprecates that name, and its
/// successor `try_update` is newer than the minimum supported Rust.
pub(crate) fn take_sequence(counter: &AtomicU64) -> u64 {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = hypha_wire::integrity::next_sequence(current);
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            // COVERAGE: this runs only when another thread advances the counter between the load
            // and the exchange, or the weak exchange fails on its own; a single test thread cannot
            // interleave there, and the loop then retries with the value it saw.
            Err(actual) => current = actual,
        }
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

    /// Send the frame as a sample that stands since the host monotonic time `nanos`: that is
    /// its send stamp, and a subscriber that joined since takes it, as it takes a latched one.
    pub fn stand_since(&mut self, nanos: u64) {
        self.stamp_transport_sent(nanos);
        self.flags = FLAG_LATCHED;
    }

    /// Set the framework send stamp, in place of the framework clock.
    pub(crate) fn stamp_framework_sent(&mut self, nanos: u64) {
        self.framework_sent_nanos = Some(nanos);
    }

    /// Stamp the frame, seal its header over the payload and send it. The sequence number is
    /// taken at commit time inside the transport's delivery lock so concurrent threads sending
    /// on one publisher always push frames in strict sequence order (#743). The loan is
    /// released whatever the result; a send that fails after validation leaves a gap.
    pub(crate) fn send_frame(mut self) -> Result<(), Error> {
        if self.node_left.load(Ordering::Acquire) {
            return Err(Error::InvalidState);
        }
        let inner = self.inner.take().ok_or(Error::InvalidArgument)?;
        let stamp = match self.transport_sent_nanos {
            Some(nanos) => nanos,
            None => u64::try_from(self.clock.steady().nanos()).map_err(|_| Error::InvalidState)?,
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
            sequence: 0,
            transport_sent_nanos: stamp,
            framework_sent_nanos: framework_stamp,
        };
        // The transport adds the latch flag and assigns the sequence number inside its
        // delivery lock, so ring order always matches sequence order (#743).
        // COVERAGE: the transport refuses a frame only when the loan has no slot, which no test
        // causes. The lost frame takes its number here, so the subscribers count it.
        if let Err(cause) = inner
            .send_frame_sequenced(metadata, self.flags, || take_sequence(&self.sequence_counter))
        {
            take_sequence(&self.sequence_counter);
            return Err(Error::from(cause));
        }
        if let Some(sent) = self.node_sent.as_ref() {
            sent.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}
