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
  supervision rules in [execution-model.md](execution-model.md) §6.4.

## 2. What every frame carries

The publisher seals the header at send. No configuration removes a field or skips
its check.

| Field | Set by | Purpose |
|---|---|---|
| `magic` | library | Frame format version. Another value is refused. |
| `schema_hash` | library, from the message MD5 | The message definition the sender used. It also names the frame's stream (section 3). |
| `publisher_id` | library, per publisher instance | Which sender the sequence belongs to. |
| `sequence` | library, at each send | Order of the sender's frames. Wraps to zero. |
| `transport_sent_nanos` | library, host monotonic clock | When the frame was sent. |
| `framework_sent_nanos` | library | The step's time: simulated time, wall time, or a replayer's stamp. |
| `crc` | library | CRC-32C over every field above and the payload, started from the code of the topic. The topic name is not sent. |

The payload is the ROS 1 serialized message. The library never decodes it.

The CRC-32C is computed in-tree by `hypha_wire::crc32c` (#568, zero runtime
dependencies): the CPU's CRC-32C instructions fused with carry-less multiplication (PMULL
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
`transport` of `hypha_subscriber_state`; C++ reads them with `state()` of an input port, or
`testing::Subscriber::state()` and `missingSequences()` in a test, Rust with `RawSubscriber::state().read()`.

| Fault | Check | Receiver | Seen as |
|---|---|---|---|
| Corruption | CRC-32C over header and payload | Refused | `corrupt_payload` |
| Unknown or truncated frame | `magic`, sizes | Refused | `invalid_frame` |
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
- A publisher's first frame has sequence 1. What a subscriber may count before it depends on
  whether the publisher existed when the subscriber was created:
  - Right after its port on a stream exists, the subscriber lists the stream's publisher ports.
  - A port that is not on that list and is still registered at its first frame registered after
    the subscriber. Publishers update their connections before each send, so none of its frames
    predates the subscriber: it owed the subscriber every frame, and a first frame of `n` counts
    `n - 1` lost frames, on host and on simulated time.
  - A port that was listed may have sent before the subscriber existed. A loss before its first
    frame is not counted; those frames are what a late joiner missed (`sent_before_first`). A port
    that is not listed and no longer registered may have left before the listing, and counts as one
    that may have sent before (engineering-traps.md, the creation order). In the queue the two cases
    look alike; only the list tells them apart.
  - A subscriber tracks at most `MAX_TRACKED_PUBLISHERS` (4096) publishers. Past that it forgets one
    and, for the rest of its life, counts no first frame as lost, since the publisher of one may be
    the forgotten one. A subscription that outlives 4096 publishers (a node restarting 4096 times on
    its topic) loses this count and keeps every other.
- Under simulated time (development only) a cycle input that loses a sample fails the
  run: a transport gap, or a history eviction of a sample the input still needed; for a
  `Latest` input, an evicted sample that a newer one supersedes is no loss. A
  replay that lost data is not faithful. A queued input's `perStep` drops the oldest
  samples of a step on purpose: counted in `work_limit_drops_total`, no failure.
- In the replay lockstep a participant drains its cycle inputs before it acknowledges each
  `/clock` ([replay-flow-control.md](replay-flow-control.md) §4.2, §6.7).
  - A queue of a topic only the player publishes does not overflow at an input of a participant the
    player waits for: the player splits its chunks to fit the queue. A topic only a clock driver
    publishes holds the outputs of one driver step, which nothing bounds; it does not overflow while
    they fit. On these paths the loss of a publisher's first frames cannot happen.
  - Elsewhere such a loss is counted when the publisher came after the subscriber (above), and fails
    the replay as any loss does.
  - For a publisher that existed before the subscriber it stays undetectable: on a topic with another
    publisher, for that publisher's frames; at a participant the sender does not wait for (a node with
    only plain callbacks, as a Rust tool or a test's `testing::Bus` has, a node not yet heard in the first chunk without `--nodes`, a `WaitSet` that
    has not reported yet, the open loop); at any node's plain callback subscriptions, which are not
    drained before its report; for frames sent before the participant's first turn; and on host time.
  - The player opens its publishers at start, before the start barrier: a participant that subscribed
    before the player started has the player's first frames counted, one that started after has not.
- A frame is bound to its topic, not to its sender: a trusted process that publishes
  the right message type on a topic is accepted. The deployment's access control is
  the measure against that.

## 4. What the application must do

The library detects; the application decides what a detected fault means.

1. Give every input that counts for health a `silence_ms`. A plain subscriber
   (`testing::Subscriber`, the Rust SDK's) has no age limit: its callback stores the newest
   message, and the node judges its age itself.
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
  frames a late joiner missed (section 3). A publisher that came after the subscriber
  has its first frames counted. The replay lockstep prevents the loss on the paths of
  section 3.
- A 32-bit CRC does not detect every corruption. Random corruption of a frame
  passes with a probability of about 2^-32.
- The Hamming distance of CRC-32C (polynomial 0x1EDC6F41) depends on the length the
  code covers: the header fields and the payload. It detects every error of up to 5 bits
  in at most 5,243 bits (655 bytes), every error of up to 7 bits in at most 177 bits, and
  every error of up to 3 bits up to 2,147,483,615 bits (about 256 MiB). A payload may be
  longer (`hypha_wire::MAX_PAYLOAD_LEN` is 4 GiB); above that length only errors of an
  odd number of bits are certain to be detected. Every error of an odd number of bits is detected,
  because the polynomial has the factor x+1. Source: P. Koopman, CRC polynomial zoo,
  `0x8f6e37a0` (users.ece.cmu.edu/~koopman/crc/c32/0x8f6e37a0_len.txt). The residual
  error rate of a given bit error rate and frame length follows from these figures and
  is the integrator's (AoU-09).
- A plain subscriber is not supervised: silence and the life sign exist for cycle
  inputs only.
- The checks cover the path between hypha endpoints on one host. Data that leaves
  through a bridge or a gateway is covered by that component's own protocol.

## 6. References

- IEC 61508:2010, Functional safety of electrical/electronic/programmable electronic
  safety-related systems (background).
- IEC 61784-3, Functional safety fieldbuses: the communication errors and the black
  channel (background).
