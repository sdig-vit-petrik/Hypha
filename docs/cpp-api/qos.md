# C++ API: Queues and payload bounds

Part of the [C++ API guide](../cpp-api.md) (sections 7). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 7. Queues and payload bounds

Every topic has one stream shape, as in ROS Noetic. No endpoint configures a topic's service.

- A stream admits at most 64 publishers and 64 subscribers. A stream is one type, or one version of
  a type, on a topic name (section 5). The 65th publisher or subscriber is refused with
  `ResourceLimit`, and the log names the topic and the limit: `advertise` and `subscribe` throw, a
  cycle fails `start()`.
- Every subscriber is equal. Tools, bridges, the recorder and the player are ordinary subscribers.
  A subscriber may open a topic before its publisher, so the start order of nodes and tools does not
  matter.
- Each subscriber has its own queue of 1 to 256 samples, 32 by default. `hypha::queueSize(n)` sets
  it on `Node::subscribe` and on a `Latest` port (ROS's `queue_size`), `hypha::perStep(n)` on an
  `Arrivals` port, and the `depth` argument on `hypha::subscribeRawOfType`. A queue above 256 is
  `InvalidArgument`: `subscribe` throws, a cycle fails `start()`. A full queue drops its oldest
  sample, and a publisher never waits.
- A `Latest` port reads the newest sample whatever its queue, so the default suits most ports.
  `queueSize(1)` is enough on host time: an older sample is superseded, not lost, and no counter
  grows. Set it when the messages are large (section 7.1).
- A queue holds at most 64 MiB of samples in one publisher's port: a queue of `n` is held to
  `max(1, 64 MiB / sample)` samples, where a sample is the message bound plus 56 bytes, rounded up to
  8. A full held queue drops its oldest sample and counts it in `loss.sequence`, as any full queue.
  The publisher logs once per depth and slot size that a queue of `n` is held to `m` in slots of
  its size.
- `hypha::latched` keeps a publisher's last message for a late subscriber. The latched sample
  reaches only the subscriber that joined, so a join adds no `notNewer` rejection at a connected
  subscriber.
- `hypha::maxPayloadDynamic(bytes)` bounds the largest message, in serialized bytes, of a type whose
  size varies. `Publisher::publish()` refuses a larger message with `TooLarge` and does not send it.
  In a cycle, `Output::send()` of a larger message fails the step and ends the run
  ([cycles.md](../execution-model/cycles.md) §6.3); `Output::loan()` refuses one without failing the
  step. Without the bound, a variable-size publisher is growable (section 7.1). A fixed-size type is
  bounded to its encoded size.
- Replay: on simulated time a sample a queue drops fails the run (`SequenceGap`, "replay not
  faithful"). A node drains its inputs on every `/clock`, so under `hypha play` a queue holds one
  chunk, which the player splits to fit, so a short queue gives a replay with more, smaller chunks.
  With a simulator as the clock driver, the queue must hold what one of its steps sends. An `Arrivals` port needs a `perStep()` of what the topic
  sends in one period of its cycle (`replay-flow-control.md` §6.7).
- Shared topics: each port that reads a topic opens its own subscriber, with its own queue and
  its own chunk in each publisher's port (`cycles.md`, "Ports on one topic").
- Subscriber state: `sub.state()` returns a `hypha::InputState`. `loss.sequence` counts frames lost
  before they were read, but not those of a publisher that died and was reclaimed (within about
  5 s) while they were queued in chunks the subscriber had not mapped: those are dropped
  uncounted, and the no-publisher warning and the input's silence limit report the loss. A queue overflow adds to it. A loss before a publisher's first accepted
  frame counts only when the publisher came after the subscriber (`communication-integrity.md` §3).
  `sub.missingSequences()` reads it. `transport.notNewer` counts frames that arrived and were refused
  as not newer (a lost frame raises `loss.sequence`, not `notNewer`). `invalidFrame`,
  `corruptPayload` and `schemaMismatch` count the other refusals. It reads from any thread while the node runs and gives zeros
  for a disabled subscriber. A `RawSubscriber` has the same two calls; a cycle port has neither.

### 7.1 Sizing the pool of a large message

The limits are ceilings, not reservations. A publisher's port holds the slots its current
subscribers need:

```text
slots = sum over subscribers of (queue + 2) + 1 + loans
bytes = slots x (message + 56, rounded up to a multiple of 8)
```

The queue is the one held to 64 MiB (section 7). The 2 are the samples a subscriber holds at once (a
callback, or a kept sample). The 1 is the latch. The loans are 2 by default, at most 64. `qos::port_bytes` computes them in Rust. The port also holds one
region of 8 KiB on 4 KiB pages for each admitted subscriber. A publisher with no subscriber holds
its latch and loans alone: 3 slots.

A port is chunks, and grows by adding one: mapped memory never moves, and a reader keeps its queue,
its queued samples and the samples it holds. When a subscriber joins, the publisher makes a chunk of
that subscriber's queue plus 2 and its region, both reserved whole in `/dev/shm` or neither, then
admits it, at its next loan or at the housekeeping of its node's running `WaitSet`. A send never
admits. A subscriber that leaves gives its chunk back at the publisher's next housekeeping. When
`/dev/shm` is full, or the system refuses a mapping, a join waits; it never stops a send to a
subscriber the publisher admitted. The rules, the retries and the sizing of a container's memory
limit are in `docs/architecture/shm-transport.md` §6.5.

Frames a publisher sends before it admits a subscriber do not reach that subscriber, and they are
not counted as loss. The admission is at once, unless the reservation is refused. To receive the
first frames, wait until the subscriber's `InputState.transport.waitingPublishers` is 0 before the
publisher starts (`docs/architecture/shm-transport.md` §6.5). The same counter shows a join that
waits, and the subscriber logs one warning after 2 s naming the publisher's node. A subscriber that
cannot map a chunk fails its receives with `ResourceLimit` and tries again each second; what it
misses meanwhile counts in `loss.sequence`.

A large message needs a payload bound and short queues:

1. Compute the message size. `hypha::serializedSize(head, n)` (`hypha/message_size.h`) is the size
   of a message whose single array holds `n` bytes. `head` names the other fields (`frame_id`,
   `encoding`, a cloud's `fields`); its array is not read, so leave it empty. For a cloud of varying
   size, `n` is the largest point count you accept times `point_step`. A larger cloud is `TooLarge`,
   which ends the node when a cycle sends it: check the size of a cloud that may be larger.
2. Bound the publisher with that size, and give each reader the queue it needs. The three lines
   are one publisher and its two kinds of reader:

   ```cpp
   hypha::Output<sensor_msgs::Image> image{*this, "image", hypha::maxPayloadDynamic(bound)};
   hypha::Latest<sensor_msgs::Image> newest{*this, "image", hypha::queueSize(1)};
   auto frames = node.subscribe<sensor_msgs::Image>("image", onFrame, hypha::queueSize(2));
   ```

3. Check the cost with `hypha topic pool` ([tools/observing.md](../tools/observing.md)).

| Topic | Message | Readers and queue | Slots of one port |
|---|---|---|---|
| 5 MP mono8 camera, 2592 x 1944 | `serializedSize(head, 5'038'848)` = 5,038,896 | 2 of 2: 11 slots of 5,038,952 | 55,428,472 bytes (52.9 MiB) |
| 5 MP rgb8 camera, 3 bytes a pixel | `serializedSize(head, 15'116'544)` = 15,116,591 | 2 of 2: 11 slots of 15,116,648 | 166,283,128 bytes (158.6 MiB) |
| 64,000-point lidar, 26 bytes a point | `serializedSize(head, 64'000 * 26)` = 1,664,156 | 2 of 3: 13 slots of 1,664,216 | 21,634,808 bytes (20.6 MiB) |

The same camera read by one `Latest` port, with the default queue of 32, has that queue held to 13
samples (64 MiB): 18 slots, 86.5 MiB. With `queueSize(1)` it is 6 slots, 28.8 MiB. `hypha topic pool` prints what the port maps and reserves
exactly, with the page rounding of each chunk.

A growable publisher starts at a slot size of 4096 bytes. A loan that does not fit adds one chunk
of the next power of two that fits, for the latch, the loans and every admitted queue; the old
chunks go once drained. A growth `/dev/shm` refuses fails that loan (`ResourceLimit`). Name the bound.

Every bounded publisher whose port is a megabyte or more logs it at start: `topic '/image'
publisher port: <n> slots of <b> bytes, <t> bytes of shared memory for <k> subscribers; each
subscriber's queue is reserved when it is admitted; 2 loans`. With no subscriber yet, `<k>
subscribers` reads `one subscriber of the default queue (it has none yet)`.

`/dev/shm`: a domain's ports are files in `/dev/shm`, each chunk reserved whole when it is made. A
publisher whose base chunk finds no room is refused with `ResourceLimit`; a subscriber whose queue
finds none waits; no write raises SIGBUS. The sum of the full pools of a domain's topics must fit,
with room for the rest of the system. In a container, `shm_size` is that sum and more. At start on
Linux, a bounded publisher whose full pool exceeds the free space warns `needs <n> bytes of shared
memory`, and one that takes more than half of `/dev/shm` warns with the share.

`HYPHA_MLOCK=1` locks a page when it is first touched, but the kernel counts each mapping in full
against `RLIMIT_MEMLOCK`. A port sized for its current subscribers locks less than the worst case
([features.md](../features.md), "Memory locking of a node").

hypha's own topics are bounded: `/clock` and `/clock_progress` by their size, and `~/state` to
64 KiB. A `~/state` above it is counted and warned once a second.

A deeper queue, such as an IMU at `queueSize(200)`:
[ros1-migration-guide.md](../ros1-migration-guide/application-node.md#105-queue-depth). Pool size:
[engineering-traps.md](../engineering-traps.md). Overflow and frame checks:
[interface-specification.md](../interface-specification/runtime.md#service-limits).
Reference: `<hypha/options.h>`, and `<hypha/status.h>` for `Status`, `require()` and `ConfigError`.
