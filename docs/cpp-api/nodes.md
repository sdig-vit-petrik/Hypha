# C++ API: Nodes, time and clock

Part of the [C++ API guide](../cpp-api.md) (sections 2, 3). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 2. Node lifecycle

An application derives from `hypha::ApplicationNode` or `hypha::CycleNode` and returns
`hypha::runNode<App>(argc, argv, "name")` from `main` (`examples/speed`; phases and exit codes
in section 5.4). A program with its own `main()` constructs a `hypha::Node`, creates its
endpoints and calls `run()` or `runFor()` (`sensor_fusion/src/probe_main.cpp`). Reference:
`hypha/node.h` (`Node`, name rules), `hypha/raw.h` (`RunResult`), `hypha/application_node.h`,
`hypha/topic.h` (`~/x`); the run is execution-model.md §4.

- Node report: `runNode` publishes `hypha::introspect()` latched on `~/introspection` and
  `hypha::nodeState()` on `~/state` every second (section 9.1). A program with its own `main()`
  gets neither, nor the refusal of unread parameters: it publishes both itself and checks
  `config().unreadKeys()`.
- Input state: the bindings of one topic give one input with the worst verdict. An
  `Arrivals` input without a new sample is still usable, and `setIgnored(true)` makes an input
  ok, so `inputsOk()` and the state agree. Each change is logged (section 5.4, "Input
  supervision").
- A publisher of another type on the node's own `~/state` or `~/introspection` is refused with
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

A timer with `node.run()` serves it too (`examples/sim_twin/src/sim_clock.cpp`). A schema needs
no executor: the publisher writes its schema record when it is created.

Each `runFor()` builds the node's wait set and attaches every subscription, timer and service to
it, then takes them down when it returns (#201). A run that finds nothing to do measured, on
2026-11-28 with `cargo bench -p hypha_sdk --bench dispatch`: on Linux (arm64) about 30 µs plus
6.5 µs per registration, 240 µs with 33 subscriptions; on macOS about 115 µs plus 40 µs per
registration, almost all of it iceoryx2's select reactor formatting each attachment. A long
`run()` pays this once. A loop of short runs pays it on every call: keep each slice at 10 ms or
more, or use `run()` with a timer. A run dispatches each sample as it arrives, so a longer slice
delays no sample; it only delays the caller's own loop.

### 2.4 Metrics

`hypha/metrics.h` reads the counters of interface-specification.md "Metrics" (no C++ wrapper for
`integrity.*` and `loan.*`). On host time a `node.last_sweep_end_nanos` that stops moving means no
thread runs the node's `WaitSet`. On simulated time it follows the replay clock, so alone it shows
nothing.

### 2.5 A worker thread ends at the node's stop

A thread the application owns (a driver's grab loop) takes the node's stop from
`this->stopToken()`, a `std::stop_token` that `runNode` stops when the run ends, whatever ended
it: `hypha::requestStop()`, SIGINT or SIGTERM, `failRun()`, a refused start-up. It stops before
the application's destructor runs, so the destructor only joins. `hypha/worker.h` replaces
`ros::ok()`, `ros::Duration::sleep()` and `ros::Rate`:

```cpp
void grabLoop(std::stop_token stop)             // this->stopToken(), copied into the thread
{
    hypha::Rate rate(30.0, stop);               // ros::Rate rate(30)
    do {
        grabAndPublish();
    } while (rate.sleep());                     // false: the node stopped
    // after a failed grab: if (!hypha::sleepFor(stop, std::chrono::milliseconds(100))) return;
}
```

- `sleepFor(stop, span)` and `sleepUntil(stop, steadyDeadline)` return true when the whole time
  passed and false when the stop ended the sleep or had already come. They are `[[nodiscard]]`
  because a stopped sleep returns at once every time, so a loop that ignores the result spins.
  `span` is a `std::chrono` duration or a `hypha::Duration`.
- `Rate(hz, stop)` or `Rate(Duration, stop)` keeps a grid: the first tick is one period after
  construction; work shortens the wait and never moves the grid. `sleep()` returns true after the
  tick and false at the stop (not, as in ROS, at an overrun). A pass past a tick returns at once;
  a pass past whole periods skips them without a burst and adds them to `missedCount()`, as
  `Timer::missedCount()` does. `reset()` restarts the grid. A rate outside 1 ns to 24 h throws
  `std::invalid_argument`.
- This is host steady-clock time, also on simulated time: a thread has no wait for `/clock`. A
  loop that must follow simulated time is a timer or a cycle.
- The token also ends a `std::condition_variable_any::wait(lock, stop, predicate)` on the worker's
  own queue, and a `std::stop_callback` can wake any other blocking wait.
- Reference: `hypha/worker.h`, `hypha/application_node.h`; thread rules in
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#106-threads).

### 2.6 A hand-over from threads the node does not own

A vendor SDK that calls back on its own threads (a lidar's cloud, IMU and fault callbacks), or a
blocking device read, must not publish from there: `Publisher::publish()` runs on one thread at a
time. `hypha/handover.h` is the bounded queue between those threads and the one worker that owns
the publishers, as ROS 1's callback queue was:

```cpp
hypha::Handover<Cloud, Imu> queue(8U, this->stopToken());          // 8 of each kind
hypha::Handover<Cloud, Imu> queue({2U, 400U}, this->stopToken());  // 2 clouds, 400 samples

queue.push(toRos(cloud));                       // any thread; never waits
while (auto item = queue.pop()) {               // the worker; ends at the node's stop
    std::visit([this](../const auto& m) { this->send(m); }, *item);
}
```

- A kind at its depth drops its oldest message. Every drop is counted (`dropped()` for all kinds,
  `dropped<Kind>()`), `push()` still returns true, and the log warns at most once a second. Each
  kind has its own depth, so a burst of one never displaces another.
- `pop()` waits and returns messages in push order (one thread's order is kept). `popFor(timeout)`
  also returns empty at the timeout; `stopped()` tells that from the stop. After the stop both
  return what is queued, then empty: the worker drains and ends, and the destructor only joins.
- The stop is the token given at construction, `this->stopToken()` (section 2.5; valid in the
  constructor's initializer list). A default token never stops a wait.
- A `Handover` is neither copyable nor movable; move-only kinds are fine. Each kind appears once:
  send two kinds of one type as two wrapper types.
- The drop count is not in `~/state`; that needs a `NodeState` field and counter registration
  (#233).
- Reference: `hypha/handover.h`; thread rules in
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#106-threads).

### 2.7 Application status: `DiagnosticUpdater`

`~/state` judges a node's inputs. Conditions only the application knows (device absent, fix lost,
rate low) are named checks, written as in ROS's `diagnostic_updater`: a status task with a name, a
level and a message. A check declared once reaches two readers:

- `~/state` gets one row per check (`NodeState.checks`); the node's state follows it (below)
  and `hypha top` shows it.
- `/diagnostics` gets the same checks as one `diagnostic_msgs/DiagnosticArray`, which a ROS
  `diagnostic_aggregator` reads, when the updater has a sink.

`hypha/diagnostic_updater.h` (the updater and tasks), `hypha/diagnostic_status.h` (the status a
task fills) and `hypha/diagnostic_functions.h` (rate and stamp checks) are not in
`hypha/hypha.h`. Why one mechanism and not two: [features.md](../features.md) section 4,
"Application status".

The updater is a tier-2 companion (`crates/hypha-cxx/companions/`). It reports through the public
`hypha::reportChecks(owner, checks)` of `hypha/introspection.h`, which a driver may also call
directly. `owner` keys one reporter's rows: a second report replaces them, an empty one removes
them. Each `hypha::HealthCheck` has a name (1 to 128 bytes), a level 0 to 3 (`OK`, `WARN`,
`ERROR`, `STALE`) and a message. It returns `InvalidArgument`, or `TooLarge` past 64 checks in
all, and then changes nothing.

A node with no aggregator to feed (most drivers) builds the updater without a sink:

```cpp
#include <hypha/hypha.h>
#include <hypha/diagnostic_updater.h>

class ArenaCamera final : public hypha::ApplicationNode
{
  public:
    ArenaCamera()
    {
        updater_.add("Device", this, &ArenaCamera::diagnoseDevice);
    }

    void setup(hypha::Node& node) override
    {
        // The timer is the period; its task runs on the run thread.
        timer_ = node.timer(hypha::Duration::fromSeconds(1.0), [this] { updater_.forceUpdate(); });
    }

    void started(hypha::Node&) override
    {
        updater_.forceUpdate();  // the first row at once, not after a period
        // ... start the worker that sets connected_ and noImage_
    }

  private:
    // Reads what the worker publishes; never waits for the device.
    void diagnoseDevice(hypha::DiagnosticStatusWrapper& status)
    {
        if (connected_) {
            status.summary(diagnostic_msgs::DiagnosticStatus::OK, "camera connected");
        } else {
            status.summary(diagnostic_msgs::DiagnosticStatus::ERROR, "camera absent");
        }
        status.add("grabs without image", noImage_.load());
    }

    hypha::DiagnosticUpdater updater_;
    hypha::Timer             timer_;
    std::atomic<bool>        connected_{false};
    std::atomic<uint64_t>    noImage_{0};
};
```

With the camera absent, `~/state` says `DEGRADED` with the row `Device: ERROR camera absent`, and
`hypha top` shows it under the node. Once the worker sets `connected_`, the next update says `OK`.

With a sink (an `Output<DiagnosticArray>` or a `Publisher<DiagnosticArray>`), the tasks also go
out on `/diagnostics`:

```cpp
#include <hypha/hypha.h>
#include <hypha/diagnostic_functions.h>
#include <hypha/diagnostic_updater.h>

class Driver final : public hypha::CycleNode
{
  public:
    // [ports.outputs.diagnostics] topic = "/diagnostics"
    Output<diagnostic_msgs::DiagnosticArray> diagnostics{*this, "diagnostics"};
    hypha::DiagnosticUpdater                 updater{diagnostics};

    Driver()
    {
        updater.setHardwareID("lidar");
        updater.setPeriod(hypha::config().optional<double>("diagnostic_period", 1.0));
        updater.add("Connection", this, &Driver::diagnoseConnection);
    }

    void step(const hypha::CycleTime&) override
    {
        updater.update();
    }

    void diagnoseConnection(hypha::DiagnosticStatusWrapper& status)
    {
        if (connected) {
            status.summary(diagnostic_msgs::DiagnosticStatus::OK, "connected");
        } else {
            status.summary(diagnostic_msgs::DiagnosticStatus::ERROR, "device absent");
        }
        status.add("peer", peer);
    }
    // ...
};
```

- Sink: an `Output<DiagnosticArray>` sends in the step that calls `update()`; a
  `Publisher<DiagnosticArray>` sends at once, and a refused publish throws `std::runtime_error`
  with the status. The topic is a line of the parameter file, as for every port. An
  `ApplicationNode` calls `forceUpdate()` from `node.timer(...)`, whose period is then the period.
  `DiagnosticUpdater updater;` has no sink and reports to `~/state` only.
- `~/state` rows: each update replaces the updater's rows in `NodeState.checks`: the task's
  name (without the node's, which `NodeState.node` has), its level (`OK`, `WARN`, `ERROR`,
  `STALE`) and its message. Key/value pairs stay on `/diagnostics`, so put a number that matters
  in the message. A message over 256 bytes is cut and ends in `...`. At most 64 checks per node,
  names of 1 to 128 bytes; an update that would pass them throws `std::runtime_error` (the array
  still goes out, and no row of that update is kept). The state goes out every second, so a row is
  as old as the last update: shorten the period for a fault that must not wait. A destroyed
  updater takes its rows away; `removeByName` drops a row at the next update. Without a `Node` (a
  test of a task) nothing is reported.
- Level to state: `ERROR` and `STALE` make the node `DEGRADED`, as a failing required input
  does (`WAITING` still wins while an input never arrived). `WARN` and `OK` change nothing else. A
  check that cannot say is not one that passed, so `STALE` counts as `ERROR`.
- Failures are statuses: a task that sets nothing reports ERROR "No message was set". A task
  that throws reports ERROR "Exception in diagnostic task: <what>", without the values it added. A
  level outside OK, WARN, ERROR, STALE reports ERROR "invalid level n: ...". The other tasks still
  run. A task that reports STALE reports it as itself.
- Cost: tasks run in the thread that calls `update()` or `forceUpdate()` (the step, or the
  timer on the run thread), once a period. They read what a worker publishes and never wait on a
  device. The report is one call that copies at most 64 short rows under a lock the state reader
  holds as briefly. Nothing runs between two updates.
- Names: each status is named `<node name>: <task name>` and carries the `hardware_id`
  ("unspecified" until `setHardwareID`), as ROS writes them, so a `GenericAnalyzer` matches. The
  array's `header.stamp` is the update's framework time.
- Time: `update()` runs the tasks when a period has passed (default 1 s). The first call only
  starts the period, as ROS's timer does; `forceUpdate()` runs at once. `update(Time)` takes the
  time (`CycleTime::now`); `update()` reads `hypha::now()`, which in a step is the step's time, so
  replays and simulated clocks decide it. Time that goes back restarts the period.
- Tasks: `add(name, function)`, `add(name, object, &Class::method)`, `add(task)` (a
  `DiagnosticTask`, `FunctionDiagnosticTask` or `CompositeDiagnosticTask`, which must outlive the
  updater), `removeByName`, `broadcast(level, message)`. `DiagnosticStatusWrapper` has `summary`,
  `summaryf`, `mergeSummary`, `clearSummary`, `add` (a bool reads `True` or `False`), `addf`,
  `clear`, and `now()`, the update's time.
- Rate and stamp checks. `FrequencyStatus` (`tick()` per event; ERROR with no event in the
  window, WARN outside `[min * (1 - tolerance), max * (1 + tolerance)]`); `TimeStampStatus`
  (`tick(stamp)`: each stamp's age since the last update); `TopicDiagnostic` and
  `HeaderlessTopicDiagnostic` (both, added to the updater: `scan.tick(msg.header.stamp)` before
  `send`). `FrequencyStatusParam` takes pointers to the limits, as ROS does, so a parameter may
  change them; they must outlive it. `DiagnosedPublisher` has no counterpart.
- Threads: one thread calls the updater; a task's `tick()` may come from another.
- Policy: `/diagnostics` has many publishers, so the type maps to `hypha::diagnosticsQos` (64
  publishers, 8 subscribers, depth 128, messages up to 64 KiB), as `/tf` does. An aggregator's
  input needs a `perStep` for the burst of all publishers (section 5.4).

Test with `testing::StepHarness`: `harness.sent(node.diagnostics)` holds the step's array, and
`update(Time)` or a `CycleTime` drives the clock (`crates/hypha-cxx/companions/test/test_diagnostic_updater.cpp`).
A harness runs no node, so an updater that names no node takes the name the harness gives the
`CycleNode` (`StepHarness harness{node, "amcl"}`; `step_harness` by default) and prefixes it as a
started node's name (#349).

## 3. Time and clock

Pace periodic work with a cycle (section 5.4) or `Node::timer()`; there is no blocking wait.
`examples/sim_twin` runs cycles and a timer on the `/clock` of its `sim_clock.cpp`. Reference:
`hypha_base/time.h`, `hypha_base/clock.h`, `hypha/message_stamp.h`, `hypha/cycle.h`
(`CycleTime`, `Hz`); simulated time is execution-model.md §11.

- `/clock`: the framework `/clock` subscriber wakes on every `/clock` publisher's
  notification. `/clock` going back ends a cycle's or timer's run with `ClockRewound`, and
  `runNode` restarts the process.
- Timers: `cancel()` stops calls until `reset()`; a canceled timer counts no missed period
  and costs no wake-up. `reset()` puts the next call one period ahead. `state()` returns a
  `TimerStatus`: `canceled`, `period`, and `untilDue` (empty while canceled), all on the timer's
  clock (framework time on simulated time, else host monotonic). A cancel or reset from a callback
  also holds back a call of that timer still due later in the same turn; from another thread
  during a run each returns `InvalidState`. A callback may create a timer on host time or on the
  node's own simulated clock; it joins before the run next waits. On a simulated clock the node
  does not own, `Node::timer()` throws. Reference: `hypha/node.h` (`Timer`, `TimerStatus`).
- Replay: a plain subscription or timer takes no part in the lockstep: it runs as its sample
  arrives, `hypha::now()` is the clock, and a timer fires once per turn with its missed count
  (execution-model.md §11.2, #153). Only cycles are held, ordered and reported.
- Seconds as `double` must be finite. `Duration::fromSeconds`, `Time::fromSeconds` and
  `Duration * double` throw `std::invalid_argument` for NaN or infinity (a compile error in a
  constant expression), and clamp finite input outside the int64 nanosecond range. Where a throw is
  not allowed, such as a step, `Duration::tryFromSeconds` returns an empty `std::optional` (#126).
- Stamps: there is no implicit `Time` to `RosTime` conversion. Never stamp with `steadyNow()`.
  Check a time computed from an input once, where it enters:

```cpp
status.header.stamp = time.stamp;                      // in a step
status.header.stamp = hypha::toRosTime(hypha::now());  // in a callback
status.header.stamp = hypha::rosTimeFromSeconds(packetSeconds);  // or ...FromNanos(n)
```

On simulated time `hypha::now()` is a placeholder zero until the clock has a value.
`hypha::isClockValid()` says whether a stamp from it is a time: true on host time, and on
simulated time after the first `/clock` sample, `setSimTime` or `enableSimTime`. The run reads
`/clock`, so a constructor or `setup()` sees false.
