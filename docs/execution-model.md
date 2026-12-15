# Execution model

How hypha runs cycles, callbacks, timers and replays. The rules hold for the C++ SDK,
the Rust SDK and the C ABI. A C++ node is a `hypha::Node`: it runs one cycle, and `runNode`
serves its `WaitSet`. Plain callbacks and timers are the Rust SDK's and the C ABI's; in C++ they
exist only as `hypha::testing::Bus` endpoints, for tests ([cpp-api.md](cpp-api.md) §2.8).

A stop (SIGINT, SIGTERM, `requestStop()`, the node going away) takes effect at a dispatch
boundary: a running callback finishes, and the run returns before the next one. Destroy
cycles or the node only after the run has returned. The node owns its cycles and
destroys them with its `WaitSet`.

## 1. Who this is for

Engineers who know ROS 1 (`ros::spin()`, `ros::spinOnce()`, `AsyncSpinner`, `CallbackQueue`).
Several hypha functions have ROS names but behave differently. Read section 2 before you
port a node.

## 2. Quick map from ROS 1

| ROS 1 | hypha | What differs |
|---|---|---|
| `ros::spin()` | `runNode<App>()` | Returns an exit code (cpp-api.md §5.4). Rust: `WaitSet::run()` returns a `RunResult` that you must check. |
| `ros::spinOnce()` | none in a node; `testing::Bus::runFor(limit)` in a test | No one-cycle call; run for a bounded time. |
| `ros::AsyncSpinner(N)`, `MultiThreadedSpinner` | none | hypha creates no thread. Callbacks of one `WaitSet` never overlap. |
| `ros::CallbackQueue`, `getGlobalCallbackQueue()` | `WaitSet` | One per node (`hypha_node_default_waitset`). Samples wait in shared memory. |
| `nh.subscribe(topic, 10, cb)` | an `Arrivals<T>` port and `setTrigger()`, or a `Latest<T>` port | The step runs once per sample, or reads the newest value (sections 6.6, 7). |
| `ros::Rate` + `sleep()`, `ros::Timer` | `setRate()` | Monotonic clock on host time, `/clock` on simulated time. Missed periods never fire as a burst (section 11). |
| a driver's thread that publishes | a bell | The thread calls `bell.ring()`; the step sends (section 6.6 item 9). |
| `ros::ok()` | `hypha::ok()` | Same. |
| `ros::shutdown()` | `hypha::requestStop()` | The run returns, and the bus is released with the node. |
| `const Msg::ConstPtr&` kept | an `Arrivals<M>` sample: keep it; a `View`: keep `toMessage()` | Section 10.3. |
| roscore | none | Nodes find each other through shared memory. |

## 3. The framework creates no thread

Every callback runs on a thread your application created. Nothing runs in the background.

```text
run():
  1. build every attachment once, at run entry
  2. wait on the native WaitSet: a notification, a timer deadline, an operation deadline
  3. take a bounded batch from each ready attachment; call the callback per accepted sample
  4. check for a stop, advance operations, go to 2
```

| Part | What it is |
|---|---|
| Node session | One per process. The first node (`runNode` or a `testing::Bus`) creates it. |
| `WaitSet` | The registrations of a node and the thread that runs them. A node has exactly one. |
| Attachment | One subscription, timer, cycle or housekeeping job, with an id. |
| Callback | Your function, on the thread that called `run()`: a node's step, or a callback of a plain endpoint. |

What follows from this:

- Housekeeping needs a running `WaitSet`. A late subscriber of a latched topic gets
  the last sample when the publisher's `WaitSet` hears the graph event that a subscriber
  creation fires (`hypha/hk/graph/v1`), or when the publisher sends again. Schema records
  need no run: an endpoint writes its record when it opens.
- Attachments may change during a run, on the run's thread, between two work items or
  inside one: a callback may create or detach a subscription, a timer or a cycle. The
  change takes effect at the next work item the run asks for. A cycle whose step is open
  cannot be destroyed (`InvalidState`).
- One thread per node. A slow callback delays every other callback of the node. Work
  that must not wait goes to a thread you create, with your own locking, or to another
  process. A thread of a C++ node never calls hypha: it rings the node's bell, and the step
  sends (section 6.6 item 9).

## 4. Running: `run`, `runFor`, `requestStop`

### Clock domains

On host time, hypha uses two clocks on purpose so a system clock step never moves a
timer, silence limit, or fallback. Under simulated time, every schedule and stamp reads
the simulated clock.

| Concern | Host time | Simulated time |
|---|---|---|
| `hypha::now()`, message & log stamps | UTC wall clock | Simulated clock |
| Replay cuts, simulated deadlines | — | Simulated clock |
| `steadyNow()`, `runFor` limit, callback timing | `CLOCK_MONOTONIC` | `CLOCK_MONOTONIC` |
| Transport send time, sample age, host timers & fallbacks | `CLOCK_MONOTONIC` | Simulated clock |

The Rust core keeps both clocks as `hypha_time::Time` nanoseconds. A host trigger maps a
framework stamp onto the monotonic clock in one private function of the trigger schedule
(`hypha_cycle`): `steady - max(wall - stamp, 0)`.

```cpp
return hypha::runNode<MyNode>(argc, argv, "my_node");   // blocks until something stops it
```

```cpp
hypha::testing::Bus bus("my_test");                     // a test, with its own endpoints
const hypha::RunResult result = bus.run();              // blocks until something stops it
if (!result.ok()) {
    return 1;   // the call failed, or the run reported a failure
}
```

`runNode` serves the node's `WaitSet` on the calling thread until `requestStop()`, a
`failRun()`, or a failure, and returns the exit code of cpp-api.md §5.4. `Bus::run()` (Rust:
`WaitSet::run()`) does the same for plain endpoints. `RunResult` is `[[nodiscard]]`: a failed run
and a stopped run are different outcomes.

`runFor(limit)` is `run()` with a deadline in real time; at the deadline it stops as
`requestStop()` does and reports a normal stop. It always takes its first turn, so due
timers and queued samples are served even on a loaded host. A limit of zero or less is
refused with `InvalidArgument`. Compute a limit from `steadyNow()`, not from framework
time, which can jump or rewind in a replay.

`requestStop()` is the one call another thread may make on a running `WaitSet`. A stop
requested while nothing runs is kept, so the next run returns at once. The C ABI
(`hypha_waitset_request_stop`) reports `InvalidState` in that case; C++ returns nothing.

### 4.1 In place of `ros::spinOnce()`

| You wanted | Do this |
|---|---|
| pump callbacks for a moment | `runFor(limit)` (a test's `Bus`, Rust `WaitSet`) |
| run until told to stop | `runNode`, and `requestStop()` from elsewhere |
| periodic work | a rate (`setRate()`) |
| several inputs, periodically | a `Node` or `Cycle` (section 6.1) |

### 4.2 Restart

A `WaitSet` may run again after it stops. Timers count the stopped time as missed
periods, with no catch-up calls. A cycle's input history carries over, so the first step
judges the kept samples on host time and a value may already be stale. Registrations,
schema caches and sequence state are kept.

## 5. Bounded dispatch

Every turn is bounded, so one busy topic cannot starve a timer or a stop.

| Limit | Default | At the limit |
|---|---|---|
| Registrations per `WaitSet` | 128 | Attach returns `ResourceLimit`. |
| Samples per attachment per turn | 8 | The attachment stays ready; the rotation moves on. |
| Work items before a readiness recheck | 64 | The loop rechecks the native `WaitSet`. |
| Slow-callback budget | a timer's or cycle's period; 10 ms for a subscription | A counter, and a warning at most once per second per callback. |

These are engineering defaults, not safety limits; measure on the target. A bad limit is
refused, never clamped: zero, or a batch above the dispatch budget, is `InvalidArgument`.
The dispatcher rotates over ready attachments with a cursor, and rejected frames count
against the batch, so corrupt traffic is bounded like valid traffic.

The slow-callback budget is the one limit a node sets in its file: `slow_callback_ms` in
`[log]` (0 to 3600000). It replaces the default of every callback of the node; 0 writes no
line and keeps the count in the run report against the default. The line names the callback:
`hypha: callback of topic '/sensing/lidar/points' took 46 ms, budget 10 ms, 9 warnings
suppressed` (or `of timer 100 ms`, `of cycle 'ekf'`). The count is
`slow_callbacks` of one run's report. Only timers, host-time
cycles and subscriptions are timed; a replay cycle on simulated time and a triggered cycle
are not, so simulated time never makes a callback slow. A 10 Hz timer or cycle is judged
against its 100 ms period, so a 45 ms step logs nothing.

### 5.1 Asking a question whose answer arrives later

A callback runs on the thread that must deliver every other answer, so a call that waits
for a round trip would stop the loop that completes it. Such calls are refused inside a
dispatch with `InvalidState`:

- Schema lookups: resolve before the run (Rust `BusNode::resolve_schema_hash`). A later lookup of the same type answers from the cache,
  also inside a callback.

## Parts

| File | Holds |
|---|---|
| [freshness and cycles](execution-model/cycles.md) | 6. Freshness and periodic cycles |
| [notifications and callbacks](execution-model/callbacks.md) | 7. Notifications: every publisher notifies, the reader decides; 8. Wildcard subscriptions; 9. Waiting; 10. Callback rules |
| [timers and replay](execution-model/timers.md) | 11. Timers |
| [delivery styles and troubleshooting](execution-model/troubleshooting.md) | 12. One subscriber, one delivery style; 13. What will surprise you; 14. When a callback never runs; 15. Related documents |
