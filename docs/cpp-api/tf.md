# C++ API: Coordinate frame transforms

Part of the [C++ API guide](../cpp-api.md) (sections 10). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 10. Coordinate frame transforms (TF)

TF is a convention on ordinary topics: `/tf` and `/tf_static` carry `tf2_msgs/TFMessage`.
The TF tools are a tier-2 companion ([architecture.md](../architecture.md) §2.5): header-only C++ in
`crates/hypha-cxx/companions/include/hypha/tf/`, built on the public SDK, with no C ABI symbol.
`hypha/hypha.h` includes none of them; a node includes the one it uses.

| Header | Holds |
|---|---|
| `<hypha/tf/transforms.h>` | `hypha::Transforms`, the TF input of a cycle (section 10.1) |
| `<hypha/tf/transform_buffer.h>` | `hypha::TransformBuffer`, TF in a plain node (section 10.2) |
| `<hypha/tf/broadcaster.h>` | `hypha::TransformBroadcaster`, `hypha::StaticTransformBroadcaster` |
| `<hypha/tf/transform_check.h>` | `hypha::TransformError`, `hypha::name()`, `hypha::TransformTopics`, `hypha::transformRefusal()` |
| `<hypha/tf/buffer_core.h>` | `hypha::tf::BufferCore`, the buffer all of them use, with no node |
| `<hypha/tf/testing.h>` | `hypha::testing::deliver()` and `deliverStatic()` for a `StepHarness` |

- Dynamic transforms go to `/tf` when they change; transforms that share a stamp go in one message.
- Static transforms go to a `latched` `/tf_static`. A late subscriber gets only the last message, so a
  static broadcaster keeps every static transform it owns, keyed by child frame, and sends the whole set
  each time (`StaticTransformBroadcaster` does).
- The stamp is the time the transform describes; a listener interpolates between stamps. A rotation is
  a unit quaternion (`w = 1` for none).

The buffer (`tf::BufferCore`) answers every lookup with a transform or a `TransformError`:

- A frame name loses one leading `/`; an empty name is `InvalidFrame`. Equal names give the identity.
- A lookup names a target, a source and a time, or asks for the latest time common to the chain
  (`lookupLatest`; 0 for an all-static chain). Time 0 is a time like any other. The transform composes
  the chain, interpolates between two samples of a frame (the translation linearly, the rotation by
  slerp) and never extrapolates. `UnknownFrame`, `NotConnected`, `BeforeBuffer` and `AfterBuffer` are
  distinct answers. A fallback policy ("at the stamp, else the newest") is the application's.
- Each frame keeps the dynamic transforms of the cache (default 10 s) before its newest one; a static
  transform holds for all time. The cache must be positive (`std::invalid_argument`).
- Refused and left out: what `transformRefusal()` refuses (below), a second parent of a frame, a parent
  equal to the child, a cycle, a frame both static and dynamic. A lookup that fails as `UnknownFrame`,
  `NotConnected` or `AfterBuffer` while the target, the source or a frame above either has a refused
  newest transform answers `TransformError::Refused` (#123): the producer is broken, not late. A later
  accepted transform of that frame clears it. `refused()` counts every refusal; the owner's error line
  names the latest, at most once every 10 s with the running count.
- A host clock that steps back: a dynamic transform stamped more than the cache before its frame's
  newest one drops that frame's older transforms first, so lookups answer from the new timeline at once.
  Descendants and static transforms keep theirs. Logged once per frame and message batch:
  `hypha: <owner>: '<child>' in '<parent>' is stamped <d> s before its newest transform, more than the <c>
  s buffer: its older transforms are dropped`.
- `clear()` forgets every dynamic transform, as tf2's `BufferCore::clear()`, and keeps the static ones.

### 10.1 Looking transforms up in a cycle

A cycle reads TF with a `hypha::Transforms` port. The step looks up; nothing waits.

```cpp
hypha::Transforms tf{*this};                               // a member of the CycleNode
const auto found = this->tf.lookupLatest("map", "base_link");  // in step(): base_link in map
```

- The port is two ordinary `Arrivals<tf2_msgs::TFMessage>` inputs on `/tf` and `/tf_static`
  (`dynamicInput()`, `staticInput()`): advisory and unsupervised, with no table, on the `tf`
  policy, taking up to 32 samples per step. Before the step's first lookup, and when the step returns, the samples the step
  captured go into the buffer (`/tf_static` first, as static). A step's lookups therefore depend only on
  the samples delivered up to its cut, as for every input: a replay step sees what it saw in the
  recording ([execution-model.md](../execution-model.md) §6.7).
- `hypha::Transforms tf{*this, 10_s, hypha::TransformTopics::staticOnly()}` reads `/tf_static`
  only, for a node whose lookups need no dynamic transform: it has no `/tf` input
  (`dynamicInput()` is null) and so takes no part in the `/tf` of other nodes, which in a replay
  lockstep would otherwise hold it (#404). `TransformBuffer` takes the same topics.
- `tf.clear()` in a step forgets the dynamic transforms when the step returns and keeps the static ones
  (§5.4, a reset). A lookup or a clear outside a step throws `std::logic_error`.
- A topic that a tool or a raw endpoint created first with the `default` policy refuses the start with
  `QosMismatch`.

A `testing::StepHarness` step gets transforms through the port's inputs (`<hypha/tf/testing.h>`):

```cpp
hypha::testing::StepHarness harness{node};
hypha::testing::deliverStatic(harness, node.tf, {lidarInBase});  // as from /tf_static
hypha::testing::deliver(harness, node.tf, {baseInMap});          // as from /tf
harness.step(node);  // the step's lookups find both, as a started cycle's would
```

Each call adds one `TFMessage` for the next step; the buffer keeps what earlier steps took.
`harness.cleared(node.tf)` tells of a `clear()` in the last step.

### 10.2 Looking transforms up in a plain node, and sending transforms

A node without a cycle reads TF with a `hypha::TransformBuffer`, over two ordinary subscribers. The
node's run puts every `/tf` and `/tf_static` message into the buffer as it arrives, on host and
simulated time alike, with no cut. The lookups are those of `Transforms` and return the same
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
  thread while the buffer lives, also while `node.run()` runs on another thread; one lock guards the
  buffer per message or lookup. Create and destroy the buffer on the thread that configures the node,
  not while the node runs elsewhere. Nothing is ingested unless the node runs.
- No lookup waits for a transform, by design (#91). The buffer fills only on the run thread, so a
  callback that waited would block every other callback and, in a replay, the clock it waits for. A
  missing transform is an error the caller handles. ROS 2's `lookupTransform` with a timeout and
  `waitForTransform` have no counterpart: hold the message and retry in a later callback once `/tf`
  brought the transform (what `tf2_ros::MessageFilter` does), or drop it.
- Refusals at construction: a cache that is not positive or one topic named twice
  (`std::invalid_argument`); a topic that a raw endpoint or tool created first with `default`
  (`QosMismatch`, thrown as `ConfigError`).
- A `/tf_static` sample latched before the buffer existed is found once the node has run. A message
  that does not decode is the subscriber's to count; a `/tf` loss is its missing-sequence count.
- Sending: `TransformBroadcaster` publishes each `send()` (one `TransformStamped`, or a
  `std::vector` as one message) on `/tf` with the `tf` policy; an empty vector sends nothing and returns
  true. `StaticTransformBroadcaster` keeps every transform sent through it by child frame (a later one
  replaces the earlier in place) and publishes one latched message with the whole set on each `send()`.
  Each is an endpoint of one thread at a time. Several static broadcasters may share `/tf_static`; each
  sends its own set.
- Size: a message is at most 16 KiB (`tfQos`), about 140 transforms whose two frame names have 20
  bytes each. A larger one is `TooLarge`: `send()` returns false and sends nothing. A static set keeps
  the transform, so every later `send()` of that broadcaster fails too: split a larger set over
  several static broadcasters.

### 10.3 The transform check

`hypha::transformRefusal(transform, isStatic)` returns why every TF buffer would refuse `transform`,
naming child, parent and reason (`'base_link' in 'map': transform rejected: transform contains
non-finite values`), or nothing when it passes. It refuses an empty frame name (after one leading `/`),
a stamp that is no time (`nsecs` of a second or more; not read when `isStatic`), a non-finite value and
a rotation more than 1e-6 from a unit quaternion. A second parent or a cycle needs the other
transforms, so only a buffer refuses those.

Both broadcasters apply it to each transform of a `send()`. A refused send sends and keeps nothing of
its message and returns false; `lastPublishStatus()` is `InvalidArgument` and `lastRefusal()` is
`hypha: transform refused: ` and the reason. Any other false is the publish's, as for
`Publisher::publish`, with `lastRefusal()` empty.

A cycle that sends TF on an `Output<tf2_msgs::TFMessage>` applies the same check before `send()`
(#342), so a broken pose fails at its producer and not at every reader:

```cpp
tf2_msgs::TFMessage out;
for (const geometry_msgs::TransformStamped& item : computed) {
    if (const std::optional<std::string> why = hypha::transformRefusal(item, false)) {
        HYPHA_LOG_WARN("{}", *why);  // every TF reader would refuse it
        continue;
    }
    out.transforms.push_back(item);
}
if (!out.transforms.empty()) {
    this->tfOut.send(out);
}
```
