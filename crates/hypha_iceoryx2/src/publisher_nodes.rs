//! Which nodes publish on a subscriber's topics, read from the ports' dynamic config.

use iceoryx2::prelude::{CallbackProgression, PortFactory as _};

use crate::subscriber::Iox2Subscriber;

impl Iox2Subscriber {
    /// Append raw ids of nodes holding publisher ports to `ids`, unsorted. Reads no
    /// node registry.
    pub fn publisher_node_ids(&self, ids: &mut Vec<u128>) {
        for factory in self.port_factories() {
            factory.dynamic_config().list_publishers(|publisher| {
                ids.push(publisher.node_id.value());
                CallbackProgression::Continue
            });
        }
    }
}

impl crate::endpoint::Iox2Publisher {
    /// Append raw ids of the nodes holding publisher ports on this publisher's topic to
    /// `ids`, unsorted, its own node among them. Reads no node registry.
    pub fn publisher_node_ids(&self, ids: &mut Vec<u128>) {
        self.service.dynamic_config().list_publishers(|publisher| {
            ids.push(publisher.node_id.value());
            CallbackProgression::Continue
        });
    }
}
