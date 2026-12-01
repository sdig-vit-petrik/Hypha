# C++ API: Service limits and queues

Part of the [C++ API guide](../cpp-api.md) (sections 7). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 7. Service limits and endpoint queues

A topic's service limits (publishers, subscribers, deepest queue) size its shared memory, so they
belong to the topic, per stream of each type (section 5): two types, or two versions of one type, on
one name have their own limits. A *policy* names them. Keep an application's policies in one header
that both ends of every topic include, as `examples/large_payload/inc/large_frame_qos.h` does:

```cpp
// my_stack/qos_policies.h: included by every node of the stack
#include <hypha/qos.h>
#include <my_msgs/Image.h>

namespace my::policies {
inline constexpr hypha::Qos camera{
    .name = "camera", .publishers = 1, .subscribers = 4, .maxDepth = 2,
    .maxPayloadDynamic = 8'000'000};
}

template <>
struct hypha::QosOf<my_msgs::Image>
{
    static constexpr hypha::Qos value = my::policies::camera;
};
```

- Every typed endpoint has a policy: the port's `hypha::Qos` option, else `QosOf<M>::value`.
  hypha maps eight types itself, and an application cannot remap them: `sensor_msgs/Image` and
  `sensor_msgs/CompressedImage` to `imageQos`, `sensor_msgs/PointCloud2` to `cloudQos` (section 7.1),
  `nav_msgs/OccupancyGrid` to `mapQos`, `tf2_msgs/TFMessage` to `tfQos`,
  `diagnostic_msgs/DiagnosticArray` to `diagnosticsQos`, and the node report types `NodeState`
  (`~/state`) and `NodeIntrospection` (`~/introspection`) to `reportQos` (2 publishers, 2 subscribers,
  depth 1, 64 KiB a message; only tools read them, from the observer slots). `tfQos` bounds a
  message to 16 KiB and `diagnosticsQos` to 64 KiB, so a bounded deployment admits all of them (below).
  An endpoint that needs other limits for a topic of these types names its policy as a port option on
  every endpoint of the topic.
- Node slots are `max_publishers` plus the admitted subscribers, plus 2 kept for a node's refresh
  of the topic's other versions and the record check when an endpoint drops. Neither takes a slot an
  endpoint needs, and the 2 admit no extra endpoint
  ([interface-specification.md](../interface-specification/runtime.md#streams)).
- Mismatch: a later endpoint of the same definition (MD5) with another policy is refused with
  `QosMismatch`, and the log names both policies and the node that created the service:
  `advertise` and `subscribe` throw, a cycle fails `start()`. Another MD5 on the same name is its own stream and is not refused; two type names of one
  definition share a stream, so their `QosOf<M>` must agree.
- Start order. A raw endpoint, player or bridge that opens a topic first creates it with
  `default`, and a typed endpoint with another policy is then refused. Start the application nodes
  first. For an application's own type, a mapping to `default` lets a raw endpoint go first too.
  A player of an image or cloud topic creates it with `default`, so its typed readers, which have
  `imageQos` or `cloudQos`, are refused: start them first.
- Replay: on simulated time a sample a queue drops fails the run (`SequenceGap`, "replay not
  faithful"). A node drains its inputs on every `/clock`, so under `hypha play` a queue holds one
  chunk, which the player splits to fit; an `Arrivals` port needs a `perStep()` of what the topic
  sends in one period of its cycle (`replay-flow-control.md` §6.7).
- Shared topics: ports that share a topic read one subscriber with the deepest `perStep` among
  them; a port with a smaller `perStep` drops a step's older samples as work-limit drops.
- Latching: a latched sample reaches only the subscriber that joined, so a join adds no
  `integrity.sequence_gap` rejection at a connected subscriber.
- Subscriber counters: `sub.missingSequences()` counts frames lost before they were read (a queue
  overflow adds to it; a loss before a publisher's first accepted frame counts only when the publisher
  came after the subscriber, `communication-integrity.md` §3). `sub.metrics()` returns a
  `hypha::SubscriberMetrics`: `sequenceGap` counts frames that arrived and were refused as not newer
  (a lost frame raises `missingSequences()`, not `sequenceGap`); `invalidFrame`, `corruptPayload`,
  `schemaMismatch` and `invalidTimestamp` count the other refusals; `loanBudget`, `loanHeld` and
  `loanRefused` describe held samples. Both read from any thread while the node runs and give zeros
  for a disabled subscriber. A `RawSubscriber` has the same two; a cycle port has neither.

### 7.1 Sizing the pool of a large message

An image or point cloud is megabytes, and a publisher's pool holds many of them, so the policy and
payload bound decide the topic's shared memory. Three steps:

1. The message size in serialized bytes: `hypha::serializedSize(head, n)` (`hypha/message_size.h`)
   is the size of a message whose single array holds `n` bytes, from a `head` that names the other
   fields (`frame_id`, `encoding`, a cloud's `fields`); `head`'s array is not read, so leave it empty.
   An `Image` is `37 + frame_id + encoding` bytes around its pixels (48 for `"camera"` and `"mono8"`);
   a `PointCloud2` is 100 to 200 bytes of field list around its points. For a cloud of varying size,
   `n` is the largest point count you accept times `point_step`; a larger cloud is `TooLarge`.
2. The pool of one publisher:

   ```text
   slots = (subscribers + 3) x (maxDepth + 2) + 1 + 2
   bytes = slots x (message + 104, rounded up to a multiple of 8)
   ```

   `subscribers` and `maxDepth` are the policy's. The 3 are observer slots for tools and bridges, the
   2 of `maxDepth + 2` the samples a subscriber holds at once (a callback, or a kept sample), the 1 the
   latch, the last 2 the publisher's loans. `slots` is `qos::pool_samples` in Rust; the `default`
   policy (8 publishers, 16 subscribers, depth 32) gives 649. A slot is resident once written, and the
   pool is the most a publisher takes, reached when every subscriber's queue is full; with
   `publishers > 1` each running publisher takes that much.
3. The policy is as small as the application: its subscribers are the readers that exist, its
   `maxDepth` the frames a reader may queue. `imageQos` (1 publisher, 2 subscribers, depth 2: 23 slots)
   and `cloudQos` (1, 2, depth 3: 28 slots) are the policies of `sensor_msgs::Image` (also
   `CompressedImage` for `imageQos`) and `sensor_msgs::PointCloud2`; `mapQos` (1 publisher, 3
   subscribers, depth 2: 27 slots) is that of `nav_msgs::OccupancyGrid`, for a planner, a viewer and
   a recorder. Their endpoints name no policy. The bound is the port's option:

   ```cpp
   hypha::Output<sensor_msgs::Image> image{*this, "image", hypha::maxPayloadDynamic(bound)};
   hypha::Latest<sensor_msgs::Image> frame{*this, "image"};
   ```

   A second publisher or a third subscriber of an image topic is refused. An
   application with more endpoints, or another depth, names a policy of its own on every endpoint of
   the topic, as a port option or in a `QosOf` for its own type.

`hypha topic pool --payload <bytes> --publishers 1 --subscribers 2 --depth 2` prints a pool's cost
(an omitted limit is the `default` policy's). Every publisher whose pool is a megabyte or more logs it
at start: `topic '/image' publisher pool: 23 samples of 5039000 bytes, 115897000 bytes of shared
memory when every subscriber's queue is full; policy ..., 2 loans`.

| Topic | Message | Policy and slots | One pool |
|---|---|---|---|
| 5 MP mono8 camera, 2592 x 1944 | `serializedSize(head, 5'038'848)` = 5,038,896 | `imageQos`, 23 slots of 5,039,000 | 115,897,000 bytes (110.5 MiB) |
| 5 MP rgb8 camera, 3 bytes a pixel | `serializedSize(head, 15'116'544)` = 15,116,591 | `imageQos`, 23 slots of 15,116,696 | 347,684,008 bytes (331.6 MiB) |
| 64,000-point lidar, 26 bytes a point | `serializedSize(head, 64'000 * 26)` = 1,664,156 | `cloudQos`, 28 slots of 1,664,264 | 46,599,392 bytes (44.4 MiB) |

A 4000 x 4000 grid on `mapQos` is 27 slots of about 16,000,100 bytes: about 432 MB, so the port names
the bound (`maxPayloadDynamic`) as for an image.

The same lidar on `default` with a bound of 1,800,000 bytes is 649 slots of 1,800,104: 1,168,267,496
bytes (1.09 GiB). A depth of 1 (a reader that wants only the newest frame) takes the camera pool to 18
slots, 90.7 MB for mono8. A publisher with no bound is growable: it reserves its pool at its first
slot size (4096 bytes, or the policy's `initialPayload`), and its later segments are never checked.
Name the bound.

/dev/shm: a domain's pools are files in `/dev/shm`, and a write past its free space stops the
process with SIGBUS. The sum of the pools of its topics must fit, with room for the rest of the system;
in a container, `shm_size` is that sum and more. At start on Linux, a publisher whose pool exceeds the
free space logs `may need <n> bytes of shared memory` (and refuses in a bounded deployment), and one
that takes more than half of `/dev/shm` warns with the share. A growable publisher is not checked.

Bounded deployment: with `HYPHA_BOUNDED_MEMORY=1` every pool is fixed at creation. A growable
publisher is refused with `ResourceLimit` (`advertise` throws, a cycle fails `start()`), and on Linux
so is a bounded one whose full pool does not fit the free space of `/dev/shm`. hypha's own topics are
bounded: `/clock` and `/clock_progress` by their size, `~/state` and `~/introspection` by `reportQos`
(64 KiB, 18 slots: 1.2 MB a publisher) and `/tf` and `/tf_static` by `tfQos` (16 KiB, 1193 slots:
19.7 MB a publisher). A message above its bound is `TooLarge` and never grown: a `~/state` above it
is counted and warned once a second, as `publishOrWarn`; a `~/introspection` above it stops the start;
a TF broadcaster's `send()` returns false. So every application publisher of a variable-size type
names `maxPayloadDynamic` or a policy bound; `hypha_ros_bridge`, `hypha intercept` and a `hypha play`
of a recording without a message index publish growable topics and are refused there.

A deeper queue, such as an IMU at `maxDepth = 200`:
[ros1-migration-guide.md](../ros1-migration-guide/application-node.md#105-queue-depth). Pool size and start order:
[engineering-traps.md](../engineering-traps.md); overflow and frame checks:
[interface-specification.md](../interface-specification/runtime.md#service-limits-and-wildcards). Reference:
`<hypha/qos.h>`, and `<hypha/status.h>` for `Status`, `require()` and `ConfigError`.
