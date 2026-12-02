//! Owning receive for the tests that read a C subscriber by hand, through
//! `hypha_node::safe::subscriber_receive` on the subscriber the C handle names.

use hypha_ffi::{HyphaStatus, HyphaSubscriber};
use hypha_node::safe::{sample_payload, subscriber_receive};

/// One received sample, copied out of the transport sample, which is already released.
pub(crate) struct Frame {
    /// The message payload.
    pub(crate) payload: Vec<u8>,
}

/// Take the next sample of `subscriber`: `Ok(None)` when none is queued; a refused frame
/// is consumed and counted.
/// # Safety
/// `subscriber` must be a live handle from `hypha_subscribe_typed`.
pub(crate) unsafe fn receive(
    subscriber: *mut HyphaSubscriber,
) -> Result<Option<Frame>, HyphaStatus> {
    // SAFETY: the caller passes a live handle, which points to the runtime's subscriber.
    let Some(endpoint) = (unsafe { subscriber.as_ref() }) else {
        return Err(HyphaStatus::InvalidArgument);
    };
    let received = match subscriber_receive(endpoint) {
        Ok(Some(received)) => received,
        Ok(None) => return Ok(None),
        Err(error) => return Err(HyphaStatus::from(error)),
    };
    let payload = sample_payload(&received).map_err(HyphaStatus::from)?.to_vec();
    Ok(Some(Frame { payload }))
}
