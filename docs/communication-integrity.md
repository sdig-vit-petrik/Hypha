# Communication integrity

Which check of a hypha frame covers which fault, what the receiver does with it,
what the application must still do, and the limits of the design.

Readers: an engineer who integrates hypha nodes and must argue what a receiver
detects, and an engineer who changes the frame checks.

## 1. Status

- hypha is SIL 0 middleware and claims no compliance with IEC 61784-3. This document records
  the design, so that a safety argument made elsewhere can cite facts; how to use hypha in a
  safety function is [safety-manual.md](safety-manual.md).
- The transport is treated as an untrusted channel inside a closed system: every
  process that can reach the shared memory is trusted (a black channel, see
  [requirements-specification.md](requirements-specification.md)). hypha detects
  faults. It does not defend against a deliberate attacker.
- The normative requirements are FSR-09, FSR-10 and FSR-39 of
  [requirements-specification.md](requirements-specification.md). The frame layout
  is in [interface-specification.md](interface-specification/runtime.md#wire-frame), the
  supervision rules in [execution-model/cycles.md](execution-model/cycles.md) §6.4.

## 2. What every frame carries

The publisher seals the header at send. No configuration removes a field or skips
its check.

| Field | Set by | Purpose |
|---|---|---|
| `magic` | library | Frame format version. Another value is refused. |
| `flags` | library | Whether the topic is latched. |
| `schema_hash` | library, from the message MD5 | The message definition the sender used. It also names the frame's stream (section 3). |
| `publisher_id` | library, per publisher instance | Which sender the sequence belongs to. |
| `sequence` | library, at each send | Order of the sender's frames. Wraps to zero. |
| `transport_sent_nanos` | library, host monotonic clock | When the frame was sent. |
| `framework_sent_nanos` | library | The step's time: simulated time, wall time, or a replayer's stamp. |
| `payload_len` | library | The length of the message in bytes. |
| `crc` | library | CRC-32C over every field above and the payload, started from the code of the topic. The topic name is not sent. |

The payload is the ROS 1 serialized message. The library never decodes it.

The CRC-32C is computed in-tree by `hypha_wire::crc32c` (no runtime
dependency): the CPU's CRC-32C instructions fused with carry-less multiplication (PMULL
and optional SHA3 EOR3 on aarch64, PCLMULQDQ on x86_64), chosen at run time, with a
CRC-only fallback and a safe-Rust slice-by-8 table fallback generated at compile time.
Every selectable path gives the standard CRC-32C: `hypha_wire/crc32c_check_value` pins
every path supported by the host, including the software table, to the published check
values and to `crc32c` 0.6.8, so frames of either build verify in the other.

The code costs one read of the payload at each end: the publisher's at each send, and
each subscriber endpoint's at each frame it takes. Two subscribers of one topic in one
process each verify the frame. A cycle input verifies a frame when it drains it and
decodes it later from its history with no second pass.

On an Apple M1 Pro (macOS, release build, `cargo bench -p hypha_wire --bench integrity`)
the code of a 15 MiB payload read from memory takes 0.33 ms, less than a `memcpy` of
it (0.39 ms), and that of a 64-byte message 18 ns. Linux aarch64 on the same machine
takes the same path and, measured in a container under heavy load, about half the time of
a `memcpy` of the payload. x86_64 is not measured.

## 3. Faults and the check that covers each

The fault list is the communication errors of IEC 61784-3. "Refused" means the frame never reaches the
application and a counter of the subscriber grows. The counters are
`transport` of `hypha_subscriber_state`; C++ reads them with `Subscriber::state()` and
`Subscriber::missingSequences()`, Rust with `RawSubscriber::state().read()`.

| Fault | Check | Receiver | Seen as |
|---|---|---|---|
| Corruption | CRC-32C over header and payload | Refused | `corrupt_payload` |
| Unknown frame | `magic` | Refused | `invalid_frame` |
| Truncated frame | `payload_len` against the bytes that arrived | Refused | `corrupt_payload` |
| Wrong message definition: a frame whose `schema_hash` is not its stream's | `schema_hash` against the subscription | Refused | `schema_mismatch` |
| Repetition | `sequence` equal to the last accepted of that publisher | Refused | `not_newer` |
| Re-sequencing | `sequence` older than the last accepted | Refused | `not_newer` |
| Deletion | `sequence` jumps forward | Accepted; the skipped values are counted | `loss.sequence`, `missingSequences()` |
| Delay | age from `transport_sent_nanos`, on the one monotonic clock of the host | A cycle input older than `silence_ms` is stale and not usable | `stale()`, `age_rejections_total`, `~/state` |
| Send time in the future | `transport_sent_nanos` later than the capture clock | Accepted by the transport. A cycle input does not deliver it and is not usable: `Stale` | `stale()`, `~/state` |
| Sender stopped | no frame within `silence_ms` | The cycle input turns stale | `stale()`, `~/state` |
| Relayed source stopped while its relay sends | a life sign in the payload, `setAlive()` with `stagnation_ms` | The cycle input turns stagnant | `stagnant()`, `~/state` |
| Wrong address: a frame reaches a subscriber of another topic | the CRC starts from the code of the topic | Refused | `corrupt_payload` |
| Insertion, masquerade by a process of the domain that publishes on the topic | none | Accepted | — |

Notes:

- A topic name carries one **stream** for each schema (topic name overloading): the
  publishers of one MD5 send on the stream of that MD5, and a subscriber that names an
  MD5 reads that stream alone ([interface-specification.md](interface-specification/runtime.md#streams)).
  A frame of another message type, or of another version of the same type, is on another
  stream: it never reaches the subscriber, so it is no fault and no counter grows. A
  frame that does reach it with another `schema_hash` came from a sender that stamped a
  schema other than its stream's, and is a `schema_mismatch`. A subscriber whose own
  stream has no publisher logs that after its no-publisher delay (cpp-api.md §5), and its
  input is marked by input supervision. `hypha topic list -v` and `hypha top` name the
  other definitions of a topic from their own listing of the bus.
- Each check covers its own faults, and none stands in for another. The CRC says
  nothing about order, and the sequence nothing about age. The transport does not judge
  the send time: age and a stamp from the future are for input supervision.
- A payload that does not change is not a fault. A periodic sender may publish the
  same value for ever; its sequence advances and its frames are current.
- The sequence is tracked for each publisher. The first frame of a publisher is
  accepted as it is. A publisher that restarts is a new publisher. A sequence half the
  range or more ahead is refused as not newer.
- The first frame of a publisher has sequence 1. When the first frame that arrives has a higher
  sequence, the earlier ones are counted as lost or not (section 3.1).
- Under simulated time (development only) a cycle input that loses a sample fails the
  run: a transport gap, or a history eviction of a sample the input still needed; for a
  `Latest` input, an evicted sample that a newer one supersedes is no loss. A
  replay that lost data is not faithful. A queued input's `perStep` drops the oldest
  samples of a step on purpose: counted in `work_limit_drops_total`, no failure.
- A replay in the lockstep adds rules of its own (section 3.2).
- A frame is bound to its topic, not to its sender: a trusted process that publishes
  the right message type on a topic is accepted. The deployment's access control is
  the measure against that.

### 3.1 Frames lost before the first one

Right after its port exists, a subscriber lists the publishers of its stream
([engineering-traps.md](engineering-traps.md), the creation order). The list decides what a first
frame with sequence `n` means:

| The publisher | Meaning | Counted |
|---|---|---|
| Is not on the list, and is registered when its first frame arrives | It came after the subscriber, so the subscriber should have received every frame | `n - 1` lost frames, on host time and on simulated time |
| Is on the list | It may have sent before the subscriber existed | Nothing |
| Is not on the list, and is no longer registered | It may have left before the list was made | Nothing |

- A publisher admits new subscribers before each send. A publisher that came after the subscriber
  has therefore sent it every frame, unless the system refused the admission (FM-113). The frames
  sent until the admission succeeds count as lost too: the subscriber was there and did not get them.
- The frames before the first one of a listed publisher are those that a late joiner missed
  (`sent_before_first`).
- A subscriber remembers at most 4096 publishers (`MAX_TRACKED_PUBLISHERS`). Past that it forgets
  one, and from then on it counts no frame lost before a first one. It still counts every other
  loss. This happens, for example, when a node on the topic restarts 4096 times.

### 3.2 Frames lost in a replay

This section is about development. Simulated time is not used in operation (AoU-17).

A participant drains its cycle inputs before it acknowledges each `/clock`
([replay-flow-control.md](replay-flow-control.md) §4.2, §6.7). On two kinds of topic no frame is
lost to a full queue, and no first frame is lost:

- A topic that only the player publishes, at a participant that the player waits for. The player
  splits its data to fit the queue.
- A topic that only a clock driver publishes, as long as the outputs of one driver step fit the
  queue. Nothing limits these outputs.

On other topics a frame lost before the first one is counted when the publisher came after the
subscriber (section 3.1). It then fails the replay, as any loss does. When the publisher existed
before the subscriber, the loss is not detected in these cases:

- The topic has another publisher, and the frame is from that one.
- The sender does not wait for the participant. This holds for a node with only plain callbacks,
  a node not yet heard in the first chunk without `--nodes`, a `WaitSet` that has not reported
  yet, and the open loop.
- The subscription is a plain callback, which is not drained before the node reports.
- The frame was sent before the first turn of the participant.
- The run is on host time.

The player creates its publishers when it starts, before the start barrier. A participant that
subscribed before the player started counts the first frames of the player that it lost. One that
subscribed later does not.

## 4. What the application must do

The library detects; the application decides what a detected fault means.

1. Give every input that counts for health a `silence_ms`. A plain `hypha::Node`
   subscriber has no age limit: its callback stores the newest message, and the node
   judges its age itself.
2. Read the verdict before the value: `usable()` or `*port` of a cycle input. A
   stale input keeps its last value in `lastKnown()`; using it is a decision of the
   step, not a default.
3. Declare a life sign with `setAlive()` only for data that reaches hypha through a
   relay (a device driver, the ROS bridge, a gateway). Between hypha cycles the
   frame sequence and `silence_ms` already show a sender that stopped.
4. Size the queue for the traffic (`hypha::queueSize(n)` or `perStep(n)`, 1 to 256). A queue that
   overflows loses frames; the loss is counted, not prevented.
5. Watch the counters in operation: `~/state` of each node, and the subscriber
   counters. A counter that grows is a finding even while the outputs look right.
6. Do not carry a second age limit or sequence check in the node. One limit for one
   fact: two limits drift apart.

## 5. Limits

- No source authentication: the CRC binds a frame to its topic, not to a sender or a
  topology (section 3). Two topic names share a topic code with a probability of
  2^-32; the schema hash must then match as well for a misdirected frame to pass.
- No inhibit after repeated corruption. Every refused frame is independent.
- No acceptance window: a forward jump of any size below half the sequence range is
  a counted loss, not an error.
- The first frame of a publisher that existed when the subscriber was created is
  trusted, and a loss before it is not counted: the subscriber cannot tell it from the
  frames a late joiner missed (section 3.1). A publisher that came after the subscriber
  has its first frames counted. A replay in the lockstep prevents the loss on some topics
  (section 3.2).
- A 32-bit CRC does not detect every corruption. Random corruption of a frame
  passes with a probability of about 2^-32.
- Which bit errors the checksum is certain to detect depends on the length it covers: the header
  fields and the payload (the table below).
- A plain subscriber is not supervised: silence and the life sign exist for cycle
  inputs only.
- The checks cover the path between hypha endpoints on one host. Data that leaves
  through a bridge or a gateway is covered by that component's own protocol.

What CRC-32C (polynomial 0x1EDC6F41) is certain to detect:

| Length covered | Errors detected for certain |
|---|---|
| Up to 177 bits | Up to 7 wrong bits |
| Up to 5,243 bits (655 bytes) | Up to 5 wrong bits |
| Up to 2,147,483,615 bits (about 256 MiB) | Up to 3 wrong bits |
| Any length | Every odd number of wrong bits, because the polynomial has the factor x+1 |

A payload can be longer than 256 MiB: `hypha_wire::MAX_PAYLOAD_LEN` is 4 GiB minus 1 byte. The
source is P. Koopman, CRC polynomial zoo, `0x8f6e37a0`
(users.ece.cmu.edu/~koopman/crc/c32/0x8f6e37a0_len.txt). The integrator calculates the residual
error rate from these figures, the bit error rate and the frame length (AoU-09).

## 6. References

- IEC 61508:2010, Functional safety of electrical/electronic/programmable electronic
  safety-related systems (background).
- IEC 61784-3, Functional safety fieldbuses: the communication errors and the black
  channel (background).
