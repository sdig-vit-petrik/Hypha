# C++ API: Nodes, time and clock

Part of the [C++ API guide](../cpp-api.md) (sections 2, 3). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 2. Node lifecycle

An application derives from `hypha::Node` and returns `hypha::runNode<App>(argc, argv, "name")`
from `main` (`examples/scan_cycle`; phases and exit codes in section 5.4). There is one node
type: its ports are members, and it runs a cycle. A test that needs a bus without a node builds a
`hypha::testing::Bus` (section 2.8). Reference: `hypha/node.h` (`Node`, `runNode`, name rules, the
exit codes), `hypha/run_result.h` (`RunResult`), `hypha/topic.h` (`~/x`); the run is
execution-model.md §4.

- Node report: `runNode` publishes `hypha::nodeState()` on `~/state` every second
  ([parameters.md](parameters.md) §9.1). While `~/state` has no subscriber, the state is
  neither built nor sent. A `testing::Bus` publishes no state and refuses no unread
  parameter: a test that needs either calls `hypha::nodeState()` and checks
  `config().unreadKeys()` itself.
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
other ABI call the SDK compares them exactly. A mismatch refuses the start: `Bus` and
`ConfigContext` throw `InvalidState`, `runNode` returns 78 before it reads the parameter file,
the Rust crate refuses `BusNode`, and standard error (not the `[log]` sink) gets
`hypha ABI revision mismatch: SDK expects 1, library reports 2`. Calls that cannot fail, such as
the clock, skip the check; a C ABI caller compares the values itself. The library file name
carries the revision (getting-started.md), so a binary built against another revision does not
find its library: rebuild every consumer.

### 2.2 Waking a node from outside the framework

A wake-up from the node's own thread (an interrupt handler, a driver's callback) is a bell: the
thread calls `bell.ring()` and the node steps (section 2.5). A wake-up from another process is a
small message, such as a `std_msgs/UInt8` code, read by a triggered cycle; every publisher
notifies. Latch it for late starters. There is no payload-free event channel between processes.

### 2.3 Cleaning up

- One session: every node run by `runNode` and every `testing::Bus` of a process joins one
  session (`backend::SessionLease`). The last one destroyed leaves the bus and destroys every
  cycle of the session, whatever the creation order (#97). A default-constructed `Bus` joins
  nothing and does not count (`hypha/testing/bus.h`).
- One name, one file. A second `Bus` keeps the first name and shares the process's parameter
  file (section 9): it names no file or the same one; another file throws, naming both (#208).
- After the session left, a `testing::Publisher` returns false with `lastPublishStatus()`
  `InvalidState`, as the C ABI's loan and send do once the node is destroyed.
- Errors: a start-up error is a failed `start()` (the exit codes of section 5.4) or, in a test, a
  throw from `Bus`, `advertise`, `subscribe` or `timer`, naming the port or topic and status
  (`hypha: ports.outputs.command failed: NotAvailable`). Bad bus data is counted, logged at a
  bounded rate and dropped, never fatal. No exception crosses the C ABI; `hypha::require()`
  turns a `std::expected` into one (`hypha/status.h`).

### 2.4 Counters

`hypha::nodeState()` (`hypha/introspection.h`) returns the node's `~/state` record: its required
inputs, checks and log counters, as `hypha top` shows them. A cycle's step times are
`cycle.health()`. An input port's state is `port.state()`; a test's `testing::Subscriber` has
`sub.state()` ([qos.md](qos.md) §7).

### 2.5 A driver's thread runs the node through a bell

A thread the application owns (a driver's grab loop, a vendor SDK's callback) never calls hypha.
It hands the work to the node's step: `addBell()` in `setup()` returns a `hypha::Bell`, the thread
calls `bell.ring()`, and the step runs once per ring (`CycleTime::atBell`; section 5.4). The step
reads what the thread left, behind the node's own lock or queue, and sends through its
`Output`. `ring()` never blocks and any thread may call it.

The thread takes the node's stop from `this->stopToken()`, a `std::stop_token` that `runNode` stops
when the run ends, whatever ended it: `hypha::requestStop()`, SIGINT or SIGTERM, `failRun()`, a
refused start-up. It stops before the application's destructor runs, so the destructor only joins.
The token replaces `ros::ok()`; a wait that must end at the stop waits on it:

```cpp
void grabLoop(std::stop_token stop)             // this->stopToken(), copied into the thread
{
    std::mutex                  mutex;
    std::condition_variable_any wake;
    auto next = std::chrono::steady_clock::now();
    do {
        grab();                                 // the driver's frame, left for the step
        static_cast<void>(this->bell.ring());   // the step sends it
        next += std::chrono::milliseconds(33);  // ros::Rate rate(30)
        std::unique_lock<std::mutex> lock(mutex);
        wake.wait_until(lock, stop, next, [] { return false; });  // ends at the stop
    } while (!stop.stop_requested());
}
```

- A thread whose only job is a fixed period is a rate, not a thread: `setRate()`.
- The wait is host steady-clock time, also on simulated time: a thread has no wait for `/clock`.
  A loop that must follow simulated time is a rate.
- A bell is not recorded, so a playback does not run a node that a bell steps (section 5.4).
- A `std::stop_callback` can wake any other blocking wait. A blocking read with no timeout never
  sees the stop, and the join waits forever.
- Hypha-playground's `ports/hypha_companions` wraps the wait as `hypha::sleepFor` and
  `hypha::sleepUntil` (`hypha/worker.h`).
- Reference: `hypha/node.h`, `hypha/cycle_runtime.h` (`Bell`); thread rules in
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#106-threads).

### 2.6 A hand-over from threads the node does not own

A vendor SDK that calls back on its own threads (a lidar's cloud, IMU and fault callbacks), or a
blocking device read, must not send from there: an `Output` belongs to the step thread. The
callbacks push into a bounded queue and ring the bell, and the step pops and sends, as ROS 1's
callback queue did. `examples/sensor_pipeline` has one (`CloudQueue`: a mutex, a `std::deque` and a
`std::condition_variable_any` that waits on `stopToken()`; a full queue drops its oldest message
and counts it). Hypha-playground's `ports/hypha_companions` has a general one,
`hypha::Handover<Kinds...>` (`hypha/handover.h`).

### 2.7 Application status: `reportChecks`

`~/state` judges a node's inputs. Conditions only the application knows (device absent, fix lost,
rate low) are named checks: `hypha::reportChecks(owner, checks)` of `hypha/introspection.h`.
`~/state` gets one row per check (`NodeState.checks`); the node's state follows it (below) and
`hypha top` shows it.

- `owner` keys one reporter's rows: a second report replaces them, an empty one removes them.
- Each `hypha::HealthCheck` has a name (1 to 128 bytes), a level 0 to 3 (`OK`, `WARN`, `ERROR`,
  `STALE`) and a message. A message over 256 bytes is cut and ends in `...`.
- It returns `InvalidArgument`, or `TooLarge` past 64 checks in all, and then changes nothing.
- Level to state: `ERROR` and `STALE` make the node `DEGRADED`, as a failing required input
  does (`WAITING` still wins while an input never arrived). `WARN` and `OK` change nothing else. A
  check that cannot say is not one that passed, so `STALE` counts as `ERROR`.
- The state goes out every second, so a row is as old as the last report.

Hypha-playground's `ports/hypha_companions` has ROS's `diagnostic_updater` on it:
`hypha::DiagnosticUpdater` reports its tasks through `reportChecks` and, with a sink, publishes them
as one `diagnostic_msgs/DiagnosticArray` on `/diagnostics` for a ROS `diagnostic_aggregator`.

### 2.8 A test on a bus: `hypha::testing::Bus`

`hypha::testing::Bus` (`hypha/testing/bus.h`) is the session handle of a test. It feeds and watches
the node under test with plain endpoints and runs its wait set on the calling thread. A production
node has none of this: it sends through an `Output`, reads through `Latest` or `Arrivals`, and
takes time from a rate, a trigger or a bell.

```cpp
hypha::testing::Bus bus("my_test");                         // or Bus("my_test", "file.toml")
auto pose = bus.advertise<geometry_msgs::Pose>(hypha::Topic{"/pose"});
auto cmd  = bus.subscribe<geometry_msgs::Twist>(hypha::Topic{"/cmd_vel"}, onCommand);
bus.runFor(hypha::Duration::fromMillis(100));
```

- `bus.advertise<M>(port | Topic, options...)` returns a `testing::Publisher<M>`,
  `bus.subscribe<M>(port | Topic, callback, options...)` a `testing::Subscriber<M>` (a callback
  receives a `testing::MessagePtr<M>`), `bus.timer(period, callback)` a `testing::Timer`,
  `bus.run()` and `bus.runFor(limit)` serve them (execution-model.md §4). Create endpoints
  before the run.
- A default-constructed `Bus` joins no session and uses the process's one when it exists.
- The raw endpoints (`testing::RawPublisher`, `rawPublisher()`, `LoanedBuffer`,
  `subscribeRawOfType()`, `RawSubscriber`, `RawType`, `RawSample`) feed and read bytes under a type
  identity known at run time: a bridge's test or a benchmark. Section 6.
- The header exists only under `HYPHA_FEATURE_TESTING`. The default SDK has it. The vehicle build
  (`-DHYPHA_VEHICLE=ON`) does not install it, and `#include <hypha/testing/bus.h>` fails there
  with an `#error`. `hypha/hypha.h` does not include it, so production code that names a `Bus`
  fails to build in the vehicle build: that is the line between production and test code.
- `testing::StepHarness` and `testing::McapReplay` (`hypha/testing.h`, section 5.4) take a
  `hypha::Node` and need no bus.
- Run time of `runFor`: it builds the wait set and attaches every subscription and timer, then
  takes them down when it returns (#201). A loop of short runs pays that on every call: keep each
  slice at 10 ms or more, or use `run()` with a timer (`cargo bench -p hypha_sdk --bench dispatch`
  measures both). A run dispatches each sample as it arrives, so a longer slice delays no sample.
- A late subscriber of a latched topic gets its sample from the publisher's housekeeping, so the
  publishing process must run its wait set (execution-model.md §3). A schema needs no run: the
  publisher writes its schema record when it is created.

## 3. Time and clock

Pace periodic work with a rate (`setRate()`, section 5.4); there is no blocking wait.
`examples/sensor_pipeline` paces its sensors with a rate or a bell. Reference:
`hypha_base/time.h`, `hypha_base/clock.h`, `hypha/message_stamp.h`, `hypha/cycle.h`
(`CycleTime`, `Hz`); simulated time is execution-model.md §11.

- `/clock`: the framework `/clock` subscriber wakes on every `/clock` publisher's
  notification. `/clock` going back ends a cycle's run with `ClockRewound`, and `runNode`
  restarts the process.
- Rates: a rate cycle runs on its clock (framework time on simulated time, else host
  monotonic). To pause the work, skip it in the step.
- Replay: only cycles take part in the lockstep: they are held, ordered and reported. A
  `testing::Bus` timer or subscriber runs as its sample arrives, `hypha::now()` is the clock, and
  a timer fires once per turn with its missed count (execution-model.md §11.2, #153).
- Seconds as `double` must be finite. `Duration::fromSeconds`, `Time::fromSeconds` and
  `Duration * double` throw `std::invalid_argument` for NaN or infinity (a compile error in a
  constant expression), and clamp finite input outside the int64 nanosecond range. Where a throw is
  not allowed, such as a step, check `std::isfinite(seconds)` first.
- Stamps: there is no implicit `Time` to `RosTime` conversion. Never stamp with `steadyNow()`.
  Check a time computed from an input once, where it enters:

```cpp
status.header.stamp = time.stamp;                      // in a step
status.header.stamp = hypha::toRosTime(hypha::now());  // outside a step
status.header.stamp = hypha::rosTimeFromSeconds(packetSeconds);  // or ...FromNanos(n)
```

On simulated time `hypha::now()` is a placeholder zero until the clock has a value: the first
`/clock` sample, `setSimTime` or `enableSimTime`. The run reads `/clock`, so a constructor or
`setup()` has no clock value yet; take a stamp in a step.
