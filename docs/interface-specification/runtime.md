# C ABI specification: clocks, counters, streams, wire and threading

Part of [C ABI specification](../interface-specification.md).

## Clocks and send times

Two clocks drive the framework, and the split is deliberate:

| Framework time (`/clock` under simulated time) | Host monotonic time |
|---|---|
| `hypha_waitset_attach_timer` under simulated time | `hypha_waitset_attach_timer` on host time |
| | `hypha_waitset_next` limits |
| | schema-lookup timeouts |
| | transport age and slow-callback measurement |

A transport timeout detects a fault in the transport or in a peer. A paused
`/clock` must not suspend that detection, and playback faster than real time
must not make a healthy peer look late, so every transport timeout counts
host time.

Every frame carries two send times (see [Wire frame](#wire-frame)), which
`HyphaSampleIdentity` reports. The **transport send time** is the host monotonic
time of the send; a `WaitSet` sample item also reports the age it measured
(`HyphaDelivery.transport_age_nanos`).
The **framework send time** is simulated time on a sim-time node, wall time
otherwise, or the value a replayer passed to `hypha_loan_send`. Every frame a cycle
step sends carries the step's time: a send without a value reads framework time on the
sending thread, which outside a step is the clock. Values from different clock sources are not
comparable. On simulated time a replay cycle ages each input by the framework send
time: a step at deadline `D` admits the samples sent before `D`, and their age is `D`
minus the framework send time. Any other cycle ages inputs by the transport send time.

An input binding's silence limit decides, below the ABI, whether a retained value is
still usable; it reaches the binding only through `hypha_cycle_bind_input_supervision`.
Subscribers do not reject frames by age. A cycle judges its bindings at one instant on
the host monotonic clock that `hypha_clock_steady_now_nanos` reads: `NeverArrived`
before the first frame, `Usable` inside the limit, and `Stale` after it or when the
frame was sent after that instant. A binding without a limit never expires. Node
health judges the same bindings with the same rule, so no SDK keeps an age rule of
its own.

## Counters

A C or C++ program reads a cycle's counters with `hypha_cycle_state` (`Cycle::health()`),
its input and log counters in its `~/state` record (`hypha_node_state`,
`hypha::nodeState()`) and a subscriber's with `hypha_subscriber_state`. The Rust SDK
reads a subscriber's with `RawSubscriber::state().read()`. The node's callback counts
reach a program only as log lines (#510).

`hypha_subscriber_state` writes the state of a subscriber as one `HyphaInputState` struct,
owned by the caller, so the C, C++ and Rust numbers cannot differ. The caller sets its
first field, `size`, to `sizeof(HyphaInputState)`; the library checks it exactly and
refuses any other value with `InvalidArgument`. Any thread may read it, also during a run
that dispatches the subscriber. A subscriber has no capture: `has_capture` and
`age_rejections` are 0. `loss` counts the samples the subscriber never delivered, by cause;
for a subscriber only `loss.sequence` is nonzero, the frames it lost before it read them.
`transport` holds the eight transport fields, one `uint64_t` each. `transport.not_newer`
counts refused duplicate or reordered frames; a lost frame is counted in `loss.sequence`.
`loan_budget` is the effective
per-subscriber budget of owning samples, or for a subscriber a `WaitSet` dispatches, of
deliveries its callbacks keep (1); `loan_held` is the number of samples the subscriber
holds; `loan_refused` counts receives, or keeps of a delivery, refused because the budget
was full; `waiting_publishers` is the number of live publishers of the subscriber's streams that
have not admitted it yet (a state, not a counter): its stream from each starts at admission
([architecture/shm-transport.md](../architecture/shm-transport.md) §6.5).

`hypha_cycle_state(cycle, head, inputs, capacity)` writes the state of a cycle as of its last
finished step: a `HyphaCycleState` head and one `HyphaInputState` per input. Any thread may
call it, also during a run. The caller owns both and sets the `size` of the head and of each
entry exactly as for a subscriber. The head holds `input_count` and the cycle's counters
(`health`). `inputs[i]` is the input the caller bound with index `i`; it has no name, and
`~/state` names the inputs. An entry has `has_capture` 1 after its cycle's first step, and its
`capture` holds the `HYPHA_CYCLE_VERDICT_*` verdict, the `stagnant` and `late` flags, `ok`,
the age and the held sample. `late` is set when no sample came within the silence limit, also for an
input that never arrived and has passed its limit; it is 0 for an input with no limit.
`loss`, `age_rejections` and `transport` are those of `hypha_subscriber_state`, with the loss
by cause of the cycle input. `inputs` may be null only with a `capacity` of 0. When `capacity`
is below `input_count`, the call returns `TooLarge`, sets `head->input_count` and writes
nothing else: call again with room for that many. Any wrong `size` is `InvalidArgument`,
and nothing is written.

## Service limits and wildcards

Every stream has one shape (`hypha_core::port::qos`), and no endpoint configures it. A
stream admits 64 publishers (`MAX_PUBLISHERS`) and 64 subscribers (`MAX_SUBSCRIBERS`). Each
subscriber asks for its own queue of 1 to 256 samples (`MAX_QUEUE`); 0 asks for the default,
32 (`DEFAULT_QUEUE`). `hypha_sdk` re-exports the four constants. The 65th publisher or
subscriber is refused with `ResourceLimit`, and a log line names the topic and the limit. A
queue above 256 is `InvalidArgument`, and `hypha_last_error` says `a queue of <n> samples is
refused`. The limits are ceilings, not reservations: a publisher's port holds a chunk for each
current subscriber and adds one when another joins
([architecture/shm-transport.md](../architecture/shm-transport.md) §6.5). A stream has the
same shape whatever the start order.

The domain is a directory: `/dev/shm/hypha-<domain>`, or `/tmp/hypha-<domain>` on macOS.
`HYPHA_DOMAIN` selects it, in every process, whatever the working directory. No host
configuration file is read.

A node that starts reclaims the dead nodes that have its own name, the runs a crash or a
kill ended, and every dead CLI tool node (`_hyphacli_<tool>`). The dead node of an
application stays listed as dead until then, so the tools show it, and keeps its ports;
`hypha clean` removes a stopped domain.

Every subscriber is equal. Monitoring tools and bridges are ordinary subscribers and take
one of the 64 subscriber slots each. A subscriber may open a topic before its publisher.

| Limit | Domain value | Note |
|---|---|---|
| `MAX_QUEUE` / `DEFAULT_QUEUE` | 256 / 32 | The deepest subscriber queue, and the queue of a subscriber that sets none |
| `MAX_BORROWED_SAMPLES` | 2 | hypha copies a sample and releases it at once |
| `MAX_SUBSCRIBERS` / `MAX_PUBLISHERS` | 64 / 64 | The endpoints of every stream, framework topics included |
| `HISTORY_SIZE` | 1 | The ROS 1 latch: the last sample of each publisher |
| `MAX_QUEUE_BYTES` | 64 MiB | The samples one queue holds in one publisher port: a queue of `n` is held to `max(1, 64 MiB / sample)`, with one warning per admission |
| `MAX_LOANED_SAMPLES` | 64 | The loans one publisher may hold; more is `ResourceLimit` |
| Overflow | oldest dropped | A full ring drops its oldest sample; a publisher never blocks |
| Payload allocation | bounded or growable | A bounded publisher has its payload limit; a growable one adds a chunk of the next power of two that fits when a loan does not fit |

A framework topic (`/clock`, `/clock_progress`) has the same shape: every node that subscribes
`/clock` or reports on `/clock_progress` counts against its 64. After an upgrade run `hypha clean`
with the domain stopped: an endpoint that meets a segment of another build is refused with
`Backend` (status 6), and the log names the segment and `hypha clean`. A process of
abi.revision 44 and one of 46 cannot share a domain.

A wildcard subscriber attaches only to streams that already exist: of each topic its
pattern matches, the stream of its MD5, or every stream of the topic when it names none.
It never creates one. It joins a matching stream created later at a receive after the
registry epoch moved, and matches the pattern at no other receive: matching lists every
stream on the machine, so the cost grows with the whole machine rather than with the
subscription. A stream that refuses it after creation is logged and skipped. A subscriber
of a topic that names no MD5 reads the streams that exist at creation. The rules are in
`docs/engineering-traps.md`.

The matching rule is `hypha_core::port::topic_matches_pattern`,
which the Rust SDK re-exports as `hypha_sdk::topic_matches_pattern`, so a node that lists
topics itself selects the same set; the C ABI carries no copy of it.

## Streams

A topic name carries one **stream** for each schema hash (topic name overloading, #209):
the first eight bytes of the MD5, the `schema_hash` of the frame header. A stream is named
`<topic without its leading />@<schema hash in 16 lower-case hex digits>` (its service
name) and has a control segment and one segment for each publisher
([architecture/shm-transport.md](../architecture/shm-transport.md) §4). So each stream has its own limits, its
own subscriber queues and publisher slots, and wakes only its own subscribers.

| Endpoint | Stream |
|---|---|
| Publisher | the stream of its MD5 |
| Subscriber that names an MD5 (every typed C++ endpoint, `subscribeRawOfType`, `subscribe_raw_with_schema`) | the stream of its MD5: a frame of another schema of the topic never reaches it. On a literal topic it creates the stream when no publisher has |
| Subscriber that names no MD5 (`subscribe_raw` of `hypha_sdk`, the tools) | every stream of the topic that exists when it is created, woken by a listener on each; it creates none, follows no stream created later, and is `NotAvailable` when the topic has none. A reader that must follow a name through a migration, as the tools do (`docs/tools.md`, "Following streams"), watches the graph event (`BusNode::graph_watch`) and subscribes to each stream by its schema hash (`BusNode::subscribe_raw_stream`), which needs no MD5 and lists nothing; `hypha_sdk::StreamFollower` does both |
| Wildcard subscriber | of each matching topic, the stream of its MD5, or every stream when it names none, and those created later; read every 1 ms |

A topic name is at most 238 bytes after its `/` (`hypha_core::port::MAX_TOPIC_NAME_BYTES`):
a stream's service name adds 17 bytes, and stays within 255. An endpoint that names an MD5
writes its stream's record in a directory named by the whole topic name in hex, so its
name is at most 126 bytes (`MAX_RECORDED_TOPIC_NAME_BYTES`); the transport refuses a
longer one with a line that says so.

The listing of the streams (`list_service_ports` of `hypha_node`, which the tools reach
through `hypha_sdk`) reports each stream with its schema hash and its publisher ports, a dead node's included until a node start reclaims it, so a topic of two schemas is
two entries. The clock driver, which refuses to start while another process publishes
`/clock`, asks each listed `/clock` stream for its publishers whose node is alive. Every endpoint that names an
MD5 writes the record of its stream, `<hex(topic)>/<schema hash>`, after its port exists: its
type, MD5 and definition, or an empty file when it has no definition. The records of a topic
are the list of its streams. A record lives while its stream has a port: the endpoint whose
drop leaves the stream with no publisher and no subscriber removes it, and the topic's
directory once it is empty. A record whose endpoints died stays until a node start in the
domain reclaims a dead node: it then removes every record whose stream is gone. Two message types whose definitions give one MD5 (ROS 1
computes the MD5 from the definition, not the type name) share a stream, as
their bytes are the same. A node of another hypha build does not see a stream it did not
write: two release lines do not share a domain (release-policy.md §2). A listing of the
streams (a wildcard or a subscription without an MD5) that meets streams of such a build
warns once per process: `hypha: <n> streams of another hypha build are in this domain: they
are not visible to this build; run one hypha build per domain`.

Other streams of a topic. A node does not watch the other streams of the topics it
subscribes to. A tool names them from its own listing of the topic's streams, as
`hypha topic list -v` and `hypha top` do; `~/state` carries no list of them (#333).

A subscriber of one stream checks its stream once a second, from the run that drives it.
It reads the stream's publisher ports: no syscall, no open. After its no-publisher delay
without a publisher port it warns once, at most once in 10 s, and again after a
publisher came and went:

```text
hypha: no publisher connected to topic '/odom' in domain '<d>' after 5000 ms; if the publisher runs in another container, check that /dev/shm is shared
```

That is the Linux text. On macOS the end reads `check that /tmp is shared`.

A publisher of another type or MD5 on the topic is on another stream and does not count.
A port that a crashed publisher left counts as a publisher until the transport reclaims its
dead node; the input's silence limit still marks it stale.

## Wire frame

Every publish-subscribe sample uses one fixed format. No topic selects an
optional integrity profile, and no receive path skips the checks. The
transport is treated as an untrusted channel. Every integer is little-endian.

A sample is two parts. The **header** is stored in front of the payload,
in the same slot of the publisher's segment. The **payload** is the message
alone, as ROS 1 serialized bytes, so a payload has no header in front of it.

| Field | Width | Meaning |
|---|---:|---|
| `magic` | 32 bits | Version-specific hypha frame magic |
| `flags` | 32 bits | Bit 0, `FLAG_LATCHED`: a subscriber that joined after the send takes this sample |
| `schema_hash` | 64 bits | First eight bytes of the ROS MD5 digest |
| `publisher_id` | 64 bits | Publisher-instance identifier |
| `sequence` | 64 bits | Per-publisher send sequence. It wraps to zero after the maximum value |
| `transport_sent_nanos` | 64 bits | Host monotonic send time |
| `framework_sent_nanos` | 64 bits | Framework send time: simulated on a sim-time node, wall otherwise, or the value set on the loan |
| `crc` | 32 bits | CRC-32C (Castagnoli) that starts from the topic code and runs over `magic`, `flags`, the five 64-bit fields above in order, `payload_len`, then the payload |
| `payload_len` | 32 bits | The message's bytes: the first `payload_len` bytes of the sample's slice |
| payload | variable | ROS 1 serialized message bytes, the first `payload_len` bytes of the sample's user payload |

The header is 56 bytes with 8-byte alignment, `payload_len` in the four bytes after `crc`
that were the field `reserved` (always 0) before; a compile-time assertion pins the layout. The transport's slice keeps the size the publisher loaned; a
loan shrunk before its send (`hypha_loan_shrink`) sets a shorter `payload_len`, and every
reader takes the first `payload_len` bytes. A frame whose `payload_len` exceeds its slice is
refused as `CorruptPayload`. A payload is at most 4 GiB − 1 bytes; a longer loan is
`TooLarge`.

The magic is `0x3758_4F49` (`IOX7`, 0.4.0, which added `payload_len`). It changes when
the header layout changes, and a receiver refuses any other value: a 0.3.0 frame
(`IOX6`) is `InvalidFrame`, counted as `invalid_frame`. Release 0.2.0 introduced the topic-bound CRC.
It kept the 0.1.0 layout and its magic, so a frame from 0.1.0 fails its CRC and is
refused as `corrupt_payload`: the two release lines do not share a domain.

The topic code is the CRC-32C of the bytes of the topic name. It is the start value
of the frame CRC and is not sent: the publisher takes it from the topic it sends on,
the receiver from the topic the sample arrived on. A frame that reaches a subscriber
of another topic therefore fails its CRC. Two topic names give the same code with a
probability of 2^-32.

The transport sets `FLAG_LATCHED` on every sample of a latched publisher, before
the CRC is computed, so the flag cannot be sent without its integrity code. A
subscriber that joins after a sample was sent receives that sample only when the
flag is set. See the latch in `docs/engineering-traps.md`. The scheduler of a replay sets
the flag on its `/clock` samples and repeats a sample with its first send time
([replay-flow-control.md](../replay-flow-control.md) §4.3).

The publisher seals the header at send, after the caller has finished the
payload. A replay publisher sets the framework send time to the recorded time
before it sends, and the transport send time and CRC are still written at send.
Source time belongs in the payload.

Frame integrity is mandatory on every publish-subscribe frame, with no option to
select it. Before any accessor or callback sees a payload, the receive path refuses a
frame for these conditions:

| Condition | Status |
|---|---|
| Unsupported magic | `InvalidFrame` |
| CRC-32C mismatch: a header field or a payload byte changed, or the frame was sealed for another topic | `CorruptPayload` |
| `payload_len` longer than the sample's slice | `CorruptPayload` |
| Sequence that is not newer than the last one from its publisher | `SequenceGap` |

Every refusal is counted. The subscriber's `transport` counters (`hypha_subscriber_state`)
read the refusals. The forward gaps that the receiver accepts are counted in
`loss.sequence` of the same state.

A publisher never stops for lack of sequence numbers: after the maximum
value the sequence wraps to zero. The receiver therefore measures "newer"
modulo 2^64. A sequence less than 2^63 ahead of the last accepted one is
newer, so the sequence after a wrap is accepted as the next in order. A
duplicate, an older sequence, and a sequence 2^63 or more ahead are refused.

Threat mapping (the communication errors of IEC 61784-3, background reference). The table states
what the code does. It is not a residual-risk argument.

| Threat | Defense | Limit |
|---|---|---|
| Corruption | CRC-32C over the header fields, the latch flag and the payload. | Residual error probability is not assessed. |
| Loss | Sequence counter. | The receiver checks order modulo 2^64, not continuity. A forward gap is accepted. Its count is read as `loss.sequence` of `hypha_subscriber_state`, which misses a loss before the first accepted frame of a publisher that existed when the subscriber was created. |
| Duplication | Per-publisher sequence. | A repeated or older sequence from a known publisher is refused. A subscription tracks the 4096 publishers that sent most recently, so its memory stays bounded while publishers restart for years. A publisher that stayed silent while 4096 others sent is forgotten, and its next frame is accepted as its first. |
| Insertion, wrong address | Publisher id and sequence are inside the CRC, and the CRC starts from the topic code: a frame of another topic is refused. | No publisher allow-list and no authentication. Two topics share a code with a probability of 2^-32. |
| Delay | Host monotonic send time and each input binding's maximum age at capture. | Transport age only. Both ends must share one host. |
| Masquerading | A frame must be sealed for the topic it arrives on. | A CRC is not authentication: a process of the domain that publishes on the topic is accepted. |

## Logging engine

The engine behind `hypha_log_*` and the C++ `HYPHA_LOG_*` macros. It has no thread and
no user-space buffer; each line is written on the thread that logs.

- `[log]` table: node creation applies it before the transport starts. It refuses
  with `InvalidArgument`, and one line on standard error naming the file, table and
  key, an unknown table or key, a wrong type, an unknown level, a sink with no or an
  empty `path`, `rotation_mb` (1 to 1024), `rotation_count` (1 to 100) or
  `slow_callback_ms` (0 to 3600000) out of range,
  two enabled sinks on one absolute path, an invalid module name, or a sink file that
  cannot be created or opened. It gives `InvalidState` when another process holds a
  sink's lock or the process already has another configuration. A refused table
  changes nothing. Node creations that overlap are serialised. Lines written before a
  node applies its table use the default (console on at `trace`, level `debug`, no
  file) and are not routed again. A `[log.module.<name>]` entry for a name that never
  registers is not detected.
- `slow_callback_ms`: a key of `[log]` that the node reads, not the engine: it is the
  budget of every callback of that node (0: no warning line), and two nodes of one process
  may differ in it though the rest of the table must be equal. execution-model.md §5.
- Modules: `default` is registered at start as identifier 0. The engine keeps at
  most 256 modules; past that `hypha_log_module_register` refuses a new name with
  `HYPHA_STATUS_RESOURCE_LIMIT` and records the reason (`hypha_last_error`), and the C++
  SDK, the Rust `log` facade and a framework report write that name under `default`. A module's level is
  `log.module.<name>.level`, else `log.level`; `enabled = false` is `off`.
- Lines: the prefix is `[<UTC wall time>]`, then under simulated time
  `[sim <seconds>]` (the step's time on the thread of a running cycle step, else the
  clock; a replay that catches up shows each step's own deadline), `[<LEVEL>]`,
  `[<module>]`. Line breaks and carriage returns are kept; an entry has one prefix and
  gets a final newline only when it lacks one. A message above 16 KiB is cut and ends
  with `[truncated <n> bytes]`. The text need not be UTF-8. Only a terminal console is
  coloured. A rejected line (unknown module, invalid level or `off`, null text with a
  length above zero) counts in `rejected_lines` of the log's health; `lines_written` counts
  lines that reached at least one target.
- Writes: a line is rendered once and written to each target with one `write`
  call, without `fsync`, so a crash loses no written line. Each file sink is an append
  file behind its own mutex, locked through `<path>.lock`, which stays across
  rotations. A failed write counts in `write_failures` (`log_write_failures` of `~/state`) and writes nothing to
  standard error. Logging never stops a node.
- Rotation: the line that takes a file above `rotation_mb` is written whole, then
  `<path>` renames to `<path>.1`, `.1` to `.2`, and `<path>.<rotation_count>` is
  dropped. A failed roll keeps writing the same file, counts once in
  `write_failures`, and is retried by the first line over the limit at least 10 s
  (host monotonic) later. The first failure after a success, or at start, writes one
  `WARN` line, target `hypha`, to every other target: `hypha_log: cannot roll <path>:
  <error>; retrying every 10 s`. A roll that fails part way repeats the chain from the
  top, so a numbered file may be replaced one step early.
- Console: on Linux a pipe or terminal on fd 2 is reopened through
  `/proc/self/fd/2` with `O_NONBLOCK` (the parent's flags do not change) and a socket
  (journald) is written with `MSG_DONTWAIT`; a regular file is written as it is. A
  line not written whole is dropped and counted; once standard error is read again one
  line says `<n> log lines dropped: standard error was not read` (a notice not written
  whole is dropped too and the count grows). fd 2 is checked per line, so a later
  redirection is followed. If a pipe or terminal cannot be reopened, console lines are
  dropped and the file sinks get one warning. Off Linux a pipe or terminal is written
  as it is and can block.
- Rust: the Rust SDK has no logging API: Rust lines go through the `log` crate,
  whose backend node creation installs, and the `[log]` table applies to them. The C++
  macros do not go through `log`.
  A record of another crate passes at `Warn` and above, under the leading name of its
  origin (`tokio::task` is `tokio/task`).

## Threading

The library does not serialise general calls for the caller. A single subscriber handle
is used from one thread at a time. A publisher's loans may be filled and sent from multiple
threads: payload CRC-32C runs lock-free on the calling thread, and sequence numbering, header
sealing (`crc32c_combine`) and ring insertion happen together under the publisher port's short
delivery lock so subscribers always receive frames in strict sequence order. For deterministic
real-time scheduling on a single publishing thread, hand data across threads through an
application queue (`docs/features.md`, "Hand-over to the publishing thread"). The node
observation calls (`hypha_node_ok`, `hypha_node_shutdown`) are safe to use while another
thread runs a `WaitSet`, and so are the cycle snapshot `hypha_cycle_state`. `hypha_node_check_set` may be called from any thread, as the
application's checks are read under a lock held for the copy only. Call `hypha_node_state`
on the thread that runs the node, or while no thread does. No mutex stays held across user processing.

The caller pulls the work of a run. `hypha_waitset_next` returns one item as plain data in a
`HyphaWork`: a sample (`HYPHA_WORK_SAMPLE`), one due period of a timer (`HYPHA_WORK_TIMER`),
or the end of the run with its report (`HYPHA_WORK_END`). The first call of a run opens it and
reads its `limit_nanos`. The cycle steps of the run run inside the call. A sample's payload and
topic stay valid until the caller gives the item back with `hypha_waitset_done` and its token,
on the same thread and before the next `hypha_waitset_next`. `HYPHA_STATUS_OK` goes on with the
run; any other status ends it as failed with that status, against the item's registration. A
`next` with an item still open ends the run with `InvalidState`.

One thread runs one `WaitSet`. `hypha_waitset_request_stop` and
`hypha_waitset_request_failure` are the calls another thread may make on a
running `WaitSet`, and a stop that arrives before
the run starts is recorded, so the next run returns at once.

Every other call that names a `WaitSet`, one of its cycles or input sources, and every
run, claims the `WaitSet` for the calling thread first, with one compare-and-swap of
its owner, and releases it when it returns; a run holds the claim from its first
`hypha_waitset_next` to its end, and a call between a work item and its
`hypha_waitset_done` is inside that claim (#83). A run or a call that
another thread starts while one holds the claim returns `InvalidState` and changes
nothing, so two threads never use one `WaitSet` at once undetected: a run started while
another thread is inside a call is a refused run, not undefined behaviour. Any thread may also call
`hypha_subscriber_state` while a run goes on.

During a run, the thread that runs it may attach and detach registrations, and create,
configure and destroy cycles and input sources, between two calls of `hypha_waitset_next`
or while it holds an item. Each change takes effect at the next `hypha_waitset_next`: a new
registration is served from then on, and a detached one is never handed out again. An item
already handed out stays valid until its `hypha_waitset_done`. A cycle whose step is open
can be destroyed: its handle is freed, the step stays valid, and the cycle leaves at the end
of `hypha_waitset_done`. Any other such call from another thread during a run is refused with
`InvalidState`, except the destroy of a cycle or of the last handle of an input source: it
frees the handle, and the cycle or the source leaves at the next `hypha_waitset_next`, at the
end of the next `hypha_waitset_done`, or at the end of the run, whichever the run thread
reaches first. A `WaitSet` that does not run keeps them until its next call of those, or the
node's destruction.
