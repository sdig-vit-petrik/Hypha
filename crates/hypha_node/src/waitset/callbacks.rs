//! `WaitSet` callbacks ownership and C ABI implementation.

use crate::status::CallbackAction;

use super::{
    DataCallback, ExecutionHealth, FrameIdentity, HyphaDelivery, HyphaSampleIdentity, HyphaWaitSet,
    IntervalHandler, SampleDelivery, host_now_nanos,
};

/// Deliver one validated sample. `received_nanos` is the host time validation
/// read for it, or zero when validation read no clock. The sample is released on return.
pub(super) fn invoke_data(
    health: &ExecutionHealth,
    callback: &mut DataCallback,
    sample: &crate::backend::Sample,
    received_nanos: u64,
    set: &HyphaWaitSet,
) -> CallbackAction {
    let answer = match callback {
        DataCallback::Foreign(Some(foreign)) => {
            foreign.deliver(&HyphaDelivery::from_view(&sample_delivery(sample, received_nanos)))
        }
        DataCallback::Native(handler) => {
            handler.deliver(&sample_delivery(sample, received_nanos), set)
        }
        // COVERAGE: a registration's context is released only as it leaves the registry, and a
        // registration that left is never dispatched; a released one would answer Continue.
        DataCallback::Foreign(None) => return CallbackAction::Continue,
    };
    health.recorded(answer)
}

/// Call a C timer callback for one due period; nothing for a released one.
pub(super) fn invoke_interval(
    health: &ExecutionHealth,
    callback: &mut Option<Box<dyn IntervalHandler>>,
    missed: u64,
) -> CallbackAction {
    let Some(callback) = callback.as_mut() else {
        // COVERAGE: a timer's context is released only as it leaves the registry, and a
        // registration that left is never dispatched; a released one would answer Continue.
        return CallbackAction::Continue;
    };
    health.recorded(callback.tick(missed))
}

/// The delivery of one sample, which the dispatcher has validated.
fn sample_delivery(sample: &crate::backend::Sample, received_nanos: u64) -> SampleDelivery<'_> {
    let header = sample.header().metadata;
    // Validation read the clock for any frame with a send time, so only a frame stamped
    // zero needs a read here.
    let now = if received_nanos == 0 { host_now_nanos() } else { received_nanos };
    let age = now.saturating_sub(header.transport_sent_nanos);
    SampleDelivery {
        payload: sample.payload(),
        identity: FrameIdentity {
            topic: sample.topic(),
            transport_sent_nanos: header.transport_sent_nanos,
            framework_sent_nanos: header.framework_sent_nanos,
            schema_hash: header.schema_hash,
        },
        transport_age_nanos: age,
    }
}

impl HyphaDelivery {
    /// The C view of `delivery`, which borrows its payload and topic.
    fn from_view(delivery: &SampleDelivery<'_>) -> Self {
        Self {
            payload: delivery.payload.as_ptr(),
            payload_len: delivery.payload.len(),
            transport_age_nanos: delivery.transport_age_nanos,
            identity: HyphaSampleIdentity::from_view(&delivery.identity),
        }
    }
}
