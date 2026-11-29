//! Owning received sample handle and accessors.

use std::sync::Arc;

use hypha_wire::frame::ParsedFrame;

use crate::status::Error;
use crate::subscriber::loan_budget::LoanBudget;
use crate::subscriber::{BackendSample, FrameIdentity};

/// An owning sample returned by [`crate::subscriber::subscriber_receive`].
///
/// It holds one transport sample until it is dropped, may outlive its subscriber,
/// and may be released on another thread.
pub struct HyphaReceivedSample {
    pub(crate) sample: Option<BackendSample>,
    pub(crate) budget: Arc<LoanBudget>,
}

impl Drop for HyphaReceivedSample {
    fn drop(&mut self) {
        self.sample.take();
        self.budget.release();
    }
}

/// The payload of an owning sample: the message bytes, valid while it lives.
///
/// # Errors
/// `InvalidArgument` for a sample that holds no transport sample.
pub fn sample_payload(received: &HyphaReceivedSample) -> Result<&[u8], Error> {
    let held = received.sample.as_ref().ok_or(Error::InvalidArgument)?;
    Ok(held.payload())
}

/// The identity of an owning sample, borrowed from it.
///
/// # Errors
/// `InvalidArgument` for a sample that holds no transport sample.
pub fn sample_identity(received: &HyphaReceivedSample) -> Result<FrameIdentity<'_>, Error> {
    let held = received.sample.as_ref().ok_or(Error::InvalidArgument)?;
    let header = held.header();
    let frame = ParsedFrame::accepted(&header, held.payload());
    Ok(FrameIdentity {
        topic: held.topic(),
        transport_sent_nanos: frame.transport_sent_nanos(),
        framework_sent_nanos: frame.framework_sent_nanos(),
        schema_hash: frame.schema_hash(),
    })
}

/// The sample a subscription callback is delivered, which the callback may keep.
/// Opaque to C: `HyphaDelivery::holder` names it for the call only.
pub struct HyphaDeliveryHolder {
    sample: std::cell::Cell<Option<BackendSample>>,
    budget: Arc<LoanBudget>,
}

impl HyphaDeliveryHolder {
    pub(crate) fn new(sample: BackendSample, budget: Arc<LoanBudget>) -> Self {
        Self { sample: std::cell::Cell::new(Some(sample)), budget }
    }

    /// The delivered sample, unless a callback kept it.
    pub(crate) fn sample(&self) -> Option<BackendSample> {
        self.sample.take()
    }

    /// Put back a sample [`HyphaDeliveryHolder::sample`] took.
    pub(crate) fn put_back(&self, sample: BackendSample) {
        self.sample.set(Some(sample));
    }
}

/// Keep the sample of a delivery after its callback returns: the payload stays where it
/// is, in shared memory, until the returned sample is dropped. It counts against the
/// subscriber's budget, which leaves one sample for the next delivery.
///
/// # Errors
/// `BorrowLimit`, counted as a refused loan, while the subscriber's callbacks hold their
/// budget; `InvalidState` when the sample was kept already.
pub fn delivery_retain(holder: &HyphaDeliveryHolder) -> Result<HyphaReceivedSample, Error> {
    let Some(sample) = holder.sample() else {
        return Err(Error::InvalidState);
    };
    if !holder.budget.reserve() {
        holder.budget.refused.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        holder.put_back(sample);
        return Err(Error::BorrowLimit);
    }
    Ok(HyphaReceivedSample { sample: Some(sample), budget: Arc::clone(&holder.budget) })
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod retain_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use hypha_core::port::{QosPolicy, QosRequest, TopicSpec};

    use super::{HyphaDeliveryHolder, delivery_retain, sample_payload};
    use crate::status::Error;
    use crate::subscriber::loan_budget::LoanBudget;

    /// The rules of a kept delivery (#341), on real samples in shared memory: a delivery is
    /// kept once and stays in place; past the budget the keep is refused, counted, and the
    /// sample stays with its delivery; dropping the kept sample gives the budget back.
    #[test]
    fn a_delivery_is_kept_once_within_the_budget_and_a_refusal_is_counted() {
        let name = hypha_testkit::unique_name("retain");
        let sender = hypha_iceoryx2::Iox2Transport::with_name(&format!("{name}_tx")).expect("tx");
        let receiver = hypha_iceoryx2::Iox2Transport::with_name(&format!("{name}_rx")).expect("rx");
        let spec = TopicSpec::new(&format!("/{name}"))
            .with_type("std_msgs/Data")
            .with_md5("d9d213e8c146065ec958333c617eb1a6")
            .with_qos(QosRequest::Declared(QosPolicy::new("retain_test", 8, 16, 8)));
        // The publisher creates the stream; both frames are sent once the subscriber reads it.
        let publisher = sender.publish(&spec).expect("publisher");
        let subscriber = receiver.subscribe(&spec).expect("subscriber");
        let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
        for value in [7_u8, 8] {
            let mut loan = publisher.loan(4).expect("loan");
            loan.as_mut_bytes().copy_from_slice(&[value; 4]);
            let metadata = hypha_wire::frame::FrameMetadata {
                schema_hash: hypha_wire::schema_hash_from_md5("d9d213e8c146065ec958333c617eb1a6")
                    .expect("a schema hash"),
                publisher_id: 1,
                sequence: u64::from(value),
                // A frame stamped before the subscriber existed is dropped as stale.
                transport_sent_nanos: now,
                framework_sent_nanos: now,
            };
            loan.send_frame(metadata, 0).expect("send");
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut samples = Vec::new();
        while samples.len() < 2 && Instant::now() < deadline {
            match subscriber.try_receive().expect("a receive") {
                Some(sample) => samples.push(sample),
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        let [first, second] = <[_; 2]>::try_from(samples).ok().expect("two samples within 10 s");

        let budget = Arc::new(LoanBudget {
            budget: AtomicUsize::new(1),
            held: AtomicUsize::new(0),
            refused: AtomicU64::new(0),
        });
        let first = HyphaDeliveryHolder::new(first, Arc::clone(&budget));
        let kept = delivery_retain(&first).expect("a keep within the budget");
        assert_eq!(
            delivery_retain(&first).err(),
            Some(Error::InvalidState),
            "a delivery is kept once"
        );
        let second = HyphaDeliveryHolder::new(second, Arc::clone(&budget));
        assert_eq!(delivery_retain(&second).err(), Some(Error::BorrowLimit), "the budget is one");
        assert_eq!(budget.refused.load(Ordering::Relaxed), 1, "the refusal is counted");
        assert!(second.sample().is_some(), "a refused keep leaves the sample with its delivery");
        assert_eq!(
            sample_payload(&kept).expect("a payload"),
            &[7; 4],
            "the kept payload is in place"
        );
        assert_eq!(budget.held.load(Ordering::Acquire), 1);
        drop(kept);
        assert_eq!(
            budget.held.load(Ordering::Acquire),
            0,
            "dropping the kept sample frees the budget"
        );
    }
}
