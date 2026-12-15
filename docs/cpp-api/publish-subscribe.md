# C++ API: Publishing and subscribing

Part of the [C++ API guide](../cpp-api.md) (sections 4 to 6). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 4. Publishing

A node sends through an `Output<M>` member: `output.send(message)` in the step (section 5.4). Its
topic is the port's `topic` in the parameter file, or a `hypha::Topic{...}` fixed in code.
Reference: `hypha/cycle_output.h`, `hypha/topic.h`, `hypha/options.h`. A test feeds a topic with
`bus.advertise<M>(port | hypha::Topic{...}, options...)`, which returns a `testing::Publisher<M>`
(section 2.8). There is no plain publisher in production.

- `send()` takes the message at once into one of the output's `perStep()` slots, and the messages
  go out after the step returns, in send order. A refused send is counted and logged, never silent
  (execution-model.md §6.1, failures §6.3). `testing::Publisher::publish()` is `[[nodiscard]]` and
  `lastPublishStatus()` names the reason.
- Size. A fixed-size message is bounded to its encoded size. Any other is growable unless
  `hypha::maxPayloadDynamic(bytes)` names its largest message; a larger one is `TooLarge`. A
  growable output reserves its pool at its first slot size, 4096 bytes per sample. An image or
  cloud names its bound, and its readers ask for short queues; section 7.1 sizes its pool, and
  `examples/large_payload` is a large one.
- `subscriberCount()` counts the subscribers of every node on the machine at that instant. It
  is not delivery. It returns `std::optional<size_t>`: empty means no count is available (a
  disabled output, or a transport that cannot count), `0` means no subscriber now. Skip costly
  work only on a counted `0`. ROS 1 mapping:
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#104-time-status-and-logging).

Writing a large message in place. In a step, `output.loan(head, capacityBytes)` reserves a slot
for `head`'s small fields and returns a `Loan<M>` whose `data()` is the loaned field's bytes in
shared memory (`hypha/loan.h`). The loaned field is the message's single top-level array of numbers, with only
fixed-size numbers after it. The generator marks it (`hypha::message_traits::LoanedField`) in 15
standard types: `Image`, `CompressedImage`, `PointCloud2`, `OccupancyGrid` and the eleven
`*MultiArray` types. A message with two such arrays (`LaserScan`, `JointState`, `Joy`) has none,
and `loan()` on it does not compile ("no single top-level array of numbers").
`output.send(std::move(loan), usedBytes)` registers the loan: the small fields are encoded around
the first `usedBytes` (may be fewer than reserved), and it goes out after a successful step,
in send order, with exactly the bytes `send(msg)` would send and the next `header.seq`.

- The lengths of `head`'s strings and arrays (`frame_id`, `encoding`, `fields`) are fixed at the
  loan; their contents and the numbers (`width`, a stamp) may change through `loan.message()`
  until the publish.
- `data()` is not aligned: the ROS 1 encoding has no padding (a `Float64MultiArray`'s numbers may
  start at 4 modulo 8). Write with `std::memcpy` or `loan.put(i, value)` (copies a trivially
  copyable `value` to element `i`); never through a cast `Point*`, nor with aligned SIMD stores.
- `data()` holds zeros until written, never an earlier frame's bytes: the loan zero-fills its slot,
  so writing part of it is safe. `publish(msg)` and `send(msg)` of a whole message pay no such
  fill: they encode into the slot and write every byte they send.
- A span from `data()` is dead after the send. Writing through it changes a sent frame, which
  subscribers refuse as corrupt.
- Nothing waits, and a refused loan loses no frame: ask again later. `PoolExhausted` is a full
  pool; `LoanLimit` means this output's two loans are both held. (For `send(msg)` the same
  refusals drop the message, and subscribers count it lost.)
- A loan dropped unsent returns its slot and takes no `header.seq`. Another output's loan, a
  moved-from loan (`capacity()` 0), a size not in whole elements or past `capacity()`, or a
  changed length is `InvalidArgument` at the send, which fails the step: nothing is sent, no
  `header.seq` taken.
- The CRC is computed when the message goes out, over the bytes in the slot.

```cpp
sensor_msgs::PointCloud2 head = cloudHead();           // frame_id, fields, point_step
auto loan = points.loan(head, maxPoints * sizeof(CloudPoint));   // points is an Output
if (!loan) { return; }               // PoolExhausted, LoanLimit, TooLarge: no frame lost
size_t count = 0;
for (const auto& p : decoded) {
    loan->put(count++, CloudPoint{p.x, p.y, p.z, p.intensity, p.ring, p.timestamp});
}
loan->message().width = count;
loan->message().row_step = count * sizeof(CloudPoint);
points.send(std::move(*loan), count * sizeof(CloudPoint));
```

An output reserves, registers and sends in the order of the step (`hypha/cycle_output.h`). A step
may hold several loans of several outputs and send other messages meanwhile. A loan counts against `perStep()` from the loan; dropped unsent it gives back its slot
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
`fill` runs once, and runs also on a disabled output. `loan.data()` is the loan's `capacity()`
bytes after the head; write each field with `std::memcpy`, since an array of the ROS 1 encoding
starts at any byte.

```cpp
void step(const hypha::CycleTime&) override {
    for (const hypha::ViewPtr<PointCloud2>& cloud : this->input.samples()) {
        this->output.sendInPlace(headOf(*cloud), cloud->data.size(),
            [&](hypha::Loan<PointCloud2>& loan) {
                const size_t step = cloud->point_step;
                size_t       kept = 0;
                for (size_t at = 0; at + step <= cloud->data.size(); at += step) {
                    if (inBox(cloud->data.subspan(at, step))) {
                        std::memcpy(loan.data().data() + kept * step, cloud->data.data() + at, step);
                        ++kept;
                    }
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
length would move the data, so the send refuses it (a step failure). Set them in `head`;
`resize()` of a loan is not offered, since the loan's size is fixed.

## 5. Subscribing

A node reads through an input member of its cycle: an `Arrivals<M>` port sees every sample, in order,
and a `Latest<M>` port sees the newest usable value (`examples/sensor_pipeline/src/cloud_processor.cpp`
reads clouds through an `Arrivals`). A bare string names `[ports.inputs.<port>]` (section 9). Options:
`hypha::perStep(n)` for the queue of an `Arrivals` port (section 7), `hypha::optionalTopic` for a
port that may stay unwired (section 5.3). A port names one topic; a `*` pattern is not a cycle input
(section 5.4). A cycle input port warns about a missing publisher, once per topic. To step on each
sample, the port is a trigger (`setTrigger()`, section 5.4). Literal topic versus port name, and
porting a ROS 1 callback:
[ros1-migration-guide.md](../ros1-migration-guide/application-node.md#103-literal-topic-or-port-name).
Reference: `hypha/cycle_latest.h`, `hypha/cycle_arrivals.h`, `hypha/node.h`. A test watches a topic
with `bus.subscribe<M>(port | hypha::Topic{"/x"}, callback, options...)`, which returns a
`testing::Subscriber<M>` (section 2.8); only the test API takes a callback or a `queueSize(n)`.

Several types on one topic. A topic carries one stream per message type and version (its MD5).
a `Latest<A>` and an `Arrivals<B>` on one topic, or two `Output`s of two types on one name are
independent: each has its own stream, verdict,
`silence_ms` and queue, and a frame of the other type is neither delivered nor counted as a
fault. The stream is the MD5, not the type name: two names of one definition share a stream. This is
how a message is migrated: version 1 and 2 of `pkg::Odometry` run on one topic while the nodes are
rebuilt one by one.

A subscriber whose version nobody publishes:

- has a verdict that says what the data says: `NeverArrived` if it never had a publisher, `Stale`
  after its `silence_ms` once it had one, and `Usable` on its last value when it has no limit;
- logs `no publisher connected to topic '/odom' ...` after 5 s, at most once in 10 s, whatever
  other version is published.

`hypha topic list -v` and `hypha top` name the types and MD5s published on a topic from their own
listing of the bus.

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
`msg->width`, `msg->data.size()`, `msg->data[i]`, and the `sensor_msgs` helpers of
Hypha-playground's `ports/hypha_companions` (`PointCloud2ConstIterator<float> x(*msg, "x")`).

```cpp
hypha::Arrivals<hypha::View<sensor_msgs::PointCloud2>> points{*this, "points"};

void step(const hypha::CycleTime&) override {
    for (const hypha::ViewPtr<sensor_msgs::PointCloud2>& msg : this->points.samples()) {
        const std::span<const uint8_t> bytes = msg->data;   // the slot's bytes
        for (size_t at = 0; at + msg->point_step <= bytes.size(); at += msg->point_step) { /* ... */ }
        this->latest_ = hypha::toMessage(*msg);   // what outlives the step is a message
    }
}
```

`Arrivals<View<M>>::samples()` gives a `ViewPtr<M>` per sample (so does
`visitArrivalsInOrder()`, to its stamp function and its visitor), and
`Latest<View<M>>` gives a `View<M>` (`*port`, `port->width`). On
host time, and in an open-loop playback unless a `Latest` port reads the source, the input keeps a
message of 64 KiB or more in the subscriber's slot. In the lockstep, or for a smaller message, the
step reads the input's copy, in place all the same. A
`std::shared_ptr<const M>` converts to a `ViewPtr<M>` over the message's own array, so a test that
passes a message to code that now takes a view still compiles, and a `testing::StepHarness` feeds a
view port with messages (`deliver(port, std::vector<M>{...})`).

The lifetime is the ViewPtr's, and it is bounded:

- Copies share one view; the bytes live while any copy lives. A `std::span` or pointer taken from a
  view lives no longer than its ViewPtr.
- A `testing::Subscriber<View<M>>` callback's view reads the slot only inside the callback. A copy
  held past it owns a copy of its bytes, made once at that return and logged (at most once in
  10 s). Nothing is dropped and nothing dangles. To keep the data, keep `hypha::toMessage(*msg)`.
- A copy held past a cycle step owns a copy of its bytes from there. The library logs a warning
  for it, because it may be a mistake. A node that holds views on purpose, such as one that groups
  clouds until a set is complete, says so with `held_.push_back(hypha::keep(msg))`: `keep` returns
  the same `ViewPtr` and the copy is silent. A cycle input whose step takes fewer samples than
  arrive copies the oldest out of its slot to receive the next, logged with the count.
- `hypha::toMessage(*msg)` copies a view into an `M`, for code that takes `const M&`.
- The bytes are where the ROS 1 encoding puts them, not aligned. Code that takes its own pointer into
  `data` must read multi-byte numbers with `std::memcpy`:
  `reinterpret_cast<const float*>(msg->data.data())` is undefined behaviour (UBSan reports a
  misaligned access).
- Do not read a ViewPtr on another thread before its step (or a test callback) returns: the return
  may move the bytes into a copy.

### 5.1 Freshness and the latest value

Every frame carries its publisher's host-monotonic send time. Only cycle inputs judge freshness, at
capture, below the C ABI, against each port's `silence_ms` ("Input supervision"). One topic can
serve ports with different limits, and a `testing::Subscriber` never discards a frame for its age
(execution-model.md §6). `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` acts on the verdict.
Transport time is not source time: a value that needs sensor time carries it in its payload, such as a ROS
`Header`. Arrival period and jitter do not decide validity; a tool that needs them measures the
deliveries.

A step reads the origin of a `Latest` port's held value from its frame header: `port.sentAt()`
(host-monotonic send time), `port.sequence()` (its publisher's send sequence) and
`port.publisherId()` (the publisher instance). They are empty unless `has()`. An `Arrivals` port
has no per-sample origin; a sample that needs one carries it in its payload. The sequence counts
one publisher's frames and wraps. The library has already refused repeated or older frames and
counted lost ones ([communication-integrity.md](../communication-integrity.md)), so a step needs no
sequence check. In a `StepHarness` sequence and publisher read zero; the send time reads zero after
`set()` and the given time after `deliver()`.

### 5.2 Two ways to read an input

- `Arrivals<M>`: the samples that arrived since the last step, oldest first, up to `perStep()`.
  Use it when each message counts, a command or a measurement to fuse. With `setTrigger(port)`
  the node steps once per sample, as a ROS callback ran once per message
  (`examples/sensor_pipeline/src/cloud_processor.cpp`). The queue depth bounds the backlog.
- `Latest<M>`: the newest usable value, judged against the port's `silence_ms` at each step. Use it
  when the node acts on the current state at a rate (`examples/scan_cycle/inc/scan_cycle/scan_cycle.h`
  is a software PLC of this kind). Missing and stale inputs reach the step as verdicts, and the
  application decides.

A cycle freezes every input once per step, then sends the outputs. A port keeps no message beyond
its step: the node stores what it needs in its members. Code that acts on a topic's newest value at
a rate is a `Latest<T>` port; there is no timer-polling pattern. A cycle's timer starts only when
its registration commits, and `runNode` serves it. `hypha::require(cycle.health())` and
`hypha::require(port.state())` read health without capturing. Reference: `hypha/cycle_runtime.h`
(`Cycle`), `hypha/cycle.h` (`Hz`, `CycleTime`, health records). In a test, a `testing::Subscriber`
with a callback runs once per delivered sample on the bus's thread (execution-model.md §5).

### 5.3 Options

Options are tags in the declaration; the port table of the parameter file is the wiring (`topic`,
`silence_ms`, `stagnation_ms`). There is no options struct and no setter. The parameter
file is loaded before the application is constructed, so a member initializer can compute a port's
options and even its name. `scan_cycle.h` declares an optional advisory input.

| Tag | `Latest` | `Arrivals` | `Output` | `Bus::advertise` | `Bus::subscribe` |
|---|---|---|---|---|---|
| `optionalTopic` | port | port | ✓ | port | port |
| `advisory`, `unsupervised` | ✓ | ✓ | | | |
| `perStep(n)` | | ✓ | ✓ | | |
| `newestOnly` | | ✓ | | | |
| `latched`, `maxPayloadDynamic(b)` | | | ✓ | ✓ | |
| `queueSize(n)` | | | | | ✓ |

"port" marks a tag only for a port that names a table: a port on a `hypha::Topic{...}` literal
takes no `optionalTopic`.
Any other combination does not compile. What each tag does: `hypha/options.h`.

The `topic` of a port table: without `optionalTopic`, `topic = ""` fails with `InvalidArgument` and
a missing key or table with `NotAvailable`; with it, both disable the port. An invalid name
(`InvalidTopic`), a number or bool, and a plain entry `name = "/x"` (`InvalidArgument`) fail either
way. Each is a refused configuration: `runNode` exits 78, and `Bus::subscribe` and `Bus::advertise`
throw `hypha::ConfigError`, so a table refused in `setup()` also exits 78.

Three input tags answer three separate questions; none implies another:

| Tag | Question | `silence_ms` | Counts for node state |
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
`WAITING` until its first sample.

```cpp
// twist_mux: a lock masks the velocities below its priority. One declaration for every
// lock; the table of each says whether it expires (silence_ms = 500) or not (0).
hypha::Latest<std_msgs::Bool> lock{*this, name, hypha::advisory};

bool masks() const  // ROS: hasExpired() || getMessage().data
{
    return this->lock.usable() ? this->lock->data : !this->lock.untimed();
}
```

## 6. Raw bytes in tests

A bridge's test or a benchmark that cannot name its types at compile time sends a topic identity
and bytes with `hypha::testing::rawPublisher` (`<hypha/testing/raw_publisher.h>`) and reads them with
`hypha::testing::subscribeRawOfType` (`<hypha/testing/raw_api.h>`). They are test API: a production
node's types are compiled in, and it sends through an `Output`. A pattern subscription is the
tools' (`hypha_sdk`); the C++ SDK has none.

- A `RawType` needs a data type and an md5 of 32 lower-case hex digits. The md5 names the stream, so
  `subscribeRawOfType(topic, type, ...)` reads `type.md5` alone.
- `rawPublisher` takes `latched` and `maxPayloadDynamic`. `subscribeRawOfType` takes the depth of
  its queue, 1 to 256, or 0 for the default 32 (section 7).
- A raw callback's bytes are valid only during the callback; copy them to keep them.

Reference: `<hypha/testing/raw_api.h>`, `<hypha/testing/raw.h>`, `<hypha/testing/raw_publisher.h>`.
