//! The streams of a topic: one data service for each schema a topic name carries
//! (`hypha_core::port::stream`). Its wake-up event service has the same name.

use hypha_core::port::{PortError, TopicSpec};

pub(crate) use hypha_core::port::stream::Stream;
pub use hypha_core::port::stream::stream_service_name;

/// Refuses, and logs, a topic name of `spec` too long for its stream.
///
/// # Errors
/// [`PortError::InvalidTopic`] for a name longer than its stream or schema record allows.
pub(crate) fn refuse_overlong(spec: &TopicSpec) -> Result<(), PortError> {
    match hypha_core::port::stream::overlong_reason(spec) {
        None => Ok(()),
        Some(reason) => {
            log::error!(target: "hypha/transport", "hypha_iceoryx2: {reason}");
            Err(PortError::InvalidTopic)
        }
    }
}
