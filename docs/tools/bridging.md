# Command-line tools: bridging

Part of [Command-line tools](../tools.md).

## Bridging

### `hypha_ros_bridge` — connect ROS 1 and hypha topics

Bridges ROS 1 Noetic topics and same-name hypha topics in one process, discovering the routes itself. It
carries message bodies as opaque bytes. A bridged ROS 1 sample's transport age starts at the
bridge, because ROS 1 sends no send time. Options and limits:
[`apps/hypha_ros_bridge/README.md`](../../apps/hypha_ros_bridge/README.md).

### `bus_udp_bridge` and `hypha::gateway` — connect fieldbuses and hypha topics

Transport-agnostic bridge between binary fieldbuses and hypha topics from a TOML manifest, with
no compiled-in message type. `bus_udp_bridge` runs UDP routes out of the box; applications link
the gateway's static library `hypha::gateway` to plug in proprietary TRDP or CANopen stacks or any
custom `Bridge` transport. Such a process does not load the C++ SDK. Running, adapter wiring, manifest keys and limits:
[gateway.md](../gateway.md).

### `hypha foxglove` — view the bus in Foxglove Studio

Serves the bus over a WebSocket in the Foxglove protocol, so topics appear as channels in Foxglove Studio.
Run it, then connect Studio to the address it prints.

- No client, no load. While no client is connected the bridge reads `/tf_static` alone, so it costs
  the bus and its publishers next to nothing. The first client makes it read every served topic; the
  last one to leave stops that.
- Every published topic with a definition is a channel, also one that has sent nothing yet. A topic that
  joins the bus appears within a fraction of a second. When a topic has several streams, its channel
  carries the first one that sends, until that stream has no publisher left. A node that comes back with
  another definition of its message gets a new channel, and the viewer subscribes to it again.
- Late clients: it replays each channel's last value to a client that subscribes between publishes, so
  a slow topic is visible before its next message. A value is kept from the samples read while a
  client was connected. A latched publisher's sample also reaches the bridge when it starts to read; a
  topic that is neither shows from its next message. For `/tf_static` it keeps one message per set of
  (parent, child) frame pairs, so a late client gets every broadcaster's transforms and a re-stamped
  message replaces its predecessor.
- A display, not a recorder. It drops data rather than fall behind. Each topic is read through a queue
  of 8 samples, so a fast topic is sampled, not carried whole. A sample that waits longer than
  `--max-latency` (500 ms by default) for a slow client is dropped, and a client whose socket is full is
  not disconnected.
- `--topics` takes names or patterns, as `hypha record` does, and is also the subscription set (with
  `/clock`), so the bridge reads only what it shows.
- The Topic Graph panel works. The bridge serves the connection graph: each topic with the nodes that
  publish and subscribe to it, whatever `--topics` serves. CLI tool nodes and the bridge itself are left
  out, and services are empty. A subscribed panel gets the whole graph, then a change each time a node
  joins or leaves a topic; nothing is sent while the graph stays the same.
- A client's time is the host's wall time until the bridge reads a `/clock` sample, and `/clock` from
  then on. While a process publishes `/clock` but has sent none, a client gets no time. A replay that
  pauses or ends keeps its last time. The wall time comes back once every client has disconnected, so
  reconnect the viewers to go from a replay to a live system.
- When a client's time goes back (a replay that loops, or one that starts under a live view), the viewer
  clears what it shows, and the bridge sends each channel's last value again.
- With `--allow-publish` a viewer can publish on the bus: the Publish and Teleop panels work. It is off
  by default, and the bridge then does not offer it. Whoever reaches the port can command the system,
  so bind the bridge to `--address 127.0.0.1` or to a network you trust.
  - The type is that of the definition the viewer sends, else that of the topic's stream on the bus, else
    the installed one of `share/hypha/msg`. The messages are in the ROS 1 encoding.
  - While a process publishes `/clock`, a message carries the `/clock` value the bridge read last, so a
    cycle input takes it. Before the first value nothing is sent.
  - The viewer shows why an advertise or a message was refused. A cause that repeats is told once.
  - A viewer's publishers close when it stops publishing or disconnects.
- Time frames go out at most every 20 ms. For a replay at a high `--rate`, add `--max-rate
  <Hz>`: it limits each topic in wall time, whatever the replay rate.
