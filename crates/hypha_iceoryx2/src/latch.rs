//! Latching through the service history of iceoryx2.
//!
//! iceoryx2 hands each publisher's last sample to a new subscriber. A latched
//! publisher sets `FLAG_LATCHED`, and a subscriber drops earlier samples without it
//! (`hypha_core::port::stream::is_unlatched_history`).

use std::sync::{Arc, Weak};

use iceoryx2::port::notifier::Notifier;
use iceoryx2::port::publisher::Publisher;
use iceoryx2::port::update_connections::UpdateConnections;

use crate::header::Iox2FrameHeader;
use crate::transport::Ipc;

/// A latched publisher, woken when a subscriber joins it.
pub(crate) struct LatchedPort {
    pub(crate) publisher: Weak<Publisher<Ipc, [u8], Iox2FrameHeader>>,
    pub(crate) notifier: Arc<Notifier<Ipc>>,
    pub(crate) topic: String,
}

impl LatchedPort {
    /// Hand the history to the subscribers that joined since the last call, and
    /// wake them. Returns false once the publisher is gone.
    pub(crate) fn replay(&mut self) -> bool {
        let Some(publisher) = self.publisher.upgrade() else {
            return false;
        };
        if publisher.update_connections().is_err() {
            log::warn!(target: "hypha/transport", "hypha_iceoryx2: latched topic {} cannot reach a new subscriber",
                    self.topic);
            return true;
        }
        if !crate::notification::notified(&self.notifier.notify()) {
            log::warn!(target: "hypha/transport", "hypha_iceoryx2: latched replay on {} was sent but its wake failed",
                    self.topic);
        }
        true
    }
}
