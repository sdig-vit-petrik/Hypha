//! High-level Foxglove bridge: bus sample -> channel/schema tracking,
//! `/tf_static`-style latching, the clients' time, and per-topic rate limiting.

use super::protocol::ConnectionGraph;
use super::server::{FoxgloveServer, PublishTime, ServerOptions, epoch_nanos_now};
use crate::{CLOCK_TOPIC, lock};
use hypha_sdk::SchemaIdentityCache;
use hypha_sdk::{BusNode, ResolvedSchema, SampleIdentity, TopicInfo};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Shortest wall time between two time frames sent to the clients.
const TIME_BROADCAST_INTERVAL_NS: u64 = 20_000_000;

/// ROS's own hardcoded convention: unlike `/tf`, more than one independent publisher
/// shares this one topic, each contributing only the pairs it owns.
const TF_STATIC_TOPIC: &str = "/tf_static";

/// Configuration for `FoxgloveBridge`.
#[derive(Default)]
pub struct BridgeConfig {
    /// Topic patterns to serve (empty = every topic).
    pub topics: Vec<String>,
    /// Rate limit per topic in Hz (0 = unlimited).
    pub max_rate_hz: f64,
    /// WebSocket server options.
    pub server_options: ServerOptions,
}

impl BridgeConfig {
    /// The patterns to subscribe to on the bus. While a client is connected (`serving`): every
    /// topic, or the served patterns and `/clock`, which drives the clients' time. While none
    /// is: `/tf_static` alone, when it is served, so the bridge costs the bus next to nothing
    /// and a client that connects later still gets every broadcaster's transforms.
    #[must_use]
    pub fn subscription_patterns(&self, serving: bool) -> Vec<String> {
        if !serving {
            let served = self.topics.is_empty()
                || self
                    .topics
                    .iter()
                    .any(|pattern| hypha_sdk::topic_matches_pattern(pattern, TF_STATIC_TOPIC));
            return if served { vec![TF_STATIC_TOPIC.to_string()] } else { Vec::new() };
        }
        if self.topics.is_empty() {
            return vec!["**".to_string()];
        }
        let mut patterns = self.topics.clone();
        patterns.push(CLOCK_TOPIC.to_string());
        patterns
    }
}

/// A time frame to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TimeFrame {
    time_ns: u64,
    /// It is below the last one sent. A client takes that as a seek and clears what it shows.
    went_back: bool,
}

/// The time the clients follow: `/clock` from its first sample on, the host's wall time before.
/// No silence of `/clock` and no loss of its publisher brings the wall time back: a replay that
/// pauses, starts again or ends keeps its time.
#[derive(Default)]
struct ClientTime {
    /// A process publishes `/clock`, so its first sample is awaited.
    clock_published: bool,
    /// A `/clock` sample came.
    simulated: bool,
    /// The last frame sent, and the wall time at which it was.
    last: Option<(u64, u64)>,
}

impl ClientTime {
    /// The frame for a `/clock` sample that came at `wall_ns`.
    fn on_clock(&mut self, clock_ns: u64, wall_ns: u64) -> Option<TimeFrame> {
        let first = !std::mem::replace(&mut self.simulated, true);
        self.frame(clock_ns, wall_ns, first)
    }

    /// The frame of the host's wall time, while the bus has no `/clock`.
    fn on_host(&mut self, wall_ns: u64) -> Option<TimeFrame> {
        if self.simulated || self.clock_published {
            return None;
        }
        self.frame(wall_ns, wall_ns, false)
    }

    /// `time_ns` as a frame, unless the last one went out less than
    /// [`TIME_BROADCAST_INTERVAL_NS`] ago. A step back and a `forced` frame do not wait.
    fn frame(&mut self, time_ns: u64, wall_ns: u64, forced: bool) -> Option<TimeFrame> {
        let went_back = self.last.is_some_and(|(sent_ns, _)| time_ns < sent_ns);
        let due = self.last.is_none_or(|(_, at_ns)| {
            wall_ns < at_ns || wall_ns.saturating_sub(at_ns) >= TIME_BROADCAST_INTERVAL_NS
        });
        if !(due || went_back || forced) {
            return None;
        }
        self.last = Some((time_ns, wall_ns));
        Some(TimeFrame { time_ns, went_back })
    }
}

struct PendingSample {
    schema_hash: u64,
    timestamp_ns: u64,
    payload: Arc<[u8]>,
}

/// The channel of a topic. A Foxglove channel is one topic of one schema, so it carries the
/// first stream that sends on the name, for as long as that stream has a publisher. A node that
/// comes back with another definition of its message gets a new channel.
struct TopicChannel {
    id: u32,
    /// The schema hash of its stream.
    stream: u64,
    /// A sample of the stream came. Until then the channel only stands for a listed stream, and
    /// gives way to another one that sends first.
    carried: bool,
}

#[derive(Default)]
struct BridgeState {
    channel_by_topic: HashMap<String, TopicChannel>,
    /// The streams of each topic that have a publisher, by schema hash, as last listed.
    published: HashMap<String, Vec<u64>>,
    /// The one most recent sample of a topic that has no channel to go out on: its schema has not
    /// resolved yet, or the channel carries another stream.
    pending_by_topic: HashMap<String, PendingSample>,
    last_sent_times: HashMap<String, u64>,
    unresolved_reported: HashSet<String>,
    client_time: ClientTime,
}

impl BridgeState {
    fn is_published(&self, topic: &str, schema_hash: u64) -> bool {
        self.published.get(topic).is_some_and(|streams| streams.contains(&schema_hash))
    }

    /// Whether a listed stream takes the channel of its topic: there is none, its stream has no
    /// publisher left, or it carried nothing and a sample of the listed stream waits.
    fn takes_channel(&self, topic: &str, schema_hash: u64) -> bool {
        self.channel_by_topic.get(topic).is_none_or(|channel| {
            let waits = || {
                let pending = self.pending_by_topic.get(topic);
                pending.is_some_and(|pending| pending.schema_hash == schema_hash)
            };
            channel.stream != schema_hash
                && (!self.is_published(topic, channel.stream) || (!channel.carried && waits()))
        })
    }
}

/// Bridges hypha bus samples to a `FoxgloveServer`.
pub struct FoxgloveBridge {
    config: BridgeConfig,
    server: FoxgloveServer,
    state: Mutex<BridgeState>,
    /// A frame carries only a schema hash, so the complete type identity comes
    /// from the retained schema service.
    identities: SchemaIdentityCache,
}

impl FoxgloveBridge {
    /// Binds the WebSocket server described by `config.server_options`.
    ///
    /// # Errors
    /// Returns an error if the WebSocket server binding fails.
    pub fn start(config: BridgeConfig) -> std::io::Result<Self> {
        let server = FoxgloveServer::bind(config.server_options.clone())?;
        Ok(Self {
            config,
            server,
            state: Mutex::new(BridgeState::default()),
            identities: SchemaIdentityCache::new(),
        })
    }

    /// Topic patterns to subscribe to on the bus; see [`BridgeConfig::subscription_patterns`].
    #[must_use]
    pub fn subscription_patterns(&self, serving: bool) -> Vec<String> {
        self.config.subscription_patterns(serving)
    }

    /// Forgets the time state of the live streams when the last client left and the bridge
    /// stops reading them: the clients' time and the rate limits. The channels and their latched
    /// samples stay for the next client.
    pub fn go_idle(&self) {
        let mut state = self.lock_state();
        state.client_time.simulated = false;
        state.client_time.last = None;
        state.last_sent_times.clear();
    }

    /// TCP port the WebSocket server is actually listening on.
    #[must_use]
    pub fn local_port(&self) -> u16 {
        self.server.local_port()
    }

    /// Number of currently connected Foxglove clients.
    #[must_use]
    pub fn client_count(&self) -> usize {
        self.server.client_count()
    }

    /// Number of channels currently published.
    #[must_use]
    pub fn channel_count(&self) -> usize {
        self.server.channel_count()
    }

    fn is_topic_allowed(&self, topic: &str) -> bool {
        self.config.topics.is_empty()
            || self
                .config
                .topics
                .iter()
                .any(|pattern| hypha_sdk::topic_matches_pattern(pattern, topic))
    }

    /// Reports a schema failure once per topic.
    fn warn_unresolved(&self, topic: &str, cause: &str) {
        let mut state = lock(&self.state);
        let should_report = state.unresolved_reported.insert(topic.to_owned());
        drop(state);
        if should_report {
            eprintln!("hypha foxglove: cannot serve '{topic}': {cause}");
        }
    }

    /// Sends the host's wall time to the clients while the bus has no `/clock`. A client that is
    /// promised time frames and gets none stands at time zero (#975).
    pub fn send_host_time(&self) {
        let frame = self.lock_state().client_time.on_host(epoch_nanos_now());
        self.send_time(frame);
    }

    /// Parses a `rosgraph_msgs/Clock` sample (two little-endian u32s: sec,
    /// nsec) and sends it as the clients' time.
    fn handle_clock_sample(&self, topic: &str, bytes: &[u8]) {
        if topic != CLOCK_TOPIC {
            return;
        }
        let Some(clock_ns) =
            hypha_sdk::RosTime::decode_clock(bytes).map(hypha_sdk::RosTime::as_nanos)
        else {
            return;
        };

        self.server.set_publish_time(PublishTime::Clock(clock_ns));
        let frame = self.lock_state().client_time.on_clock(clock_ns, epoch_nanos_now());
        self.send_time(frame);
    }

    /// Sends a time frame. After one that went back, the latched topics (chiefly `/tf_static`)
    /// go out again: the client cleared them, so they must reach it after the jump, not before.
    /// The rate limits start afresh, so a new playback pass is not throttled by the last one.
    fn send_time(&self, frame: Option<TimeFrame>) {
        let Some(TimeFrame { time_ns, went_back }) = frame else {
            return;
        };
        if !went_back {
            self.server.broadcast_time(time_ns);
            return;
        }
        println!("The clients' time goes back -- replaying latched topics (/tf_static)");
        self.server.broadcast_time_jump(time_ns);
        self.lock_state().last_sent_times.clear();
        self.server.replay_all_latched();
    }

    /// `true` if `topic` should be dropped to respect a configured
    /// `--max-rate` limit.
    fn should_rate_limit(&self, topic: &str) -> bool {
        let max_rate = self.config.max_rate_hz;
        if max_rate <= 0.0 {
            return false;
        }
        let now_ns = epoch_nanos_now();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a positive rate gives a whole, non-negative interval in nanoseconds"
        )]
        #[expect(
            clippy::cast_sign_loss,
            reason = "a positive rate gives a whole, non-negative interval in nanoseconds"
        )]
        let min_interval_ns = (1e9 / max_rate).floor() as u64;

        let mut state = lock(&self.state);
        let Some(last) = state.last_sent_times.get_mut(topic) else {
            state.last_sent_times.insert(topic.to_string(), now_ns);
            return false;
        };
        if now_ns >= *last && now_ns.saturating_sub(*last) < min_interval_ns {
            return true;
        }
        *last = now_ns;
        false
    }

    /// Returns the channel id for `topic`, creating and publishing a new
    /// channel if this is the first sample seen for it. Returns `None` when the
    /// topic's schema has not resolved yet, or its channel carries another stream: the
    /// sample is buffered instead, and goes out once its stream has the channel.
    fn get_or_create_channel(
        &self,
        bus: &BusNode,
        topic: &str,
        schema_hash: u64,
        timestamp_ns: u64,
        payload: &Arc<[u8]>,
    ) -> Option<u32> {
        let pending = || PendingSample { schema_hash, timestamp_ns, payload: Arc::clone(payload) };
        let mut state = self.lock_state();
        // A sample may still be queued when its publisher is gone: it takes no channel back.
        let published = state.is_published(topic, schema_hash);
        if let Some(channel) = state.channel_by_topic.get_mut(topic) {
            if channel.stream == schema_hash {
                channel.carried = true;
                return Some(channel.id);
            }
            if channel.carried || !published {
                state.pending_by_topic.insert(topic.to_owned(), pending());
                drop(state);
                if published {
                    self.warn_unresolved(
                        topic,
                        &format!(
                            "its channel carries another stream, which is still published; the samples of the stream of schema {schema_hash:016x} are not served until that one is gone"
                        ),
                    );
                }
                return None;
            }
        }
        // A report takes this lock itself.
        drop(state);

        let identity =
            match self.identities.resolve(bus, topic, schema_hash, std::time::Instant::now()) {
                Ok(identity) => identity,
                Err(cause) => {
                    self.warn_unresolved(topic, &format!("schema lookup failed: {cause}"));
                    None
                }
            };
        let Some(identity) = identity else {
            self.lock_state().pending_by_topic.insert(topic.to_owned(), pending());
            return None;
        };

        Some(self.open_channel(topic, schema_hash, &identity, true))
    }

    /// Publishes the channel of `topic` for the stream of `schema_hash`, in the place of the one
    /// there is, and serves the sample of the stream that waited for it. `carried` tells whether
    /// a sample of the stream came.
    fn open_channel(
        &self,
        topic: &str,
        schema_hash: u64,
        identity: &ResolvedSchema,
        carried: bool,
    ) -> u32 {
        let (replaced, pending) = {
            let mut state = self.lock_state();
            // A conflict on the new channel is told again.
            state.unresolved_reported.remove(topic);
            let waits = |pending: &mut PendingSample| pending.schema_hash == schema_hash;
            let pending = state.pending_by_topic.get_mut(topic).is_some_and(waits);
            let pending = pending.then(|| state.pending_by_topic.remove(topic)).flatten();
            (state.channel_by_topic.remove(topic), pending)
        };
        if let Some(replaced) = replaced {
            self.server.remove_channel(replaced.id);
        }
        let id = self.server.add_channel(topic, &identity.data_type, &identity.definition);
        let channel =
            TopicChannel { id, stream: schema_hash, carried: carried || pending.is_some() };
        self.lock_state().channel_by_topic.insert(topic.to_owned(), channel);
        if let Some(pending) = pending {
            self.serve(topic, id, pending.timestamp_ns, pending.payload);
        }
        id
    }

    /// Publishes a channel for each published stream of `listing` that takes the one of its
    /// topic, so a client sees a topic that has sent nothing yet, and one whose definition
    /// changed. A schema that does not resolve is tried again with the next listing.
    fn open_listed_channels(&self, bus: &BusNode, listing: &[TopicInfo]) {
        let mut published: HashMap<String, Vec<u64>> = HashMap::new();
        for stream in listing.iter().filter(|stream| stream.published) {
            published.entry(stream.name.clone()).or_default().push(stream.schema_hash);
        }
        self.lock_state().published = published;
        for stream in listing {
            let opens = stream.published
                && stream.schema_hash != 0
                && self.is_topic_allowed(&stream.name)
                && self.lock_state().takes_channel(&stream.name, stream.schema_hash);
            if !opens {
                continue;
            }
            match bus.resolve_schema_hash_now(&stream.name, stream.schema_hash) {
                Ok(Some(identity)) => {
                    self.open_channel(&stream.name, stream.schema_hash, &identity, false);
                }
                Ok(None) => {}
                Err(cause) => {
                    self.warn_unresolved(&stream.name, &format!("schema lookup failed: {cause}"));
                }
            }
        }
    }

    /// Keeps a sample for later clients, then sends it to the subscribed ones. In this order a
    /// client that subscribes in between gets it, twice at worst, and no older one after it.
    fn serve(&self, topic: &str, channel_id: u32, timestamp_ns: u64, payload: Arc<[u8]>) {
        self.latch(topic, channel_id, timestamp_ns, Arc::clone(&payload));
        self.server.broadcast_sample(channel_id, timestamp_ns, &payload);
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, BridgeState> {
        lock(&self.state)
    }

    fn latch(&self, topic: &str, channel_id: u32, timestamp_ns: u64, payload: Arc<[u8]>) {
        if topic == TF_STATIC_TOPIC {
            self.server.latch_tf_static(channel_id, timestamp_ns, payload);
        } else {
            self.server.latch_replace(channel_id, timestamp_ns, payload);
        }
    }

    /// Processes one bus sample end to end. The payload is copied once, into the buffer that
    /// the latch and every client frame share.
    ///
    /// A frame without a valid source timestamp is refused rather than displayed under a
    /// substituted wall-clock time.
    pub fn on_bus_sample(&self, bus: &BusNode, sample: &SampleIdentity<'_>, bytes: &[u8]) {
        self.handle_clock_sample(sample.topic, bytes);

        if !self.is_topic_allowed(sample.topic) {
            return;
        }
        if self.should_rate_limit(sample.topic) {
            return;
        }
        if sample.transport_sent_nanos == 0 {
            self.warn_unresolved(sample.topic, "frame carries no valid source timestamp");
            return;
        }
        let timestamp_ns = sample.transport_sent_nanos;
        let payload: Arc<[u8]> = Arc::from(bytes);

        let Some(channel_id) = self.get_or_create_channel(
            bus,
            sample.topic,
            sample.schema_hash,
            timestamp_ns,
            &payload,
        ) else {
            return;
        };

        self.serve(sample.topic, channel_id, timestamp_ns, payload);
    }

    /// Takes a bus listing: publishes a channel for each topic that has none or whose stream was
    /// replaced, and sets the connection graph. A client subscribed to the graph is sent what changed, and nothing when
    /// nothing did. The listing also tells whether a process publishes `/clock`.
    pub fn set_listing(&self, bus: &BusNode, listing: &[TopicInfo]) {
        self.open_listed_channels(bus, listing);
        let clock_published =
            listing.iter().any(|stream| stream.published && stream.name == CLOCK_TOPIC);
        let mut state = self.lock_state();
        state.client_time.clock_published = clock_published;
        if !state.client_time.simulated {
            let time = if clock_published { PublishTime::Awaited } else { PublishTime::Host };
            self.server.set_publish_time(time);
        }
        drop(state);
        self.server.set_connection_graph(connection_graph(listing));
    }

    /// Stops the WebSocket server and disconnects all clients.
    pub fn stop(&mut self) {
        self.server.stop();
    }
}

/// The connection graph of a bus listing: each topic with the nodes on its ends, the streams of
/// one topic merged. CLI tool nodes and ports of a node the registry no longer names are left
/// out, as `hypha top` leaves them out; the listing already leaves out the bridge's own ports.
#[must_use]
pub fn connection_graph(listing: &[TopicInfo]) -> ConnectionGraph {
    let shown = |node: &&String| !node.is_empty() && !hypha_sdk::is_cli_node_name(node);
    let mut graph = ConnectionGraph::new();
    for stream in listing {
        let ends = graph.entry(stream.name.clone()).or_default();
        ends.publishers.extend(stream.publisher_nodes.iter().filter(shown).cloned());
        ends.subscribers.extend(stream.subscriber_nodes.iter().filter(shown).cloned());
    }
    graph.retain(|_, ends| {
        for nodes in [&mut ends.publishers, &mut ends.subscribers] {
            nodes.sort_unstable();
            nodes.dedup();
        }
        !ends.publishers.is_empty() || !ends.subscribers.is_empty()
    });
    graph
}

#[cfg(test)]
mod tests {
    use super::*;
    use tungstenite::Message;

    const MS: u64 = 1_000_000;
    /// The wall time of the cases, and a recording of three years before it.
    const WALL: u64 = 1_790_000_000_000 * MS;
    const RECORDED: u64 = 1_700_000_000_000 * MS;

    #[derive(Debug, Clone, Copy)]
    enum Event {
        /// A listing came, with or without a `/clock` publisher.
        Listed(bool),
        Clock(u64),
        /// The loop's turn to send the host's time.
        Host,
    }
    use Event::{Clock, Host, Listed};

    /// Each case: its events with their wall time in ms, and the frame that each one sends, as
    /// its time and whether it went back.
    #[test]
    fn a_client_follows_the_wall_time_until_a_clock_sample_comes() {
        type Step = (u64, Event, Option<(u64, bool)>);
        let cases: [(&str, &[Step]); 8] = [
            (
                "live: the wall time, at most every 20 ms",
                &[
                    (0, Host, Some((WALL, false))),
                    (19, Host, None),
                    (20, Host, Some((WALL + 20 * MS, false))),
                ],
            ),
            (
                "a client joins a replay: no wall time before the first sample",
                &[
                    (0, Listed(true), None),
                    (0, Host, None),
                    (500, Host, None),
                    (501, Clock(RECORDED), Some((RECORDED, false))),
                ],
            ),
            (
                "a paused replay keeps its time, however long, and after its publisher left",
                &[
                    (0, Clock(RECORDED), Some((RECORDED, false))),
                    (3_600_000, Host, None),
                    (3_600_001, Listed(false), None),
                    (7_200_000, Host, None),
                ],
            ),
            (
                "a replay starts under a live view: the jump goes out at once",
                &[
                    (0, Host, Some((WALL, false))),
                    (1, Clock(RECORDED), Some((RECORDED, true))),
                    (2, Clock(RECORDED + MS), None),
                    (21, Clock(RECORDED + 20 * MS), Some((RECORDED + 20 * MS, false))),
                ],
            ),
            (
                "the first sample goes out at once when it lies ahead too",
                &[
                    (0, Host, Some((WALL, false))),
                    (1, Clock(WALL + 5_000 * MS), Some((WALL + 5_000 * MS, false))),
                ],
            ),
            (
                "a loop, also one of less than a second",
                &[
                    (0, Clock(RECORDED + 300 * MS), Some((RECORDED + 300 * MS, false))),
                    (1, Clock(RECORDED), Some((RECORDED, true))),
                    (2, Clock(RECORDED), None),
                ],
            ),
            (
                "a simulator that starts at zero has started",
                &[(0, Clock(0), Some((0, false))), (100, Host, None)],
            ),
            (
                "the wall clock steps back",
                &[(5_000, Host, Some((WALL + 5_000 * MS, false))), (0, Host, Some((WALL, true)))],
            ),
        ];
        for (name, steps) in cases {
            let mut time = ClientTime::default();
            for (index, &(at_ms, event, expected)) in steps.iter().enumerate() {
                let wall_ns = WALL + at_ms * MS;
                let sent = match event {
                    Listed(published) => {
                        time.clock_published = published;
                        None
                    }
                    Clock(clock_ns) => time.on_clock(clock_ns, wall_ns),
                    Host => time.on_host(wall_ns),
                };
                let expected =
                    expected.map(|(time_ns, went_back)| TimeFrame { time_ns, went_back });
                assert_eq!(sent, expected, "{name}: step {index}, {event:?}");
            }
        }
    }

    /// A client of a bus with no `/clock` gets the wall time. A replay that starts then sends
    /// its jump before the latched topics, which the client clears on a jump.
    #[test]
    fn a_replay_under_a_live_view_sends_its_jump_before_the_latched_topics() {
        let server_options = ServerOptions {
            address: "127.0.0.1".to_owned(),
            port: 0,
            max_frame_age: std::time::Duration::from_secs(60),
            publish_on: None,
        };
        let bridge =
            FoxgloveBridge::start(BridgeConfig { server_options, ..BridgeConfig::default() })
                .expect("a bridge on a free port");
        let channel = bridge.server.add_channel("/map", "std_msgs/Bool", "bool data\n");
        bridge.server.latch_replace(channel, 1, Arc::from([7_u8].as_slice()));
        let url = format!("ws://127.0.0.1:{}", bridge.local_port());
        let (mut client, _) = tungstenite::connect(url).expect("a client");
        // The next binary frame: its opcode, and the time of a time frame.
        let mut next = move |request: Option<String>| {
            if let Some(text) = request {
                client.send(Message::Text(text)).expect("a request");
            }
            loop {
                if let Message::Binary(frame) = client.read().expect("a frame") {
                    let time = (frame[0] == 2)
                        .then(|| u64::from_le_bytes(frame[1..9].try_into().expect("8 bytes")));
                    return (frame[0], time);
                }
            }
        };
        let subscribe =
            format!(r#"{{"op":"subscribe","subscriptions":[{{"id":1,"channelId":{channel}}}]}}"#);
        assert_eq!(next(Some(subscribe)), (1, None), "the latched value at the subscription");

        let before = epoch_nanos_now();
        bridge.send_host_time();
        let (_, time) = next(None);
        assert!(time.is_some_and(|time| time >= before), "the wall time, got {time:?}");

        let clock = |secs: u32| [secs.to_le_bytes(), 0_u32.to_le_bytes()].concat();
        for secs in [1_700_000_000, 1_699_999_999] {
            bridge.handle_clock_sample(CLOCK_TOPIC, &clock(secs));
            bridge.send_host_time();
            let time_ns = u64::from(secs) * 1_000 * MS;
            assert_eq!(next(None), (2, Some(time_ns)), "the jump first, and no wall time");
            assert_eq!(next(None), (1, None), "then the latched value");
        }
    }
}
