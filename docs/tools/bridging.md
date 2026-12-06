# Command-line tools: bridging

Part of [Command-line tools](../tools.md).

## Bridging

### `hypha_ros_bridge` — connect ROS 1 and hypha topics

Bridges ROS 1 Noetic topics and same-name hypha topics in one process, or the routes of an explicit
manifest. It carries message bodies as opaque bytes. A bridged ROS 1 sample's transport age starts at the
bridge, because ROS 1 sends no send time. Options, manifest format and limits:
[`apps/hypha_ros_bridge/README.md`](../../apps/hypha_ros_bridge/README.md).

### `bus_udp_bridge` and `hypha::gateway` — connect fieldbuses and hypha topics

Map UDP datagrams, TRDP process data or CANopen Object Dictionary entries to the fields of hypha
messages, from a TOML manifest, with no compiled-in message type. `bus_udp_bridge` runs UDP
routes out of the box; applications with a proprietary TRDP or CANopen stack link
`hypha::gateway` against the installed SDK. Running, adapter wiring, manifest keys and limits:
[gateway.md](../gateway.md).

### `hypha foxglove` — view the bus in Foxglove Studio

Serves the bus over a WebSocket in the Foxglove protocol, so topics appear as channels in Foxglove Studio.
Run it, then connect Studio to the address it prints.

- Late clients: it replays each channel's last value to a client that subscribes between publishes, so
  a slow topic is visible before its next message. For `/tf_static` it keeps one message per set of
  (parent, child) frame pairs, so a late client gets every broadcaster's transforms and a re-stamped
  message replaces its predecessor.
- A display, not a recorder. It drops data rather than fall behind. Each topic is read through a queue
  of 8 samples, so a fast topic is sampled, not carried whole. A sample that waits longer than
  `--max-latency` (500 ms by default) for a slow client is dropped, and a client whose socket is full is
  not disconnected.
- `--topics` takes names or patterns, as `hypha record` does, and is also the subscription set (with
  `/clock`), so the bridge reads only what it shows.
- Time frames from `/clock` go out at most every 20 ms. For a replay at a high `--rate`, add `--max-rate
  <Hz>`: it limits each topic in wall time, whatever the replay rate.
