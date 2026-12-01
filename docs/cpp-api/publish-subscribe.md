# C++ API: Publishing and subscribing

Part of the [C++ API guide](../cpp-api.md) (sections 4 to 6). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 4. Publishing

Outside a cycle, `node.advertise<M>(port | hypha::Topic{...}, options...)` creates a
`hypha::Publisher<M>` (`examples/sim_twin/src/sim_clock.cpp`; in a cycle, an `Output`). `node`
may be `hypha::Node()` once a named `Node` exists (section 1); before that `advertise` throws
`... InvalidState: no session exists`. Reference: `hypha/node.h`, `hypha/publisher.h`,
`hypha/topic.h`, `hypha/options.h`.

- `publish()` is `[[nodiscard]]`: a refused send is a result, never a silent loss.
  `publishOrWarn(msg)` is for a node with no reaction to a refusal: it returns the same `bool`
  and warns with the topic and status at most once a second per publisher (copies share one
  count; a disabled publisher is silent). A cycle `Output::send` needs neither.
- Size. A fixed-size message is bounded to its encoded size. Any other is growable unless
  `hypha::maxPayloadDynamic(bytes)` or the policy (section 7) names its largest message; a larger
  one is `TooLarge`. A growable publisher reserves its pool at its first slot size, 4096 bytes per
  sample: give small messages the policy's `initialPayload` (a hint, not a bound) to keep the
  topic's shared memory small (engineering-traps.md). An image or cloud names its bound and a
  policy; section 7.1 sizes its pool, and `examples/large_payload` is the raw version.
- `subscriberCount()` counts the subscribers of every node on the machine at that instant. It
  is not delivery. It returns `std::optional<size_t>`: empty means no count is available (a
  disabled publisher, or a transport that cannot count), `0` means no subscriber now. Skip costly
  work only on a counted `0`. ROS 1 mapping:
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#104-time-status-and-logging).

Writing a large message in place. `loan(head, capacityBytes)` reserves a slot for `head`'s
small fields and returns a `Loan<M>` whose `data()` is the loaned field's bytes in shared memory
(`hypha/loan.h`). The loaned field is the message's single top-level array of numbers, with only
fixed-size numbers after it. The generator marks it (`hypha::message_traits::LoanedField`) in 15
standard types: `Image`, `CompressedImage`, `PointCloud2`, `OccupancyGrid` and the eleven
`*MultiArray` types. A message with two such arrays (`LaserScan`, `JointState`, `Joy`) has none,
and `loan()` on it does not compile ("no single top-level array of numbers").
`publish(std::move(loan), usedBytes)` encodes the small fields around the first `usedBytes` (may be
fewer than reserved) and sends exactly what `publish(msg)` would, with the next `header.seq`.

- The lengths of `head`'s strings and arrays (`frame_id`, `encoding`, `fields`) are fixed at the
  loan; their contents and the numbers (`width`, a stamp) may change through `loan.message()`
  until the publish.
- `data()` is not aligned: the ROS 1 encoding has no padding (a `Float64MultiArray`'s numbers may
  start at 4 modulo 8). Write with `std::memcpy` or `loan.put(i, value)` (copies a trivially
  copyable `value` to element `i`); never through a cast `Point*`, nor with aligned SIMD stores.
- `data()` holds zeros until written, never an earlier frame's bytes: the loan zero-fills its slot,
  so writing part of it is safe. `publish(msg)` and `send(msg)` of a whole message pay no such
  fill: they encode into the slot and write every byte they send.
- A span from `data()` is dead after the publish. Writing through it changes a sent frame, which
  subscribers refuse as corrupt.
- Nothing waits, and a refused loan loses no frame: ask again later. `PoolExhausted` is a full
  pool; `LoanLimit` means this publisher's two loans are both held. (For `publish(msg)` the same
  refusals drop the message, and subscribers count it lost.)
- A loan dropped unsent returns its slot and takes no `header.seq`. Another publisher's loan, a
  moved-from loan (`capacity()` 0), a size not in whole elements or past `capacity()`, or a
  changed length is `InvalidArgument` at the publish: nothing is sent, no `header.seq` taken.
- The CRC is computed at the publish, over the bytes in the slot.

```cpp
sensor_msgs::PointCloud2 head = cloudHead();           // frame_id, fields, point_step
auto loan = points.loan(head, maxPoints * sizeof(CloudPoint));
if (!loan) { return; }               // PoolExhausted, LoanLimit, TooLarge: no frame lost
size_t count = 0;
for (const auto& p : decoded) {
    loan->put(count++, CloudPoint{p.x, p.y, p.z, p.intensity, p.ring, p.timestamp});
}
loan->message().width = count;
loan->message().row_step = count * sizeof(CloudPoint);
(void)points.publish(std::move(*loan), count * sizeof(CloudPoint));
```

In a cycle step the same works on an output: `Output<M>::loan(head, capacityBytes)` reserves a
slot of this step, and `output.send(std::move(*loan), usedBytes)` registers it, shrunk. It goes out
after a successful step, in send order, with the bytes `send(const M&)` would send
(`hypha/cycle_output.h`). A step may hold several loans of several outputs and send other messages
meanwhile. A loan counts against `perStep()` from the loan; dropped unsent it gives back its slot
and count. A loan kept past its step returns its slot at the step's end, and sending it in a later
step throws `std::logic_error`. A refused loan (`PoolExhausted`, `LoanLimit`, `ResourceLimit` past
`perStep()`, `TooLarge`) does not fail the step. In a `testing::StepHarness` the loan is memory of
its own and `sent(output)` holds the message.

```cpp
void step(const hypha::CycleTime&) override {
    for (const hypha::ViewPtr<PointCloud2>& cloud : this->input.samples()) {
        auto loan = this->output.loan(headOf(*cloud), cloud->data.size());
        if (!loan) { continue; }                       // no slot free: nothing lost
        const size_t used = downsample(*cloud, loan->data());   // writes the points
        this->output.send(std::move(*loan), used);
    }
}
```

One path instead of two: `output.sendInPlace(head, capacityBytes, fill)` loans a slot, calls
`fill(Loan<M>&)` and sends the `size_t` bytes it returns. When the slot is not free
(`PoolExhausted`, `LoanLimit`, `ResourceLimit`, `TooLarge`), `fill` gets a `Loan<M>` of memory
of its own and the same bytes go out through `send(const M&)`, which handles a refusal as it
always does (counted, the frame lost). It returns true when the bytes were written in the slot.
`fill` runs once, and runs also on a disabled output. Upstream iterators work over the loan:
`sensor_msgs::PointCloud2Iterator<T>(loan, "x")` is the writing counterpart of the view
overload of `PointCloud2ConstIterator`. It reads the fields and `point_step` of `loan.message()`
and walks the loan's `capacity()` bytes, so stop after your points, not at `end()`.

```cpp
void step(const hypha::CycleTime&) override {
    for (const hypha::ViewPtr<PointCloud2>& cloud : this->input.samples()) {
        this->output.sendInPlace(headOf(*cloud), cloud->data.size(),
            [&](hypha::Loan<PointCloud2>& loan) {
                sensor_msgs::PointCloud2ConstIterator<float> in(*cloud, "x");
                sensor_msgs::PointCloud2Iterator<float>      out(loan, "x");
                size_t kept = 0;
                for (; in != in.end(); ++in) {
                    if (inBox(in[0], in[1], in[2])) { out[0] = in[0]; out[1] = in[1]; out[2] = in[2]; ++out; ++kept; }
                }
                loan.message().width = kept;
                loan.message().row_step = kept * loan.message().point_step;
                return kept * loan.message().point_step;
            });
    }
}
```

The frame id and the fields are part of `head`, not of the loan: the slot is cut for the encoded
length of `head` before `fill` runs, and `data()` starts after them. A later change of their
length would move the data, so the send refuses it (a step failure). Set them in `head`. With
`PointCloud2Modifier`, call `setPointCloud2Fields*` on `head` while it has no points (width 0),
then loan; `resize()` of a loan is not offered, since the loan's size is fixed.

## 5. Subscribing

To react to each message as it arrives, create a subscriber with a callback,
`node.subscribe<M>(port | hypha::Topic{"/x"}, callback, options...)`, and run the node
(`examples/sensor_fusion/src/probe_main.cpp` uses two named functors and `runFor()`). A bare string
names `[ports.inputs.<port>]` (section 9). Options: a `hypha::Qos` (section 7) and, for a port,
`hypha::optionalTopic` (section 5.3). The callback is optional. A literal topic wakes the run per
sample; a `*` pattern is polled every 1 ms (execution-model.md §7-8). A cycle input port warns about
a missing publisher like a subscriber, once per topic. Literal topic versus port name, and porting a
ROS 1 node to an `ApplicationNode`:
[ros1-migration-guide.md](../ros1-migration-guide/application-node.md#103-literal-topic-or-port-name). Reference:
`hypha/subscriber.h` (type check, patterns, the no-publisher warning), `hypha/node.h`.

Several types on one topic. A topic carries one stream per message type and version (its MD5).
`subscribe<A>("/x")` and `subscribe<B>("/x")`, a `Latest<A>` and an `Arrivals<B>` on one port name,
or two `Output`s of two types on one name are independent: each has its own stream, verdict,
`silence_ms`, queue and policy, and a frame of the other type is neither delivered nor counted as a
fault. The stream is the MD5, not the type name: two names of one definition share a stream. This is
how a message is migrated: version 1 and 2 of `pkg::Odometry` run on one topic while the nodes are
rebuilt one by one.

Another version on the topic is shown, never hidden:

- `sub.metrics().otherSchemas` counts the other MD5s that a live publisher sends on the topic.
  `hypha top` names them by type and MD5 from its own listing of the bus.
- Housekeeping refreshes them after a graph event and at least once a second while the node runs,
  so the fact is at most about a second old. Before the first refresh `otherSchemas` is
  `std::nullopt`. A peer still on the old version shows; a killed
  one stops showing.
- The verdict says what the data says: an input whose version nobody publishes is `NeverArrived` if
  it never had a publisher, `Stale` after its `silence_ms` once it had one, and `Usable` on its last
  value when it has no limit.
- While its own stream has no publisher, a subscriber logs after 5 s, again when the published
  versions change, at most once in 10 s:

```text
hypha: topic '/odom' has publishers, none of type pkg/Odometry (581e4b1b): published are pkg/Odometry (f79835de)
```

The `~/state` row of an input names its `data_type` and `md5`, so two types of one topic are two
rows ([interface-specification.md](../interface-specification/runtime.md#streams)).

### 5.0 Reading a large message in place

Subscribe to `hypha::View<M>` instead of `M` (`hypha/view.h`) to read a camera frame or a lidar
cloud in the publisher's shared-memory slot, after the receive's one CRC check, with no copy.
`View<M>` has the decoded fields of `M`, with its byte array (`Image::data`, `PointCloud2::data`) as
a `std::span<const uint8_t>` of the slot. The generator emits a view for every message whose loaned
field (section 4) is a byte array: `Image`, `CompressedImage`, `PointCloud2`, `OccupancyGrid`,
`UInt8MultiArray`, `Int8MultiArray`, `ByteMultiArray`, and an application's own.
`hypha::ViewPtr<M>` owns a view as `M::ConstPtr` owns a message, so ported code reads unchanged:
`msg->width`, `msg->data.size()`, `msg->data[i]`,
`sensor_msgs::PointCloud2ConstIterator<float> x(*msg, "x")`,
`sensor_msgs::image_encodings::bitDepth(msg->encoding)`.

```cpp
void onCloud(const hypha::ViewPtr<sensor_msgs::PointCloud2>& msg) {
    sensor_msgs::PointCloud2ConstIterator<float> x(*msg, "x");   // reads the slot
    for (; x != x.end(); ++x) { /* ... */ }
    this->latest_ = msg;               // keeps the slot (one per subscriber), no copy
}
auto sub = node.subscribe<hypha::View<sensor_msgs::PointCloud2>>("points", onCloud);
```

A cycle input reads views too: `Arrivals<View<M>>::samples()` gives a `ViewPtr<M>` per sample (so does
`visitArrivalsInOrder()`, to its stamp function and its visitor), and
`Latest<View<M>>` gives a `View<M>` (`*port`, `port->width`) and its ViewPtr (`port.sample()`). On
host time, and in an open-loop playback unless a `Latest` port reads the source, the input keeps a
message of 64 KiB or more in the subscriber's slot. In the lockstep, or for a smaller message, the
step reads the input's copy, in place all the same. A
`std::shared_ptr<const M>` converts to a `ViewPtr<M>` over the message's own array, so a test that
passes a message to code that now takes a view still compiles, and a `testing::StepHarness` feeds a
view port with messages (`deliver(port, std::vector<M>{...})`).

The lifetime is the ViewPtr's, and it is bounded:

- Copies share one view; the bytes live while any copy lives. A `std::span` or pointer taken from a
  view lives no longer than its ViewPtr.
- A copy held past its callback keeps the slot, within the subscriber's loan budget of one slot
  (`metrics().loanBudget`, `loanHeld`; one stays free for the next delivery). So `latest_ = msg;` in
  each callback keeps every frame in place. Past the budget the held copy's bytes are copied once
  at that return, logged (at most once in 10 s) and counted in `metrics().loanRefused`. Nothing is
  dropped and nothing dangles.
- A copy held past a cycle step owns a copy of its bytes from there. The library logs a warning
  for it, because it may be a mistake. A node that holds views on purpose, such as one that groups
  clouds until a set is complete, says so with `held_.push_back(hypha::keep(msg))`: `keep` returns
  the same `ViewPtr` and the copy is silent. A cycle input whose step takes fewer samples than
  arrive copies the oldest out of its slot to receive the next, logged with the count.
- `hypha::toMessage(*msg)` copies a view into an `M`, for code that takes `const M&`.
- The bytes are where the ROS 1 encoding puts them, not aligned. The `PointCloud2` iterators use
  `std::memcpy`, so they are safe on any cloud (section 1.1). Code that takes its own pointer into
  `data` must read multi-byte numbers with `std::memcpy`:
  `reinterpret_cast<const float*>(msg->data.data())` is undefined behaviour (UBSan reports a
  misaligned access).
- Do not read a ViewPtr on another thread before its callback or step returns: the return may move
  the bytes into a copy. A view subscriber keeps no `latestSample()` (it would hold the slot).

### 5.1 Freshness and the latest value

Every frame carries its publisher's host-monotonic send time. Only cycle inputs judge freshness, at
capture, below the C ABI, against each port's `silence_ms` ("Input supervision"). One topic can
serve ports with different limits, and a callback subscriber never discards a frame for its age
(execution-model.md §6). `examples/speed/src/speed_monitor.cpp` acts on the verdict. Transport time
is not source time: a value that needs sensor time carries it in its payload, such as a ROS
`Header`. Arrival period and jitter do not decide validity; a tool that needs them measures the
deliveries.

A step reads a sample's origin from its frame header: `port.sentAt()` (host-monotonic send time),
`port.sequence()` (its publisher's send sequence) and `port.publisherId()` (the publisher instance).
On a `Latest` port they describe the held value and are empty unless `has()`. On an `Arrivals` port
they take an index into `samples()` and throw `std::out_of_range` past the end. The sequence counts
one publisher's frames and wraps. The library has already refused repeated or older frames and
counted lost ones ([communication-integrity.md](../communication-integrity.md)), so a step needs no
sequence check. In a `StepHarness` sequence and publisher read zero; the send time reads zero after
`set()` and the given time after `deliver()`.

### 5.2 Two ways to read a subscription

- Callback: one call per delivered sample, on the run thread. The run drains each queue and
  calls back once per surviving sample, so the queue depth bounds the backlog. Use a named functor
  (`probe_main.cpp`). A slow callback is counted and warned about (execution-model.md §5).
- Cycle: one frozen capture of every input per step, then the sent outputs. Use
  `hypha::CycleNode` (section 5.4) for a class, or `hypha::Cycle` (section 5.5) when ports are built
  at run time. Missing and stale inputs reach the step as verdicts, and the application decides.
  `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` is a software PLC of this kind.

`latestSample()` is for tests and tools. Code that acts on a topic's newest value at a rate is a
cycle with a `Latest<T>` port; there is no timer-polling pattern. A cycle's timer starts only when
its registration commits, and `node.run()` serves it on the calling thread.
`hypha::require(cycle.health())` and `hypha::require(port.bindingHealth())` read health without
capturing; the node introspection (section 9.1) lists every cycle's topics, period, modes and
limits. Reference: `hypha/cycle_runtime.h` (`Cycle`), `hypha/cycle.h` (`Hz`, `CycleTime`, health
records).

### 5.3 Options

Options are tags in the declaration; the port table of the parameter file is the wiring (`topic`,
`silence_ms`, `stagnation_ms`, `ignored`). There is no options struct and no setter. The parameter
file is loaded before the application is constructed, so a member initializer can compute a port's
options and even its name. `scan_cycle.h` declares an optional advisory input.

| Tag | `Latest` | `Arrivals` | `Output` | `advertise` | `subscribe` |
|---|---|---|---|---|---|
| `optionalTopic` | port | port | ✓ | port | port |
| `advisory`, `unsupervised`, `limitMax(d)` | ✓ | ✓ | | | |
| `hostClock` | ✓ | | | | |
| `perStep(n)` | | ✓ | ✓ | | |
| `newestOnly` | | ✓ | | | |
| `latched`, `maxPayloadDynamic(b)` | | | ✓ | ✓ | |
| a `hypha::Qos` value | ✓ | ✓ | ✓ | ✓ | ✓ |
| `diagnostic` | | | ✓ | | |

"port" marks a tag only for a port that names a table: a port on a `hypha::Topic{...}` literal, or
one that shares another port's topic, takes no `optionalTopic`, and a sharing port takes no `Qos`.
Any other combination does not compile. What each tag does: `hypha/options.h`.

The `topic` of a port table: without `optionalTopic`, `topic = ""` fails with `InvalidArgument` and
a missing key or table with `NotAvailable`; with it, both disable the port. An invalid name
(`InvalidTopic`), a number or bool, and a plain entry `name = "/x"` (`InvalidArgument`) fail either
way. Each is a refused configuration: `runNode` exits 78, and `Node::subscribe` and `Node::advertise`
throw `hypha::ConfigError`, so a table refused in `setup()` also exits 78.

Three input tags answer three separate questions; none implies another:

| Tag | Question | `silence_ms` | Counts for `inputsOk()` and node state |
|---|---|---|---|
| `optionalTopic` | May the deployment leave the port unwired? | as without the tag | a disabled port is not judged |
| `advisory` | Is the node healthy without this input? | as without the tag | no |
| `unsupervised` | Has the input no age limit by nature? | refused; never stale | yes, unless also `advisory` |

Every enabled input states its time limit, advisory or not: a `silence_ms` in its table or the tag
`unsupervised` ("Input supervision"); without either, `start()` fails. An input is *untimed* (has no
time limit) when its table sets `silence_ms = 0` (a ROS timeout of 0.0, the deployment's choice) or
its code tags it `unsupervised` (an input that never has one: a configuration topic, a port without
a table). An untimed input is `NeverArrived` before its first sample, `Usable` after, never
`stale()`; `port.untimed()` says so. `advisory` and `unsupervised` combine: an input that may never
be published and never expires (an operator's pause switch). A required untimed input keeps the node
`WAITING` until its first sample. `ignored = true` in the table is the operator's override of what
`advisory` promises: the port starts with its fault overridden. An untimed input has no fault, so the
key is refused on it.

```cpp
// twist_mux: a lock masks the velocities below its priority. One declaration for every
// lock; the table of each says whether it expires (silence_ms = 500) or not (0).
hypha::Latest<std_msgs::Bool> lock{*this, name, hypha::advisory};

bool masks() const  // ROS: hasExpired() || getMessage().data
{
    return this->lock.usable() ? this->lock->data : !this->lock.untimed();
}
```

## 6. Raw and type-erased API

A recorder, player, bridge or benchmark cannot name its types at compile time, so it sends a topic
identity and bytes. `examples/large_payload/src/large_source.cpp` publishes loans of a
`rawPublisher`, `large_sink.cpp` reads them with `subscribeRawOfType`, and
`examples/bench/src/bench.cpp` uses `subscribeRaw`.

- A `RawType` needs a data type and an md5 of 32 lower-case hex digits. The md5 names the stream, so
  `subscribeRawOfType(topic, type, ...)` reads `type.md5` alone, and `subscribeRaw` (no type) reads
  every stream of each matching topic that exists at creation. On a literal topic it wakes on any of
  them; a pattern is polled every 1 ms (execution-model.md §8).
- A raw endpoint without a `hypha::Qos` adopts the stream's service (section 7).
- A raw callback's bytes are valid only during the callback; copy them to keep them.

Reference: `<hypha/raw_api.h>`, `<hypha/raw.h>`, `LoanedBuffer` in
`<hypha/backend/raw_publisher.h>`.
