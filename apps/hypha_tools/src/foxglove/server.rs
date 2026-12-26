//! Blocking multi-client WebSocket server speaking `foxglove.websocket.v1`.

use super::protocol::{
    Channel, ClientChannel, ConnectionGraph, FOXGLOVE_SUBPROTOCOL, create_binary_message,
    create_time_message, parse_client_data, parse_client_message, serialize_advertise,
    serialize_connection_graph_update, serialize_error_status, serialize_server_info,
    serialize_unadvertise,
};
use crate::lock;
use crate::msg_library::{Resolved, type_in_paths, types_on_topic};
use hypha_sdk::{BusNode, PublisherOptions, RawPublisher};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{Callback, ErrorResponse, Request, Response};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket, accept_hdr_with_config};

mod queue;
pub(super) use self::queue::epoch_nanos_now;
use self::queue::{ClientHandle, LatchedSample, QueuedFrame, try_enqueue};

/// The name the server reports in `serverInfo`.
const SERVER_NAME: &str = "hypha_foxglove_bridge";

/// How long the listener sleeps between two looks for a new connection: the longest a
/// client waits to be accepted, and ten wake-ups a second while nobody connects.
const ACCEPT_POLL: Duration = Duration::from_millis(100);

/// The longest wait for one read or write of a peer's handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a client's worker waits for a frame to send before it reads the socket again:
/// the longest a subscribe request from an idle client waits, and fifty wake-ups a second.
const CLIENT_POLL: Duration = Duration::from_millis(20);

/// How long a client's worker sleeps after a pass that sent frames, or while its socket
/// takes no more bytes: frames that come meanwhile go out together, not one wake-up each.
const BUSY_POLL: Duration = Duration::from_millis(2);

/// The one message encoding of the bus.
const ENCODING: &str = "ros1";

/// Server-level configuration.
#[derive(Clone)]
pub struct ServerOptions {
    /// Listen address.
    pub address: String,
    /// Listen port (0 lets the OS choose).
    pub port: u16,
    /// Longest wait of a live sample or time frame for its client. An older
    /// one is dropped.
    pub max_frame_age: Duration,
    /// The bus that clients may publish on; `None` refuses them.
    pub publish_on: Option<Arc<BusNode>>,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            address: "0.0.0.0".to_string(),
            port: 8765,
            max_frame_age: Duration::from_millis(500),
            publish_on: None,
        }
    }
}

/// The time that a message of a client is stamped with. A cycle input takes no sample that is
/// ahead of its clock (FM-18), so on simulated time it is the `/clock` the bridge read last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PublishTime {
    /// Nobody publishes `/clock`: the time of the host.
    #[default]
    Host,
    /// `/clock` has a publisher and no value yet: nothing can be stamped.
    Awaited,
    /// The last `/clock` value, in nanoseconds.
    Clock(u64),
}

/// What one client publishes on the bus: a publisher for each channel it advertised. They
/// close when the client leaves.
struct ClientPublishers {
    bus: Option<Arc<BusNode>>,
    open: HashMap<u32, RawPublisher>,
    /// Why the last message was not sent. A viewer sends on after a refusal, so a cause that
    /// repeats is told once.
    refused: Option<String>,
}

impl ClientPublishers {
    /// Open a publisher for `channel`.
    ///
    /// # Errors
    /// The text that tells the client why it cannot publish there.
    fn advertise(&mut self, channel: &ClientChannel) -> Result<(), String> {
        let refused = |cause: &str| format!("cannot publish '{}': {cause}", channel.topic);
        let Some(bus) = &self.bus else {
            return Err(refused(
                "start hypha foxglove with --allow-publish to let viewers publish",
            ));
        };
        if channel.encoding != ENCODING {
            return Err(refused(&format!("the encoding is {}, not {ENCODING}", channel.encoding)));
        }
        let typed = published_type(bus, channel).map_err(|cause| refused(&cause))?;
        let (md5, definition) = (&typed.md5, &typed.definition);
        let options = PublisherOptions::default();
        let publisher =
            bus.publish_raw_configured(&channel.topic, &typed.type_name, md5, definition, options)?;
        self.open.insert(channel.id, publisher);
        Ok(())
    }

    /// Send the message of the binary frame `frame`, stamped with `time`.
    ///
    /// # Errors
    /// The text that tells the client why the message was not sent.
    fn send(&mut self, frame: &[u8], time: PublishTime) -> Result<(), String> {
        let (id, message) = parse_client_data(frame).ok_or("not a message frame")?;
        let publisher =
            self.open.get_mut(&id).ok_or_else(|| format!("channel {id} is not advertised"))?;
        let sent = match time {
            PublishTime::Host => publisher.publish(message),
            PublishTime::Clock(nanos) => publisher.publish_at_framework_nanos(message, nanos),
            PublishTime::Awaited => return Err("/clock has no value yet: nothing sent".to_owned()),
        };
        if sent { Ok(()) } else { Err(format!("the bus refused the message of channel {id}")) }
    }
}

/// The type of the messages that a client sends on `channel`: by the definition it gives, since
/// it encodes with that one, else the type of that name on the topic, else the installed one.
fn published_type(bus: &BusNode, channel: &ClientChannel) -> Result<Resolved, String> {
    let name = &channel.schema_name;
    if let Some(definition) = channel.schema.as_ref().filter(|text| !text.is_empty()) {
        let md5 = hypha_sdk::md5::md5_from_definition(name, definition)
            .ok_or_else(|| format!("the definition of {name} does not parse"))?;
        return Ok(Resolved { type_name: name.clone(), definition: definition.clone(), md5 });
    }
    let mut types = types_on_topic(bus, &channel.topic, Some(name))?;
    match types.len() {
        0 => type_in_paths(name, Vec::new()),
        1 => Ok(types.remove(0)),
        _ => Err(format!("the topic has several versions of {name}")),
    }
}

struct SubprotocolCallback;

impl Callback for SubprotocolCallback {
    fn on_request(
        self,
        request: &Request,
        mut response: Response,
    ) -> Result<Response, ErrorResponse> {
        if let Some(proto) = request.headers().get("Sec-WebSocket-Protocol")
            && let Ok(proto_str) = proto.to_str()
            && proto_str.contains(FOXGLOVE_SUBPROTOCOL)
        {
            response.headers_mut().append(
                "Sec-WebSocket-Protocol",
                tungstenite::http::HeaderValue::from_static(FOXGLOVE_SUBPROTOCOL),
            );
        }
        Ok(response)
    }
}

/// Thread-safe multi-client Foxglove WebSocket server.
pub struct FoxgloveServer {
    listener_thread: Option<JoinHandle<()>>,
    stop_signal: Arc<AtomicBool>,
    port: u16,
    options: ServerOptions,
    /// Locked after `clients` wherever both are held.
    channels: Arc<Mutex<HashMap<u32, Channel>>>,
    clients: Arc<Mutex<HashMap<usize, ClientHandle>>>,
    next_channel_id: Arc<Mutex<u32>>,
    latched: Arc<Mutex<HashMap<u32, Vec<LatchedSample>>>>,
    /// The connection graph last set, which a client gets whole when it subscribes to it.
    /// Locked after `clients` wherever both are held.
    graph: Arc<Mutex<ConnectionGraph>>,
    publish_time: Arc<Mutex<PublishTime>>,
}

/// The state a client's worker reads beside its own socket.
#[derive(Clone)]
struct Shared {
    channels: Arc<Mutex<HashMap<u32, Channel>>>,
    clients: Arc<Mutex<HashMap<usize, ClientHandle>>>,
    latched: Arc<Mutex<HashMap<u32, Vec<LatchedSample>>>>,
    graph: Arc<Mutex<ConnectionGraph>>,
    publish_on: Option<Arc<BusNode>>,
    publish_time: Arc<Mutex<PublishTime>>,
}

impl Shared {
    /// Registers a client and queues the channels there are for it. Both under the lock of the
    /// clients, which a new channel takes too: the client gets each channel once, from here or
    /// from [`FoxgloveServer::add_channel`].
    fn register(&self, client_id: usize, handle: ClientHandle) {
        let mut clients = lock(&self.clients);
        let channels: Vec<Channel> = lock(&self.channels).values().cloned().collect();
        if !channels.is_empty() {
            try_enqueue(&handle, QueuedFrame::lasting_text(serialize_advertise(&channels)));
        }
        clients.insert(client_id, handle);
    }

    /// Tells a client why what it asked for was refused; a later error with the same `id`
    /// replaces it in the viewer.
    fn tell_error(&self, client_id: usize, id: &str, cause: &str) {
        println!("[Client {client_id}] Refused: {cause}");
        if let Some(handle) = lock(&self.clients).get(&client_id) {
            try_enqueue(handle, QueuedFrame::lasting_text(serialize_error_status(id, cause)));
        }
    }
}

impl FoxgloveServer {
    /// Binds to `options.address:options.port` and starts listening for
    /// Foxglove Studio connections.
    ///
    /// # Errors
    /// Returns an error if the address binding fails.
    pub fn bind(options: ServerOptions) -> std::io::Result<Self> {
        let listener = TcpListener::bind((options.address.as_str(), options.port))?;
        listener.set_nonblocking(true)?;
        let local_port = listener.local_addr()?.port();

        let stop_signal = Arc::new(AtomicBool::new(false));
        let channels = Arc::new(Mutex::new(HashMap::new()));
        let clients: Arc<Mutex<HashMap<usize, ClientHandle>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let next_channel_id = Arc::new(Mutex::new(1u32));
        let latched: Arc<Mutex<HashMap<u32, Vec<LatchedSample>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let graph = Arc::new(Mutex::new(ConnectionGraph::new()));
        let shared = Shared {
            channels: Arc::clone(&channels),
            clients: Arc::clone(&clients),
            latched: Arc::clone(&latched),
            graph: Arc::clone(&graph),
            publish_on: options.publish_on.clone(),
            publish_time: Arc::default(),
        };
        let publish_time = Arc::clone(&shared.publish_time);

        let listener_thread =
            Self::spawn_listener_thread(listener, Arc::clone(&stop_signal), shared);

        Ok(Self {
            listener_thread: Some(listener_thread),
            stop_signal,
            port: local_port,
            options,
            channels,
            clients,
            next_channel_id,
            latched,
            graph,
            publish_time,
        })
    }

    fn spawn_listener_thread(
        listener: TcpListener,
        stop_signal: Arc<AtomicBool>,
        shared: Shared,
    ) -> JoinHandle<()> {
        thread::spawn(move || {
            let mut client_counter = 0usize;

            while !stop_signal.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, addr)) => {
                        client_counter = client_counter.saturating_add(1);
                        let client_id = client_counter;
                        let shared = shared.clone();
                        let stop_signal = Arc::clone(&stop_signal);
                        // The handshake waits for the peer, so it is made on the client's thread.
                        thread::spawn(move || {
                            Self::serve_client(client_id, stream, addr, &shared, &stop_signal);
                        });
                    }
                    Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(ACCEPT_POLL);
                    }
                    Err(_) => {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        })
    }

    /// Serves one accepted connection to its end: the handshake, the server info, then the
    /// client's frames.
    fn serve_client(
        client_id: usize,
        stream: TcpStream,
        addr: SocketAddr,
        shared: &Shared,
        stop_signal: &Arc<AtomicBool>,
    ) {
        let ws = match Self::greet(stream, shared.publish_on.is_some()) {
            Ok(ws) => ws,
            Err(cause) => {
                println!("[Client {client_id}] No connection from {addr}: {cause}");
                return;
            }
        };
        let (tx, rx) = channel::<QueuedFrame>();
        let buffered_bytes = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        println!("[Client {client_id}] Connected from {addr}");
        shared.register(
            client_id,
            ClientHandle {
                tx,
                subscriptions: HashMap::new(),
                graph_subscribed: false,
                buffered_bytes: Arc::clone(&buffered_bytes),
                dropped: Arc::clone(&dropped),
            },
        );
        Self::run_client_worker(
            client_id,
            ws,
            &rx,
            &buffered_bytes,
            &dropped,
            shared,
            stop_signal,
            &addr.to_string(),
        );
    }

    /// Makes the WebSocket handshake and sends the server info, each step within
    /// [`HANDSHAKE_TIMEOUT`]. The socket returned does not block.
    fn greet(stream: TcpStream, publishes: bool) -> Result<WebSocket<TcpStream>, String> {
        let failed = |error: std::io::Error| error.to_string();
        // On macOS an accepted socket is non-blocking when its listener is.
        stream.set_nonblocking(false).map_err(failed)?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).map_err(failed)?;
        stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).map_err(failed)?;
        stream.set_nodelay(true).map_err(failed)?;
        let ws_config = WebSocketConfig::default();
        let mut ws = accept_hdr_with_config(stream, SubprotocolCallback, Some(ws_config))
            .map_err(|error| error.to_string())?;
        // A client reconnecting after a bridge restart must not mistake the new process for a
        // continuation of an earlier session.
        let capabilities = ["time", "connectionGraph", "clientPublish"];
        let offered = if publishes { &capabilities[..] } else { &capabilities[..2] };
        let server_info = serialize_server_info(
            SERVER_NAME,
            offered,
            &[ENCODING],
            &epoch_nanos_now().to_string(),
            &HashMap::new(),
        );
        ws.send(Message::Text(server_info)).map_err(|error| error.to_string())?;
        ws.get_ref().set_nonblocking(true).map_err(failed)?;
        Ok(ws)
    }

    // Each handle has a distinct synchronization role and is shared with the listener thread.
    #[expect(
        clippy::too_many_arguments,
        reason = "the worker takes its socket, queue and counters; a struct would bundle them for one call only"
    )]
    fn run_client_worker(
        client_id: usize,
        mut ws: WebSocket<TcpStream>,
        rx: &Receiver<QueuedFrame>,
        buffered_bytes: &Arc<AtomicUsize>,
        dropped: &Arc<AtomicUsize>,
        shared: &Shared,
        stop_signal: &Arc<AtomicBool>,
        remote_addr: &str,
    ) {
        // The socket is non-blocking. A frame it cannot take yet stays in the
        // WebSocket's write buffer; until that buffer is flushed no further frame
        // is written, so later frames wait in the queue, where they go stale.
        let mut socket_full = false;
        // A frame the idle wait below took, sent first by the next pass.
        let mut held: Option<QueuedFrame> = None;
        let mut publishers = ClientPublishers {
            bus: shared.publish_on.clone(),
            open: HashMap::new(),
            refused: None,
        };
        'serve: while !stop_signal.load(Ordering::Relaxed) {
            let mut sent = false;
            loop {
                if socket_full {
                    match ws.flush() {
                        Ok(()) => socket_full = false,
                        Err(tungstenite::Error::Io(ref e)) if e.kind() == ErrorKind::WouldBlock => {
                            break;
                        }
                        Err(e) => {
                            println!("[Client {client_id}] Write error ({e}). Disconnecting.");
                            break 'serve;
                        }
                    }
                }
                match held.take().map_or_else(|| rx.try_recv(), Ok) {
                    Ok(frame) => {
                        buffered_bytes.fetch_sub(
                            buffered_bytes.load(Ordering::Relaxed).min(frame.message.len()),
                            Ordering::Relaxed,
                        );
                        if frame.is_stale(Instant::now()) {
                            dropped.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        sent = true;
                        match ws.send(frame.message) {
                            Ok(()) => {}
                            Err(tungstenite::Error::Io(ref e))
                                if e.kind() == ErrorKind::WouldBlock =>
                            {
                                socket_full = true;
                            }
                            Err(e) => {
                                println!("[Client {client_id}] Write error ({e}). Disconnecting.");
                                break 'serve;
                            }
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        println!("[Client {client_id}] Internal channel closed. Disconnecting.");
                        break 'serve;
                    }
                }
            }

            match ws.read() {
                Ok(Message::Text(txt)) => {
                    Self::handle_client_text(client_id, &txt, shared, &mut publishers);
                }
                Ok(Message::Binary(frame)) => {
                    let time = *lock(&shared.publish_time);
                    let refused = publishers.send(&frame, time).err();
                    if let Some(cause) = refused.as_ref().filter(|_| refused != publishers.refused)
                    {
                        shared.tell_error(client_id, "publish", cause);
                    }
                    publishers.refused = refused;
                }
                Ok(Message::Close(_)) => {
                    println!("[Client {client_id}] Disconnected cleanly ({remote_addr}).");
                    break 'serve;
                }
                Err(tungstenite::Error::Io(ref e)) if e.kind() == ErrorKind::WouldBlock => {
                    // Nothing to read. A busy client batches its frames; an idle one sleeps
                    // until a frame is queued, so it costs a few wake-ups a second.
                    if socket_full || sent {
                        thread::sleep(BUSY_POLL);
                    } else {
                        match rx.recv_timeout(CLIENT_POLL) {
                            Ok(frame) => held = Some(frame),
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => {
                                println!(
                                    "[Client {client_id}] Internal channel closed. Disconnecting."
                                );
                                break 'serve;
                            }
                        }
                    }
                }
                Err(e) => {
                    println!("[Client {client_id}] Disconnected with error: {e}");
                    break 'serve;
                }
                _ => {}
            }
        }

        lock(&shared.clients).remove(&client_id);
    }

    /// Applies one inbound text frame's subscribe/unsubscribe requests, and
    /// replays each new subscription's latched sample(s) immediately. A client that subscribes
    /// to the connection graph gets the whole graph at once.
    fn handle_client_text(
        client_id: usize,
        text: &str,
        shared: &Shared,
        publishers: &mut ClientPublishers,
    ) {
        let Some(client_msg) = parse_client_message(text) else {
            return;
        };
        for channel in &client_msg.channels {
            match publishers.advertise(channel) {
                Ok(()) => println!("[Client {client_id}] Publishes on '{}'", channel.topic),
                Err(cause) => {
                    shared.tell_error(client_id, &format!("advertise {}", channel.topic), &cause);
                }
            }
        }
        for id in &client_msg.channel_ids {
            publishers.open.remove(id);
        }

        let mut newly_subscribed: Vec<(u32, u32)> = Vec::new(); // (sub_id, channel_id)

        {
            let mut clients = lock(&shared.clients);
            if let Some(handle) = clients.get_mut(&client_id) {
                match client_msg.op.as_str() {
                    "subscribeConnectionGraph" if !handle.graph_subscribed => {
                        handle.graph_subscribed = true;
                        let whole = serialize_connection_graph_update(
                            &ConnectionGraph::new(),
                            &lock(&shared.graph),
                        );
                        if let Some(update) = whole {
                            try_enqueue(handle, QueuedFrame::lasting_text(update));
                        }
                    }
                    "unsubscribeConnectionGraph" => handle.graph_subscribed = false,
                    _ => {}
                }
                if let Some(subs) = client_msg.subscriptions {
                    for sub in subs {
                        println!(
                            "[Client {client_id}] Subscribed to channel {} (sub_id: {})",
                            sub.channel_id, sub.id
                        );
                        handle.subscriptions.insert(sub.id, sub.channel_id);
                        newly_subscribed.push((sub.id, sub.channel_id));
                    }
                }
                if let Some(unsubs) = client_msg.subscription_ids {
                    for sub_id in unsubs {
                        println!("[Client {client_id}] Unsubscribed from sub_id {sub_id}");
                        handle.subscriptions.remove(&sub_id);
                    }
                }
            }
        }

        if newly_subscribed.is_empty() {
            return;
        }

        let latched_lock = lock(&shared.latched);
        let clients_lock = lock(&shared.clients);
        let Some(handle) = clients_lock.get(&client_id) else {
            return;
        };
        replay_latched(handle, &latched_lock, newly_subscribed);
    }

    /// Local TCP port bound.
    #[must_use]
    pub fn local_port(&self) -> u16 {
        self.port
    }

    /// Number of currently connected clients.
    #[must_use]
    pub fn client_count(&self) -> usize {
        lock(&self.clients).len()
    }

    /// Number of channels currently published.
    #[must_use]
    pub fn channel_count(&self) -> usize {
        lock(&self.channels).len()
    }

    /// Publishes a new channel and notifies all connected clients.
    #[must_use]
    pub fn add_channel(&self, topic: &str, schema_name: &str, schema: &str) -> u32 {
        let mut id_lock = lock(&self.next_channel_id);
        let id = *id_lock;
        *id_lock = id.saturating_add(1);
        drop(id_lock);

        let ch = Channel {
            id,
            topic: topic.to_string(),
            encoding: "ros1".to_string(),
            schema_name: schema_name.to_string(),
            schema: schema.to_string(),
            schema_encoding: "ros1msg".to_string(),
        };

        let clients = lock(&self.clients);
        lock(&self.channels).insert(id, ch.clone());
        let adv_msg = serialize_advertise(&[ch]);
        for handle in clients.values() {
            try_enqueue(handle, QueuedFrame::lasting_text(adv_msg.clone()));
        }

        println!("[Server] Published channel {id} for topic '{topic}' ({schema_name})");
        id
    }

    /// Takes a channel back, with its latched samples and the subscriptions to it, and tells
    /// every client.
    pub fn remove_channel(&self, channel_id: u32) {
        lock(&self.latched).remove(&channel_id);
        let mut clients = lock(&self.clients);
        lock(&self.channels).remove(&channel_id);
        let message = serialize_unadvertise(&[channel_id]);
        for handle in clients.values_mut() {
            handle.subscriptions.retain(|_, subscribed| *subscribed != channel_id);
            try_enqueue(handle, QueuedFrame::lasting_text(message.clone()));
        }
        println!("[Server] Took back channel {channel_id}");
    }

    /// Broadcasts a binary sample to all clients subscribed to `channel_id`.
    pub fn broadcast_sample(&self, channel_id: u32, timestamp_ns: u64, payload: &[u8]) {
        let clients = lock(&self.clients);
        for handle in clients.values() {
            for (&sub_id, &sub_ch_id) in &handle.subscriptions {
                if sub_ch_id == channel_id {
                    let frame = create_binary_message(sub_id, timestamp_ns, payload);
                    try_enqueue(handle, QueuedFrame::live(frame, self.options.max_frame_age));
                }
            }
        }
    }

    /// Sets the time that the clients' messages are stamped with from now on.
    pub fn set_publish_time(&self, time: PublishTime) {
        *lock(&self.publish_time) = time;
    }

    /// Broadcasts the `TIME_DATA` opcode (0x02) to every connected client.
    pub fn broadcast_time(&self, timestamp_ns: u64) {
        let frame = create_time_message(timestamp_ns);
        let clients = lock(&self.clients);
        for handle in clients.values() {
            try_enqueue(handle, QueuedFrame::live(frame.clone(), self.options.max_frame_age));
        }
    }

    /// As [`Self::broadcast_time`], for a time below the last one. It is not dropped for age: the
    /// next time frame would then make the jump, after the latched topics that must follow it.
    pub fn broadcast_time_jump(&self, timestamp_ns: u64) {
        let frame = create_time_message(timestamp_ns);
        let clients = lock(&self.clients);
        for handle in clients.values() {
            try_enqueue(handle, QueuedFrame::lasting(frame.clone()));
        }
    }

    /// Sets the connection graph, and sends each client subscribed to it what changed. Nothing
    /// is sent when the graph is the one set before.
    pub fn set_connection_graph(&self, graph: ConnectionGraph) {
        let clients = lock(&self.clients);
        let mut current = lock(&self.graph);
        let Some(update) = serialize_connection_graph_update(&current, &graph) else {
            return;
        };
        *current = graph;
        for handle in clients.values().filter(|handle| handle.graph_subscribed) {
            try_enqueue(handle, QueuedFrame::lasting_text(update.clone()));
        }
    }

    /// Caches `payload` as the sole latched sample for `channel_id`, replacing
    /// whatever was cached before.
    pub fn latch_replace(&self, channel_id: u32, timestamp_ns: u64, payload: Arc<[u8]>) {
        lock(&self.latched).insert(channel_id, vec![LatchedSample { timestamp_ns, payload }]);
    }

    /// Merges a `/tf_static` `payload` into `channel_id`'s latched set; see
    /// [`merge_tf_static`].
    pub fn latch_tf_static(&self, channel_id: u32, timestamp_ns: u64, payload: Arc<[u8]>) {
        let mut latched = lock(&self.latched);
        merge_tf_static(latched.entry(channel_id).or_default(), timestamp_ns, payload);
    }

    /// Replays every latched sample to every client currently subscribed to
    /// its channel. Called after the clients' time went back.
    pub fn replay_all_latched(&self) {
        let latched = lock(&self.latched);
        let clients = lock(&self.clients);
        for handle in clients.values() {
            let subscribed =
                handle.subscriptions.iter().map(|(&sub_id, &channel_id)| (sub_id, channel_id));
            replay_latched(handle, &latched, subscribed);
        }
    }

    /// Stops the server.
    pub fn stop(&mut self) {
        self.stop_signal.store(true, Ordering::Relaxed);
        if let Some(t) = self.listener_thread.take() {
            let _ = t.join();
        }
    }
}

/// Queues each latched sample of the `(sub_id, channel_id)` subscriptions on `handle`.
fn replay_latched(
    handle: &ClientHandle,
    latched: &HashMap<u32, Vec<LatchedSample>>,
    subscriptions: impl IntoIterator<Item = (u32, u32)>,
) {
    for (sub_id, channel_id) in subscriptions {
        let Some(items) = latched.get(&channel_id) else {
            continue;
        };
        for item in items {
            let frame = create_binary_message(sub_id, item.timestamp_ns, &item.payload);
            try_enqueue(handle, QueuedFrame::lasting(frame));
        }
    }
}

impl Drop for FoxgloveServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The (parent, child) frame pairs a `tf2_msgs/TFMessage` payload carries, or
/// `None` when it does not decode.
fn tf_frame_pairs(payload: &[u8]) -> Option<Vec<(String, String)>> {
    use hypha_sdk::message::DecodeOwned;
    let message = hypha_sdk::msgs::tf2_msgs::TFMessage::decode_from(payload).ok()?;
    let mut pairs: Vec<_> = message
        .transforms
        .into_iter()
        .map(|transform| (transform.header.frame_id, transform.child_frame_id))
        .collect();
    pairs.sort_unstable();
    Some(pairs)
}

/// Latches a `/tf_static` payload beside the others on the channel.
/// The set is keyed by frame pair: the new payload replaces every latched entry whose
/// pairs it covers. A payload that does not decode as a `TFMessage` is reported and
/// not latched.
fn merge_tf_static(list: &mut Vec<LatchedSample>, timestamp_ns: u64, payload: Arc<[u8]>) {
    let Some(new_pairs) = tf_frame_pairs(&payload) else {
        eprintln!("[Server] /tf_static payload is not a tf2_msgs/TFMessage; not latched");
        return;
    };
    list.retain(|item| {
        tf_frame_pairs(&item.payload)
            .is_some_and(|pairs| !pairs.iter().all(|pair| new_pairs.binary_search(pair).is_ok()))
    });
    list.push(LatchedSample { timestamp_ns, payload });
}

#[cfg(test)]
mod tests;
