//! The rows the node state is judged from: the subscribers of one node and the cycle input
//! bindings that read them. This crate renders nothing.

use std::sync::{Arc, Mutex, MutexGuard};

/// One subscriber.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointRow {
    /// The id of this row while its endpoint lives. Never 0.
    pub id: u64,
    /// The topic name.
    pub topic: String,
    /// The message type, such as `std_msgs/Empty`.
    pub data_type: String,
    /// The MD5 of the message definition, which with the topic names the endpoint's
    /// stream; empty for an endpoint that names none.
    pub md5: String,
}

impl EndpointRow {
    /// A row for `topic` of type `data_type` with no MD5.
    #[must_use]
    pub fn new(topic: impl Into<String>, data_type: impl Into<String>) -> Self {
        Self { id: 0, topic: topic.into(), data_type: data_type.into(), md5: String::new() }
    }
}

/// Required or optional role of one cycle input binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputRole {
    /// Node health judges this binding.
    Required,
    /// Node health excludes this binding.
    Optional,
}

/// One cycle input binding, including bindings that have no live source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputBindingRow {
    /// The cycle name.
    pub cycle: String,
    /// The input's declaration-order index.
    pub index: u32,
    /// The topic name, or empty when the input is unwired.
    pub topic: String,
    /// The id of the subscriber row this binding reads, or `None` when unwired.
    pub subscriber: Option<u64>,
    /// The role of this binding in node health.
    pub role: InputRole,
}

/// The rows of one node, in registration order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// The subscriber rows.
    pub subscribers: Vec<EndpointRow>,
    /// The input binding rows.
    pub input_bindings: Vec<InputBindingRow>,
}

/// One row the registry holds, by the section it belongs to.
#[derive(Debug, Clone)]
pub enum Row {
    /// Subscriber endpoint.
    Subscriber(EndpointRow),
    /// One cycle input binding.
    InputBinding(InputBindingRow),
}

#[derive(Default)]
struct State {
    rows: Vec<(u64, Row)>,
    next_id: u64,
}

/// A safe, synchronized registry of one node's rows.
#[derive(Default)]
pub struct IntrospectionRegistry {
    state: Mutex<State>,
}

impl IntrospectionRegistry {
    /// Create an empty shared registry wrapped in an [`Arc`].
    #[must_use]
    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        crate::locked(&self.state)
    }

    fn add(&self, row: Row) -> u64 {
        let mut state = self.state();
        state.next_id = state.next_id.wrapping_add(1);
        let id = state.next_id;
        state.rows.push((id, row));
        id
    }

    fn remove(&self, id: u64) {
        self.state().rows.retain(|(row_id, _)| *row_id != id);
    }

    /// Take a point-in-time copy of the current rows.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let state = self.state();
        let mut snapshot = Snapshot::default();
        for (id, row) in &state.rows {
            match row {
                Row::Subscriber(endpoint) => {
                    snapshot.subscribers.push(EndpointRow { id: *id, ..endpoint.clone() });
                }
                Row::InputBinding(input) => snapshot.input_bindings.push(input.clone()),
            }
        }
        snapshot
    }
}

/// A row whose lifetime follows the endpoint or binding that owns it.
pub struct IntrospectionRow {
    registry: Arc<IntrospectionRegistry>,
    id: u64,
}

impl IntrospectionRow {
    /// Add a row that is removed when this handle is dropped.
    #[must_use]
    pub fn new(registry: &Arc<IntrospectionRegistry>, row: Row) -> Self {
        let id = registry.add(row);
        Self { registry: Arc::clone(registry), id }
    }

    /// The id of this row, as a snapshot reports it. Never 0.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for IntrospectionRow {
    fn drop(&mut self) {
        self.registry.remove(self.id);
    }
}
