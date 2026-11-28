# C++ API: Coordinate frame transforms

Part of the [C++ API guide](../cpp-api.md) (sections 10). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 10. Coordinate frame transforms (TF)

TF is a convention on ordinary topics: `/tf` and `/tf_static` carry `tf2_msgs/TFMessage`.
`hypha::TransformBroadcaster` and `hypha::StaticTransformBroadcaster` (section 10.2) send on them and
refuse a transform every buffer would refuse. A plain publisher or `Output` of that type sends without
the check, as `examples/mrs/managers/transform_manager.cpp` does, and the buffers still refuse what is
invalid.

- Dynamic transforms go to `/tf` when they change; transforms that share a stamp go in one message.
- Static transforms go to a `latched` `/tf_static`. A late subscriber gets only the last message, so a
  static broadcaster keeps every static transform it owns, keyed by child frame, and sends the whole set
  each time (`StaticTransformBroadcaster` does).
- The stamp is the time the transform describes; a listener interpolates between stamps. A rotation is
  a unit quaternion (`w = 1` for none).

### 10.1 Looking transforms up in a cycle

A cycle reads TF with a `hypha::Transforms` port (`<hypha/cycle_transforms.h>`, not in
`hypha/hypha.h`). The step looks up; nothing waits. `examples/mrs/host/include/mrs_lib/transformer.h`
wraps the port.

```cpp
hypha::Transforms tf{*this};                               // a member of the CycleNode
const auto found = this->tf.lookupLatest("map", "base_link");  // in step(): base_link in map
```

Buffer, clock steps, losses: [execution-model.md](../execution-model.md) §6.7. `tf.clear()` in a step
forgets the dynamic transforms when the step returns, as tf2's `Buffer::clear()`, and keeps the static
ones (§5.4, a reset).

### 10.2 Looking transforms up in a plain node, and sending transforms

A node without a cycle reads TF with a `hypha::TransformBuffer` (`<hypha/transform_buffer.h>`, not in
`hypha/hypha.h`). The node's run ingests every `/tf` and `/tf_static` message into the buffer, on host
and simulated time alike. The lookups are those of `Transforms` and return the same
`std::expected<geometry_msgs::TransformStamped, hypha::TransformError>`; `hypha::name(error)` gives the
error's name for a log line (`"UnknownFrame"`).

```cpp
// or {node, {.tf = "/tf", .tfStatic = "/tf_static"}, hypha::Duration::fromSeconds(10)}
hypha::TransformBuffer tf{node};   // a member: `TransformBuffer tf_;` then `tf_ = TransformBuffer(node);`
const std::optional<hypha::Time> stamp = hypha::fromRosTime(scan.header.stamp);
if (stamp.has_value()) {
    const auto found = tf.lookup("map", "lidar", *stamp);   // in a callback or a worker thread
}
const auto latest = tf.lookupLatest("map", "base_link");

hypha::TransformBroadcaster broadcaster{node};          // /tf, the tf policy
if (!broadcaster.send(mapToBase)) {                      // a NaN pose is refused, not sent
    HYPHA_LOG_ERROR("{}", broadcaster.lastRefusal());    // names the frames and the reason
}
hypha::StaticTransformBroadcaster statics{node};        // latched /tf_static
const bool sent = statics.send(baseToLidar);            // keeps it, resends the whole set
```

- Threads: `lookup()` and `lookupLatest()` are `const`, never wait, and may be called from any
  thread while the buffer lives, also while `node.run()` runs on another thread. Create and destroy the
  buffer on the thread that configures the node, not while the node runs elsewhere. Nothing is ingested
  unless the node runs. The cache (default 10 s) must be positive.
- No lookup waits for a transform, by design (#91). The buffer fills only on the run thread, so a
  callback that waited would block every other callback and, in a replay, the clock it waits for. A
  missing transform is an error the caller handles. ROS 2's `lookupTransform` with a timeout and
  `waitForTransform` have no counterpart: hold the message and retry in a later callback once `/tf`
  brought the transform (what `tf2_ros::MessageFilter` does), or drop it.
- Policy: the buffer declares the `tf` policy on both topics, as `Transforms` does. A topic that a
  raw endpoint or tool created first with `default` refuses it with `QosMismatch`, and the constructor
  throws `ConfigError`.
- A `/tf_static` sample latched before the buffer existed is found once the node has run. A refused
  destroy (the node runs on another thread) is logged, not thrown, and the buffer stays attached until
  the node is destroyed.
- A refused transform (#123). A lookup that fails on a frame whose newest transform the buffer
  refused (not finite, not a unit quaternion, a stamp that is no time, a second parent) returns
  `TransformError::Refused` instead of `UnknownFrame`, `NotConnected` or `AfterBuffer`: the producer is
  broken, not late. The frame is the target, the source or a frame above either; a later accepted
  transform of that frame clears it. The buffer's error line, at most once a second, names the reason,
  and the node metrics `tf.refused` and `tf.undecodable` count every refused transform and undecodable
  message for good. `Transforms` answers the same.
- Both broadcasters check what they send, with the check every buffer applies on ingest
  (`hypha_transform_check`, below the C ABI): an empty frame name, a stamp that is no time (`nsecs` of a
  second or more; not read for a static transform), a non-finite value, a non-unit quaternion. A refused
  send sends and keeps nothing of its message and returns false; `lastPublishStatus()` is
  `InvalidArgument` and `lastRefusal()` names child, parent and reason (`hypha: transform refused:
  'base_link' in 'map': ...`). A second parent or a cycle needs the other transforms, so only a buffer
  refuses those. Any other false is the publish's, as for `Publisher::publish`, with `lastRefusal()`
  empty.
- Sending: `TransformBroadcaster` publishes each `send()` (one `TransformStamped`, or a
  `std::vector` as one message) on `/tf` with the `tf` policy; an empty vector sends nothing and returns
  true. `StaticTransformBroadcaster` keeps every transform sent through it by child frame (a later one
  replaces the earlier in place) and publishes one latched message with the whole set on each `send()`.
  Each is an endpoint of one thread at a time. Several static broadcasters may share `/tf_static`; each
  sends its own set.
