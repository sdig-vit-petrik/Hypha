# C++ API: Nodes, time and clock

Part of the [C++ API guide](../cpp-api.md) (sections 2, 3). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 2. Node lifecycle

An application derives from `hypha::ApplicationNode` or `hypha::CycleNode` and returns
`hypha::runNode<App>(argc, argv, "name")` from `main` (`examples/scan_cycle`; phases and exit codes
in section 5.4). A program with its own `main()` constructs a `hypha::Node`, creates its
endpoints and calls `run()` or `runFor()` (`examples/scan_cycle/test/test_scan_cycle_bus.cpp`). Reference:
`hypha/node.h` (`Node`, name rules), `hypha/raw.h` (`RunResult`), `hypha/application_node.h`,
`hypha/topic.h` (`~/x`); the run is execution-model.md §4.

- Node report: `runNode` publishes `hypha::nodeState()` on `~/state` every second
  ([parameters.md](parameters.md) §9.1). While `~/state` has no subscriber, the state is
  neither built nor sent. A program with its own `main()` gets neither the state nor the
  refusal of unread parameters: it publishes the state itself and checks
  `config().unreadKeys()`.
- Input state: the bindings of one topic give one input with the worst verdict. An
  `Arrivals` input without a new sample is still usable. Each change is logged (section 5.4,
  "Input supervision").
- A publisher of another type on the node's own `~/state` is refused with
  `InvalidTopic` (`~/state carries hypha_msgs/NodeState, not <type>`); under `runNode` the
  start exits 70.
- `HYPHA_DOMAIN` separates whole systems on one host (interface-specification.md).

### 2.1 Library version and ABI revision

The root file `abi.revision` holds the revision. Each build reads it into `HYPHA_ABI_REVISION`
(`hypha/hypha_ffi.h`), and the library reports its own from `hypha_abi_revision()`. Before any
other ABI call the SDK compares them exactly. A mismatch refuses the start: `Node` and
`ConfigContext` throw `InvalidState`, `runNode` returns 78 before it reads the parameter file,
the Rust crate refuses `BusNode`, and standard error (not the `[log]` sink) gets
`hypha ABI revision mismatch: SDK expects 1, library reports 2`. Calls that cannot fail, such as
the clock, skip the check; a C ABI caller compares the values itself. The library file name
carries the revision (getting-started.md), so a binary built against another revision does not
find its library: rebuild every consumer.

### 2.2 Waking a node from outside the framework

There is no payload-free event channel. A wake-up from outside (an interrupt thread, another
process) is a small message, such as a `std_msgs/UInt8` code, read by a callback subscriber or a
triggered cycle; every publisher notifies. Latch it for late starters.

### 2.3 Cleaning up

- One session: every `Node` of a process joins one session. The last one destroyed leaves
  the bus and destroys every cycle of the session, whatever the creation order (#97). A
  default-constructed `Node` joins nothing and does not count (`hypha/node.h`).
- One name, one file. A second `Node` keeps the first name and shares the process's parameter
  file (section 9): it names no file or the same one; another file throws, naming both (#208).
- After the session left, `publish()` returns false with `lastPublishStatus()` `InvalidState`,
  as the C ABI's loan and send do once the node is destroyed.
- Errors: a start-up error throws from `Node`, `advertise`, `subscribe` or `timer`, naming the
  port or topic and status (`hypha: ports.outputs.command failed: NotAvailable`). Bad bus data is
  counted, logged at a bounded rate and dropped, never fatal. No exception crosses the C ABI;
  `hypha::require()` turns a `std::expected` into one (`hypha/status.h`).

A late subscriber of a latched topic gets its sample from the publisher's housekeeping, so the
publishing process must run its executor (execution-model.md §3). A process with its own loop
runs bounded turns:

```cpp
hypha::Node node("sample_source");
auto publisher = node.advertise<std_msgs::Float64>(hypha::Topic{"/samples"});
while (hypha::ok()) {
    const std_msgs::Float64 sample{1.0};
    if (!publisher.publish(sample)) {
        return 1;
    }
    const auto result = node.runFor(hypha::Duration::fromMillis(10));
    if (!result.ok()) {
        return 1;
    }
}
```

A timer with `node.run()` serves it too (`examples/sensor_pipeline/src/sensor_source.cpp`). A
schema needs no executor: the publisher writes its schema record when it is created.

Each `runFor()` builds the node's wait set and attaches every subscription, timer and service to
it, then takes them down when it returns (#201). A run that finds nothing to do pays a fixed setup plus a cost per
registration (`cargo bench -p hypha_sdk --bench dispatch` measures both). A long
`run()` pays this once. A loop of short runs pays it on every call: keep each slice at 10 ms or
more, or use `run()` with a timer. A run dispatches each sample as it arrives, so a longer slice
delays no sample; it only delays the caller's own loop.

### 2.4 Counters

`hypha::nodeState()` (`hypha/introspection.h`) returns the node's `~/state` record: its state, cycles,
required inputs, checks and log counters, as `hypha top` shows them. A cycle's step times are
`cycle.health()`. A subscriber's state is `sub.state()` ([qos.md](qos.md) §7).

### 2.5 A worker thread ends at the node's stop

A thread the application owns (a driver's grab loop) takes the node's stop from
`this->stopToken()`, a `std::stop_token` that `runNode` stops when the run ends, whatever ended
it: `hypha::requestStop()`, SIGINT or SIGTERM, `failRun()`, a refused start-up. It stops before
the application's destructor runs, so the destructor only joins. The token replaces `ros::ok()`;
a wait that must end at the stop waits on it:

```cpp
void grabLoop(std::stop_token stop)             // this->stopToken(), copied into the thread
{
    std::mutex                  mutex;
    std::condition_variable_any wake;
    auto next = std::chrono::steady_clock::now();
    do {
        grabAndPublish();
        next += std::chrono::milliseconds(33);  // ros::Rate rate(30)
        std::unique_lock<std::mutex> lock(mutex);
        wake.wait_until(lock, stop, next, [] { return false; });  // ends at the stop
    } while (!stop.stop_requested());
}
```

- This is host steady-clock time, also on simulated time: a thread has no wait for `/clock`. A
  loop that must follow simulated time is a timer or a cycle.
- A `std::stop_callback` can wake any other blocking wait. A blocking read with no timeout never
  sees the stop, and the join waits forever.
- Hypha-playground's `ports/hypha_companions` wraps the wait as `hypha::sleepFor` and
  `hypha::sleepUntil` (`hypha/worker.h`).
- Reference: `hypha/application_node.h`; thread rules in
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#106-threads).

### 2.6 A hand-over from threads the node does not own

A vendor SDK that calls back on its own threads (a lidar's cloud, IMU and fault callbacks), or a
blocking device read, must not publish from there: `Publisher::publish()` runs on one thread at a
time. The callbacks push into a bounded queue, and the one worker that owns the publishers pops,
as ROS 1's callback queue did. `examples/sensor_pipeline` has one (`CloudQueue`: a mutex, a
`std::deque` and a `std::condition_variable_any` that waits on `stopToken()`; a full queue drops
its oldest message and counts it). Hypha-playground's `ports/hypha_companions` has a general one,
`hypha::Handover<Kinds...>` (`hypha/handover.h`).

### 2.7 Application status: `hypha::Check`

The state of the node says whether it can do its work now, and the step returns it
([parameters.md](parameters.md) §9.1). A check names one condition that only the application knows
(device absent, fix lost), with its own fault code and history: `hypha::Check` of
`hypha/introspection.h` (#819). One reason cannot replace several checks that fail at the same time.
`~/state` gets one row per check (`NodeState.checks`) with its description and rule; `hypha top` and
`hypha doctor` show it. No check changes the state of the node.

```cpp
hypha::Check fix{"gnss/fix", "receiver holds a fix", hypha::everyStep("control")};
hypha::Check port{"gnss/serial_port", "receiver answers", hypha::silence(2_s)};
...
fix.errorIf(satellites < 4, "only 3 satellites in view: check the antenna cable");
```

- The rule is required. `everyStep(cycle)`: set in every completed step of that cycle. `silence(d)`:
  set at least once every `d`, on the monotonic clock on host time and on simulated time in a
  replay. `holds`: set once, a fact.
- A check never set is `NOT_SET`. One not set within its rule is `STALE`. Destroying the `Check`
  leaves it `STALE`, "owner destroyed".
- Within one step of an every-step check the worst level wins.
- A name is `component/check`, 1 to 128 bytes of `[a-z0-9_/]`. A description is at most 128 bytes; a
  message over 256 bytes is cut and ends in `...`. At most 64 checks a node.
- The constructor throws `std::invalid_argument` for a bad name or rule, a name declared before or a
  65th check, and `std::runtime_error` before a `Node` exists. The setters neither allocate nor throw;
  a set after the node is gone does nothing.
- The 1 s report tick logs each check whose verdict changed since the tick before.

A technician reads the check as a fault ([diagnostics.md](../tools/diagnostics.md)), so write it for
them:

- One check for each thing a technician can act on: a device, a cable, a calibration.
- The name is the fault code. A renamed check starts a new history.
- The description says what is checked, in the technician's words.
- The message says what is wrong now and, where you know it, what to look at.
- `ERROR` is for a condition that does not hold, `WARN` for what needs attention soon.
- A value that helps the diagnosis is an output topic. It needs no check.

## 3. Time and clock

Pace periodic work with a cycle (section 5.4) or `Node::timer()`; there is no blocking wait.
`examples/sensor_pipeline/src/sensor_source.cpp` paces its sensors with a timer. Reference:
`hypha_base/time.h`, `hypha_base/clock.h`, `hypha/message_stamp.h`, `hypha/cycle.h`
(`CycleTime`, `Hz`); simulated time is execution-model.md §11.

- `/clock`: the framework `/clock` subscriber wakes on every `/clock` publisher's
  notification. `/clock` going back ends a cycle's or timer's run with `ClockRewound`, and
  `runNode` restarts the process.
- Timers: a timer runs on its clock (framework time on simulated time, else host monotonic)
  until its last copy goes. To pause one, drop it and create it again, or skip the work in its
  callback. A callback may create a timer on host time or on the node's own simulated clock; it
  joins before the run next waits. On a simulated clock the node does not own, `Node::timer()`
  throws. Reference: `hypha/node.h` (`Timer`).
- Replay: a plain subscription or timer takes no part in the lockstep: it runs as its sample
  arrives, `hypha::now()` is the clock, and a timer fires once per turn with its missed count
  (execution-model.md §11.2, #153). Only cycles are held, ordered and reported.
- Seconds as `double` must be finite. `Duration::fromSeconds`, `Time::fromSeconds` and
  `Duration * double` throw `std::invalid_argument` for NaN or infinity (a compile error in a
  constant expression), and clamp finite input outside the int64 nanosecond range. Where a throw is
  not allowed, such as a step, check `std::isfinite(seconds)` first.
- Stamps: there is no implicit `Time` to `RosTime` conversion. Never stamp with `steadyNow()`.
  Check a time computed from an input once, where it enters:

```cpp
status.header.stamp = time.stamp;                      // in a step
status.header.stamp = hypha::toRosTime(hypha::now());  // in a callback
status.header.stamp = hypha::rosTimeFromSeconds(packetSeconds);  // or ...FromNanos(n)
```

On simulated time `hypha::now()` is a placeholder zero until the clock has a value: the first
`/clock` sample, `setSimTime` or `enableSimTime`. The run reads `/clock`, so a constructor or
`setup()` has no clock value yet; take a stamp in a callback or a step.
