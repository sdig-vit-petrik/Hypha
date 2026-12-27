//! Owning received sample handle and accessors.

use hypha_wire::frame::ParsedFrame;

use crate::subscriber::{BackendSample, FrameIdentity};

/// An owning sample returned by [`crate::subscriber::subscriber_receive`].
///
/// It holds one transport sample until it is dropped, may outlive its subscriber,
/// and may be released on another thread.
pub struct HyphaReceivedSample(pub(crate) BackendSample);

/// The payload of an owning sample: the message bytes, valid while it lives.
#[must_use]
pub fn sample_payload(received: &HyphaReceivedSample) -> &[u8] {
    received.0.payload()
}

/// The identity of an owning sample, borrowed from it.
#[must_use]
pub fn sample_identity(received: &HyphaReceivedSample) -> FrameIdentity<'_> {
    let header = received.0.header();
    let frame = ParsedFrame::accepted(&header, received.0.payload());
    FrameIdentity {
        topic: received.0.topic(),
        transport_sent_nanos: frame.transport_sent_nanos(),
        framework_sent_nanos: frame.framework_sent_nanos(),
        schema_hash: frame.schema_hash(),
    }
}
