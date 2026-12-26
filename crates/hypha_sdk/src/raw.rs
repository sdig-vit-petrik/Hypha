//! Raw pub/sub: a topic identity plus bytes, with no compiled-in message type.

use crate::{CheckId, Freshness, SetLevel, StateLevel};
use std::sync::Arc;

mod discovery;
mod publisher;
pub use discovery::{GraphWatch, domain, list_nodes};
use discovery::{list_topic_ports, open_graph_watch};
/// True when `name` is a CLI tool node name, `_hyphacli_<tool>`. Any number of
/// processes run under one such name, and the tools do not show them.
pub use hypha_node::safe::is_cli_node_name;
/// True when `topic` is matched by the filter `pattern`: `*` is one
/// segment, a trailing `**` the remaining ones, `**` alone every topic.
pub use hypha_node::safe::topic_matches_pattern;
pub use publisher::RawPublisher;

use crate::ffi;
use crate::loan::{RawSubscriber, StreamSubscribeError, subscribe_on, subscribe_stream_on};
use crate::options::{PublisherOptions, SubscriberOptions};
use crate::status::named_error;

/// One process registered on the bus.
#[derive(Debug, Clone)]
pub struct NodeInfo {
    /// Node registration name.
    pub name: String,
    /// Executable name, empty when the registry carries none.
    pub executable: String,
    /// Process ID.
    pub pid: i32,
    /// Whether the process is currently alive.
    pub is_alive: bool,
}

/// A stream currently open on the hypha bus: one topic and one schema. A topic of two
/// schemas is two of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicInfo {
    /// Topic name.
    pub name: String,
    /// The schema hash of the stream's frames, as [`crate::SampleIdentity::schema_hash`]; 0 for
    /// the stream of no schema.
    pub schema_hash: u64,
    /// At least one publisher exists outside the caller.
    pub published: bool,
    /// How many publishers exist outside the caller.
    pub publishers: usize,
    /// At least one subscriber exists outside the caller.
    pub subscribed: bool,
    /// How many subscribers exist outside the caller.
    pub subscribers: usize,
    /// The node of each publisher outside the caller, sorted; empty for a node the registry
    /// no longer names.
    pub publisher_nodes: Vec<String>,
    /// The node of each subscriber outside the caller, sorted.
    pub subscriber_nodes: Vec<String>,
    /// The subscribers outside the caller that a publisher of the stream has not admitted
    /// yet: each waits for the shared memory its queue needs.
    pub waiting_subscribers: usize,
}

/// The largest `~/state` report, in serialized bytes, as the C++ SDK bounds it.
const STATE_PAYLOAD_BOUND: usize = 65_536;

/// The publisher of a node's own report on `~/state` (`hypha_msgs/NodeState`): its state, its
/// checks and the log engine's losses. An application publishes it about once a second.
pub struct StateReport {
    publisher: RawPublisher,
    buffer: Vec<u8>,
}

impl StateReport {
    /// Publish the state of `node` now. False when the report is above its bound or the
    /// transport refuses it.
    #[must_use]
    pub fn publish(&mut self, node: &BusNode) -> bool {
        use crate::message::EncodeInto;
        // The report tick logs what changed of the state and the checks.
        ffi::node_checks_tick(&node.node);
        let state = ffi::node_state(&node.node);
        self.buffer.resize(state.encoded_len(), 0);
        state.encode_into(&mut self.buffer).is_ok() && self.publisher.publish(&self.buffer)
    }
}

/// `nanos` of the framework clock as a ROS time, or `None` outside its range.
fn ros_stamp(nanos: i64) -> Option<crate::RosTime> {
    const SECOND: u64 = 1_000_000_000;
    let nanos = u64::try_from(nanos).ok()?;
    let secs = u32::try_from(nanos.checked_div(SECOND)?).ok()?;
    let nsecs = u32::try_from(nanos.checked_rem(SECOND)?).ok()?;
    Some(crate::RosTime::new(secs, nsecs))
}

/// The largest diagnostics array, in bytes.
const DIAGNOSTICS_PAYLOAD_BOUND: usize = 262_144;

/// The publisher of a node's diagnostics on `~/diagnostics`
/// (`diagnostic_msgs/DiagnosticArray`). The detail is for a person or a recorder, so a
/// node builds and sends an array only while [`DiagnosticsReport::wanted`] holds.
pub struct DiagnosticsReport {
    publisher: RawPublisher,
    buffer: Vec<u8>,
    sequence: u32,
}

impl DiagnosticsReport {
    /// Whether a subscriber would receive an array now. True when the transport cannot
    /// tell.
    #[must_use]
    pub fn wanted(&self) -> bool {
        self.publisher.subscriber_count() != Some(0)
    }

    /// Publish `status` as one array, stamped with the framework clock. False when the
    /// array is above its bound of 256 KiB, the clock is outside the range of a ROS time, or
    /// the transport refuses it.
    #[must_use]
    pub fn publish(&mut self, status: Vec<crate::msgs::diagnostic_msgs::DiagnosticStatus>) -> bool {
        use crate::message::EncodeInto;
        use crate::msgs::diagnostic_msgs::DiagnosticArray;
        use crate::msgs::std_msgs::Header;
        // A clock outside the range of a ROS time stamps nothing: the array is not sent.
        let Some(stamp) = ros_stamp(crate::clock::now_nanos()) else {
            return false;
        };
        let header = Header { seq: self.sequence, stamp, frame_id: String::new() };
        let array = DiagnosticArray { header, status };
        self.buffer.resize(array.encoded_len(), 0);
        let sent =
            array.encode_into(&mut self.buffer).is_ok() && self.publisher.publish(&self.buffer);
        if sent {
            self.sequence = self.sequence.wrapping_add(1);
        }
        sent
    }
}

/// A session on the bus: the handle every endpoint is made from.
pub struct BusNode {
    pub(crate) node: Arc<ffi::HyphaNode>,
}

impl BusNode {
    /// Joins the bus under `name`.
    ///
    /// A CLI tool joins under `_hyphacli_<tool>`: any number of its processes can run
    /// at once, and it has no `~/` names.
    /// # Errors
    /// Returns a message when the library refuses the session.
    pub fn new(name: &str) -> Result<Self, String> {
        // A tool follows /clock, and `hypha play` reads the replay progress.
        ffi::node_create(hypha_replay::source(), name, None, None)
            .map(|node| Self { node })
            .map_err(|error| named_error(format!("cannot join the bus as '{name}'"), error))
    }

    /// The node name: the name given to [`BusNode::new`].
    ///
    /// # Errors
    /// Returns a message when the library refuses the read.
    pub fn name(&self) -> Result<String, String> {
        Ok(ffi::node_name(&self.node).to_owned())
    }

    /// Subscribes to `topic`.
    ///
    /// It names no schema, so it reads every stream of the topic, one per schema, that exists
    /// when it is created, and joins no later one ([`crate::StreamFollower`] does, also for
    /// the topics that match a pattern). It is refused (`NotAvailable`) when nobody has opened
    /// the topic yet. A `depth` of zero keeps the default queue, [`crate::DEFAULT_QUEUE`]
    /// samples; a depth above [`crate::MAX_QUEUE`] is refused.
    ///
    /// The subscriber reads a publisher's frames from its admission on: frames sent before
    /// do not reach it and are not counted as loss. The admission is at once, unless the
    /// publisher's reservation is refused. To receive the first frames, wait until
    /// `state().read().transport.waiting_publishers` is 0 before the publisher starts (`docs/architecture/shm-transport.md` §6.5). Every
    /// other subscribe call of a `BusNode` follows the same rule.
    /// # Errors
    /// Returns a message when the library refuses the subscription.
    pub fn subscribe_raw(&self, topic: &str, depth: usize) -> Result<RawSubscriber, String> {
        self.subscribe_raw_with_options(topic, SubscriberOptions::default().keeping(depth))
    }

    /// Subscribes with explicit options (the queue depth), as
    /// [`BusNode::subscribe_raw`] does.
    ///
    /// # Errors
    /// Returns a message when the library refuses the subscription.
    pub fn subscribe_raw_with_options(
        &self,
        topic: &str,
        options: SubscriberOptions,
    ) -> Result<RawSubscriber, String> {
        subscribe_on(&self.node, topic, "", "", options)
    }

    /// Subscribes to the stream of `md5` on the topic: messages of `data_type` with that
    /// MD5, and no frame of another schema of the topic. A stream that no publisher has
    /// opened is `NotAvailable`, except on a framework topic.
    ///
    /// # Errors
    /// Returns a message when the library refuses the subscription.
    pub fn subscribe_raw_with_schema(
        &self,
        topic: &str,
        data_type: &str,
        md5: &str,
        options: SubscriberOptions,
    ) -> Result<RawSubscriber, String> {
        subscribe_on(&self.node, topic, data_type, md5, options)
    }

    /// Subscribes to the one stream of `schema_hash` on `topic`, which the caller
    /// knows from [`BusNode::list_topics`]: no MD5 is needed, so a stream whose publisher gave
    /// no definition is read too. A stream that does not exist is `NotAvailable`.
    ///
    /// # Errors
    /// [`StreamSubscribeError::SlotsTaken`] when the stream holds the subscribers a topic
    /// admits, and a message when the library refuses the subscription otherwise.
    pub fn subscribe_raw_stream(
        &self,
        topic: &str,
        schema_hash: u64,
        options: SubscriberOptions,
    ) -> Result<RawSubscriber, StreamSubscribeError> {
        subscribe_stream_on(&self.node, topic, schema_hash, options)
    }

    /// Watches the graph: whether an endpoint of the domain came or went. See [`GraphWatch`].
    ///
    /// # Errors
    /// Returns a message when the notification service cannot be opened.
    pub fn graph_watch(&self) -> Result<GraphWatch, String> {
        open_graph_watch(&self.node)
    }

    /// Publishes `topic` under an explicit type identity.
    ///
    /// # Errors
    /// Returns a message when the library refuses the publication.
    pub fn publish_raw(
        &self,
        topic: &str,
        data_type: &str,
        md5: &str,
        definition: &str,
    ) -> Result<RawPublisher, String> {
        self.publish_raw_configured(topic, data_type, md5, definition, PublisherOptions::default())
    }

    /// Publishes with explicit options (latch, payload limit, loans).
    ///
    /// # Errors
    /// Returns a message when the library refuses the publication.
    pub fn publish_raw_configured(
        &self,
        topic: &str,
        data_type: &str,
        md5: &str,
        definition: &str,
        options: PublisherOptions,
    ) -> Result<RawPublisher, String> {
        let payload = options
            .checked_max_payload()
            .map_err(|cause| format!("cannot publish '{topic}': {cause}"))?;
        let settings = ffi::PublisherSettings {
            latch: options.latch,
            ..ffi::PublisherSettings::bounded_by(payload)
        };
        ffi::publish(&self.node, topic, data_type, md5, definition, settings)
            .map(|publisher| RawPublisher { publisher })
            .map_err(|error| named_error(format!("publish failed for '{topic}'"), error))
    }

    /// Set the state of this node, which has no cycle, to `level` for `reason`, at most 256
    /// bytes. It holds until the next call; until the first the node is `WAITING`.
    ///
    /// # Errors
    /// Returns a message when the node has a cycle, whose step returns the state.
    pub fn set_state(&self, level: StateLevel, reason: &str) -> Result<(), String> {
        ffi::node_set_state(&self.node, level, reason)
            .map_err(|error| named_error("cannot set the state", error))
    }

    /// Declare one check of this node (#819): a named fact its application sets, judged by
    /// `freshness`. `cycle` names the cycle an [`Freshness::EveryStep`] check counts; empty for
    /// another rule. No check changes the state of the node ([`Self::set_state`]).
    ///
    /// # Errors
    /// Returns a message for a bad name (1 to 128 bytes of `[a-z0-9_/]`), a description over
    /// 128 bytes, a rule that does not fit, a name declared before, or a 65th check.
    pub fn declare_check(
        &self,
        name: &str,
        description: &str,
        freshness: Freshness,
        cycle: &str,
    ) -> Result<CheckId, String> {
        let declaration = ffi::CheckDeclaration {
            name: name.to_owned(),
            description: description.to_owned(),
            freshness,
            cycle: cycle.to_owned(),
        };
        ffi::node_check_declare(&self.node, declaration)
            .map_err(|error| named_error(format!("cannot declare the check '{name}'"), error))
    }

    /// Set the declared check `id` to `level` with `message`, at most 256 bytes.
    ///
    /// # Errors
    /// Returns a message for an id this node did not return.
    pub fn set_check(&self, id: CheckId, level: SetLevel, message: &str) -> Result<(), String> {
        ffi::node_check_set(&self.node, id, level, message)
            .map_err(|error| named_error("cannot set the check", error))
    }

    /// Open the node's own report on `~/state`. A CLI tool node has none.
    ///
    /// # Errors
    /// Returns a message when the library refuses the publication.
    pub fn state_report(&self) -> Result<StateReport, String> {
        use crate::msgs::hypha_msgs::NodeState;
        let definition = ffi::node_state_definition()
            .map_err(|error| named_error("cannot publish '~/state'", error))?;
        let options = PublisherOptions::default().bounded(STATE_PAYLOAD_BOUND);
        self.publish_raw_configured(
            "~/state",
            NodeState::TYPE_NAME,
            NodeState::SCHEMA_HASH,
            &definition,
            options,
        )
        .map(|publisher| StateReport { publisher, buffer: Vec::new() })
    }

    /// The publisher of this node's diagnostics on `~/diagnostics`.
    ///
    /// # Errors
    /// Returns a message when the library refuses the publication.
    pub fn diagnostics_report(&self) -> Result<DiagnosticsReport, String> {
        use crate::msgs::diagnostic_msgs::DiagnosticArray;
        let definition = ffi::diagnostics_definition()
            .map_err(|error| named_error("cannot publish '~/diagnostics'", error))?;
        let options = PublisherOptions::default().bounded(DIAGNOSTICS_PAYLOAD_BOUND);
        self.publish_raw_configured(
            "~/diagnostics",
            DiagnosticArray::TYPE_NAME,
            DiagnosticArray::SCHEMA_HASH,
            &definition,
            options,
        )
        .map(|publisher| DiagnosticsReport { publisher, buffer: Vec::new(), sequence: 0 })
    }

    /// Whether this session has not been asked to stop.
    ///
    /// SIGINT or SIGTERM asks every session of the process to stop instead of ending
    /// the process; a second signal ends it. A loop checks this after each wait.
    #[must_use]
    pub fn ok(&self) -> bool {
        ffi::node_ok(&self.node)
    }

    /// Every process the bus registry currently knows about, alive or dead.
    ///
    /// # Errors
    /// Returns an error when the backend cannot inspect the node registry.
    pub fn list_nodes(&self) -> Result<Vec<NodeInfo>, String> {
        list_nodes()
    }

    /// Lists the streams currently open on the bus: a topic of two schemas is two entries.
    ///
    /// The result does not include the caller's own ports.
    ///
    /// # Errors
    /// Returns an error when the backend cannot inspect the service registry.
    pub fn list_topics(&self) -> Result<Vec<TopicInfo>, String> {
        list_topic_ports(&self.node)
    }
}

impl Drop for BusNode {
    fn drop(&mut self) {
        ffi::node_shutdown(&self.node);
        ffi::node_destroy(&self.node);
    }
}
