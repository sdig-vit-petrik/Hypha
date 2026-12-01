# C++ API: Cycles

Part of the [C++ API guide](../cpp-api.md) (sections 5.4, 5.5). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

### 5.4 Cycle node (L3)

A `hypha::CycleNode` is a class: ports are members and `step()` is a method. Use it for a fixed
set of topics, one rate or set of triggers, and state in one object. The cycle has the node's name.
`examples/speed/src/speed_monitor.cpp` and `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` are
cycle nodes. `scan_cycle` is the reference one: its [README](../../examples/scan_cycle/README.md)
states each input's contract and has a test at three levels (the logic alone, the step through
`StepHarness`, the started cycle on the bus).

```cpp
#include <hypha/hypha.h>
#include <std_msgs/Float64.h>
class Controller final : public hypha::CycleNode {
  public:
    Controller() : hypha::CycleNode() {}
    hypha::Latest<std_msgs::Float64> speed{*this, "topic_speed"};
    hypha::Arrivals<std_msgs::Float64> setpoints{*this, "topic_setpoint"};
    hypha::Output<std_msgs::Float64> command{*this, "topic_command"};
    void setup(hypha::Node&) override {
        this->setRate(hypha::Hz(100.0));
    }
    void step(const hypha::CycleTime&) override {
        if (!this->speed.usable()) {
            return;
        }
        this->command.send({.data = -this->speed->data});
    }
};
int main(int argc, char** argv) {
    return hypha::runNode<Controller>(argc, argv, "controller_node");
}
```

```toml
[ports.inputs.topic_speed]
topic = "/speed"
silence_ms = 100
[ports.inputs.topic_setpoint]
topic = "/setpoint"
silence_ms = 500
[ports.outputs.topic_command]
topic = "/command"
```

Phases: `runNode<App>(argc, argv, nodeName, constructorArguments...)` constructs
`App(constructorArguments...)` and runs, in order: the ABI check (section 2.1), *configuration
loading*, *application construction* (read and validate `hypha::config()` here; no bus yet),
*node creation*, *setup* (`setup(Node&)`: endpoints, rate or triggers), *cycle start*,
*configuration check* (no key left unread), *node report* (section 2), *started*
(`started(Node&)`), *run*. Then the application is destroyed and the `Node` leaves the bus. A
failure logs `node failed in <phase>: <what>`.

Exit codes (0, 2, 70, 78; `hypha/application_node.h`; restarts: tools.md, `hypha launch`):

- 78, a refused configuration: a `hypha::ConfigError` (a `ParameterError` among them) thrown from
  the constructor or `setup()`; a bad `node.name` or `[log]` table, refused when the file loads; and
  `failRun(hypha::ConfigError("..."))` from any thread, for a configuration fault only the running
  application can see (a first frame over the configured limit, a pixel format the device lacks),
  so a supervisor does not restart it. The first report decides the code.
- 70: `failRun(reason)`; a bad `HYPHA_USE_SIM_TIME` or `HYPHA_ENABLE_LOCKSTEP`, a set `HYPHA_REPLAY_LOCKSTEP`, a node name given in
  code, or a name another process holds (all fail *node creation*).
- No exit for `ClockRewound`: `runNode` destroys the application and the node and builds both
  again in the same process, from the same constructor arguments, which it copies. Static and
  global state is not built again. A program with its own `main` creates a new node itself
  (`replay-flow-control.md` §4.4).

Derive an application that owns worker threads or composes cycles
(`examples/sensor_fusion/src/fusion_main.cpp`) from `ApplicationNode`, and one that steps at a rate
or on its triggers from `CycleNode`.

- The rate has one source: `rate_hz` under `[cycle]`, `setRate()` in `setup()`, or triggers
  (`setTrigger(port)` once per trigger port). `rate_hz` with `setRate()` fails the start (`keep
  one`), and so does none (`neither a rate nor a trigger`).
- Port topics. An input takes `{cycle, "name"}`, `{cycle, hypha::Topic{"/x"}}`,
  `{cycle, "name", hypha::Topic{"/x"}}` or `{cycle, ["name",] hypha::sharing(other)}`, then its
  options; an `Output` takes a port name only (`hypha/cycle_latest.h`).
- Start. `start()` binds the ports in declaration order. A failure names cycle, port and status:
  `hypha: cycle 'controller_node': input 'topic_speed': NotAvailable`.
- One `CycleNode` per process. A second step is a composed `hypha::Cycle` (5.5); a second rate
  inside the step is a `CycleTimer` ("A second rate in a step").
- Wake-up: on host time a rate step starts when the run wakes at its deadline: on Linux within
  the kernel's wake-up latency, on macOS late by up to half the wait and at most about 10 ms
  (execution-model.md §11). `CycleTime::now` is the wall time at the step's start, not the deadline.
- Queues: a `Latest` subscriber queues the policy's `maxDepth`, an `Arrivals` its `perStep`
  (section 7), on each topic; a pattern port queues at most `maxDepth` on each topic it matches. The cycle history is sized below the ABI (`buffer_size + 1` for `Latest`,
  `buffer_size + perStep` for `Arrivals`) and counts samples, not bytes.

#### Sharing a topic

`hypha::sharing(first)` makes a port a second view of another port's samples, with its own limit
keys and cursor, in any cycle (`hypha/cycle_input.h`).

#### Queued work, budget and overflow

An `Arrivals` port examines at most `perStep()` samples per step (default 8) and queues that many,
so `perStep()` is at most the `maxDepth` of the port's policy: 32 for `default`, at most 1024 with
a policy of your own (section 7). A larger one throws `std::invalid_argument` naming the policy at
construction, and `runNode` exits 70: a `perStep` fixed in code is a programming error.

A port whose topic is a pattern (`topic = "/*/state"` in its table, or `hypha::Topic{"/*/state"}`;
a `*` is a whole segment, `**` the last) reads every topic that matches when the cycle starts, and a
topic that appears later is not followed. Each matched topic queues at most `maxDepth`, so the
port's `perStep()` may be larger: it bounds what one step reads across all of them (#359). A
watchdog of every node's `~/state` (`reportQos`, `maxDepth` 1) with `perStep(64)` reads each node's
newest state in one step, whatever the rate. Only an input may name a pattern; an output's pattern
is `InvalidTopic`. The
framework cannot tell a number came from the parameter file; to refuse one as a configuration fault
(78), read it with its range:

```cpp
Arrivals<Imu> imu{
    *this, "imu",
    perStep(config("ports.inputs.imu").required<uint32_t>("queue_size", constraints::range(1, 32)))};
```

A sample the age rule refuses still uses a slot. Pending samples beyond a share are the oldest; they
are dropped and counted (execution-model.md §6.5). A `CycleNode` caps all queued ports together
with `arrival_budget` (a positive integer, read at commit) in `[cycle]`, beside `rate_hz`:

- Each queued port asks for its pending samples up to its `perStep()`. Asks above the budget share
  it equally among the ports with work; a port that needs less frees the rest. A remainder smaller
  than the port count goes one sample each, starting from a port that rotates every step.
- `Latest` ports, idle ports, triggers and a `Transforms` port take nothing from the budget. Without
  a budget each port uses only its `perStep()`.
- `rate_hz` and `arrival_budget` are the only keys of `[cycle]`. Another key or a value out of
  range fails the commit, and the log names the key and value. Put root-level keys above the first
  table header. A composed `Cycle` reads none.
- Simulated time steps one deadline at a time; in the lockstep the player or a clock driver
  orders the nodes (execution-model.md §11.1). `hostClock`: `hypha/options.h`.

#### Triggered cycles

`setTrigger(port)` before `start()` adds an `Arrivals` port to the cycle's triggers; the cycle then
runs one step per trigger sample instead of at a rate. Call it once per trigger port; a repeat adds
nothing and order does not matter. The rules are in execution-model.md §6.6;
`crates/hypha-cxx/test/test_triggered_cycle.cpp` runs triggered cycles.

- Order: trigger samples step in send-stamp order, ties in port construction order. In a step
  the port that fired holds its one sample and every other trigger holds none: the port whose
  `samples()` is not empty fired.
- Time: `CycleTime::now`, and so every output's send stamp, is the trigger sample's send time T
  on simulated time (a fallback's own time), and the wall time at the step's start on host time. On
  host time an output therefore does not carry the trigger's stamp: copy the sample's
  `header.stamp`, or read `port.sentAt(0)`, its host-monotonic send time (not a wall time)
  (execution-model.md §6.6 item 2).
- Limits and fallback: each trigger has its own `silence_ms`; `usable()` and `stale()` of every
  trigger judge its newest sample against it in every step. After the shortest `silence_ms` with no
  step, a fallback step runs with every trigger empty, and each trigger past its own limit is
  `stale()`. An untimed trigger (`silence_ms = 0` or `unsupervised`) is never `stale()` and sets no
  fallback; a cycle whose triggers are all untimed runs no fallback and no step before its first
  trigger sample, as a ROS callback with no timeout.
- Deadline: `setDeadline(Time at)`, called inside a step, asks for the next step at `at` with
  no sample, whatever any `silence_ms` says. That step has `CycleTime::atDeadline` true and
  every trigger empty, and logs no stale line for it. A later call replaces the request, a
  sample before `at` steps as usual and leaves it, `clearDeadline()` drops it, and an `at`
  not after this step runs at the next turn. It throws `std::logic_error` outside a step
  and in a rate cycle (execution-model.md §6.6 item 8). A group sent `timeout_sec` after its
  first cloud:

  ```cpp
  void step(const hypha::CycleTime& time) override {
      if (time.atDeadline) {
          this->sendGroup();                              // incomplete: the timeout
          return;
      }
      if (this->group.empty()) {
          this->setDeadline(time.now + timeout);          // the first cloud starts the timer
      }
      this->add(this->cloud.samples());                   // sends and clears a complete group
  }
  ```

- Other `Arrivals` ports hold, in a trigger step, the samples sent up to the trigger sample,
  including those one upstream step sent with it; a later one is in a later step. On simulated time
  that is every sample stamped at or before T, on every port.
- Refused at `start()`: a rate with a trigger ("a rate and a trigger exclude each other"), a
  `Latest` trigger ("the trigger must be an Arrivals port"), and two triggers on one topic through
  `sharing()`.

Newest only: ROS's `queue_size` 1: `Arrivals<Twist> cmd{*this, "cmd", newestOnly}` steps on the
newest pending sample and passes the older ones, as twist_mux's subscribers do.

- On host time a `newestOnly` trigger steps once per turn on the newest of its pending samples, so a
  slow step on a fast topic leaves no backlog; another trigger's sample between them still steps.
- On simulated time a step at T sees samples stamped up to T, and a later stamp is its own step, so
  only a second sample stamped T passes the first. Which sample steps follows from the recording,
  not from when the node got its turn (execution-model.md §6.6 item 7).
- A non-trigger `Arrivals` port with the tag examines one sample per step, the newest, and asks one
  from the `arrival_budget`.
- A passed sample is counted, never silent: `work_limit_drops` of the step's report,
  `bindingHealth().work_limit_drops_total`, and `dropped` of a required input's `~/state` row. The
  queue keeps its `perStep()` depth, so a burst between two turns is not a transport loss, and the
  publishers and topic policy are untouched.
- A plain `subscribe` callback has no counterpart: port a `queue_size` 1 callback as a triggered
  cycle. C ABI: `HYPHA_CYCLE_INPUT_MODE_NEWEST`.

To test a triggered step in a `StepHarness`, `deliver()` the sample of the port that fires, and
`deliver(port, {}, sentAt)` each other trigger with the send time of its newest sample (or keep a
delivery from an earlier step), so its `usable()` is judged as in the cycle.

Clock driver: a rate cycle that drives `/clock` for a simulator: `setClockDriver(options)` with
`setRate()`, before `start()` (`hypha/cycle_runtime.h`, `hypha/cycle_clock_driver.h`;
`crates/hypha-cxx/test/test_clock_driver.cpp`). It shares its acknowledgement rules with `hypha play`
(`replay-flow-control.md` §4.5). The start value goes out with no step; the first step runs at start
+ period, once every name in `participants` acknowledged the start. So a ported simulator publishes
its initial state in that first step, not at the start value as a ROS 1 simulator does with its first
`/clock`. The start value is 0 to, not including, 2^32 s (the range of `/clock` seconds); `start()`
refuses another, naming the range.

A test of a driver needs a participant, and the driver's process is on simulated time, so it
cannot host a cycle that follows the clock. `hypha::testing::ClockParticipant`
(`<hypha/testing/clock_participant.h>`) is one: it answers each `/clock` sample on
`/clock_progress` under its name, from the callbacks of the node's `WaitSet`, and keeps the values
it answered (`clocks()`), each once. Its optional callback runs once per value, before the answer,
so a test input sent there reaches the driver's next step. A driver sends one value several
times, once per round; the callback does not run again for those. Create it before `start()`; a name in
`participants` that never answers fails the run after 30 s.

```cpp
hypha::testing::ClockParticipant peer{"peer", [&](hypha::Time now) { commands.publish(at(now)); }};
Simulator simulator;                      // setClockDriver({.participants = {"peer"}})
ASSERT_TRUE(simulator.start(node).has_value());
ASSERT_TRUE(node.runFor(500_ms).ok());    // steps as fast as the participant answers
```

#### A second rate in a step

A `hypha::CycleTimer` (`hypha/cycle_timer.h`) is the `ros::Timer` of a step: a member the step polls
with its own time, for work at a second rate over the step's state (a 10 Hz status beside a 100 Hz
loop, a gains update, a loop upstream ran from its own timer). It is a value on `CycleTime::now`, so
it ticks the same on host time, simulated time, in a replay and in a `StepHarness`, and two replays
give the same ticks. It adds nothing to the C ABI and allocates nothing.

```cpp
hypha::CycleTimer status{hypha::Hz(10.0)};                  // running; anchored at its first poll
hypha::CycleTimer gains{hypha::Hz(10.0)};                   // gains.stop() in the constructor
hypha::CycleTimer loop{hypha::Duration::fromMillis(10)};    // upstream's 100 Hz timer body

void step(const hypha::CycleTime& time) override {
    if (const auto tick = this->status.poll(time)) {        // first, before the ports
        this->publishStatus(tick.missed());                 // once, missed periods counted
    }
    for (auto n = this->loop.poll(time).periods; n > 0; --n) {
        this->onLoop();                                     // or once per period
    }
    // ... then read the ports; activate() calls gains.start(time), deactivate() gains.stop()
}
```

- `poll(time)` returns a `Tick`: `periods`, the grid instants in (previous poll, now]; `expected`,
  the newest of them (ROS `current_expected`); `elapsed`, the time since the previous tick's step
  (ROS `current_real - last_real`), empty for the first tick after anchoring. A `Tick` is true when
  `periods` is not 0.
- The first poll anchors the grid at the step's time and gives no tick. An early step gets none, a
  late one more than one; the grid never drifts. Periods beyond the first are missed:
  `tick.missed()`, and `missedTotal()` since construction. Running the body once is the hypha timer
  rule (execution-model.md §11); once per period is what a ROS timer did after a slow callback, and
  what a port that must match upstream step for step writes. The count has no cap; the body chooses.
- `stop()` ends the ticks, and a stopped timer misses nothing. `start(time)` starts a stopped timer
  one period after `time`; `start()` anchors it at its next poll. On a running timer either changes
  nothing, as ROS `start()`; `stop()` then `start(time)` re-anchors it.
- Poll it first, in every step, as ROS ran a due timer before the next callback; a step that does
  not poll leaves its periods to the next poll's count. Time that goes back (a host wall-clock step)
  re-anchors the grid.
- It wakes nothing: a tick runs in the first step at or after its instant. In a triggered cycle that
  is a trigger or fallback step, so the shortest `silence_ms` bounds how late it runs. A cycle with
  no fallback (untimed triggers, #238) runs no step while its triggers are silent, and that stretch's
  periods arrive as the next step's count. Work that must run on its own deadline is a rate cycle,
  or in a triggered cycle a `setDeadline()` of its own.

#### Loss counters

Each loss has its own counter (execution-model.md §6.5); do not add them up. iceoryx2 counts no
queue evictions: a transport drop shows only as a gap in `overrun_total`.

| Counter | Reads | Counts |
|---|---|---|
| `lost()` | `Arrivals` | Samples the history overwrote before this port read them. |
| `bindingHealth().overrun_total` | every input | History losses and, for a queued input, transport sequence gaps. A `Latest` input counts neither on host time; on a replay it counts transport gaps and the evictions of execution-model.md §11.1. |
| `bindingHealth().age_rejections_total` | every input | Samples the age rule refused: received, not lost. |
| `bindingHealth().work_limit_drops_total`, `.capture.work_limit_drops` | queued inputs | Samples over the step's share, dropped on purpose, and samples a `newestOnly` port passed for a newer one; `capture.` counts the latest step only. |
| `bindingHealth().cleared_total` | every input | Pending samples a step's `clear()` dropped (below). A rate step leaves none pending. |

#### Topic states of an input port

Enabled or disabled is configuration (the port's `topic`, section 5.3); counting for health is code
(`advisory`). `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` declares its setpoint
`optionalTopic, advisory` and falls back when the port is switched off.

- A disabled port has no subscriber and never a value. The introspection lists it with an empty
  topic, and the node state does not judge it.
- A disabled port reports `NeverArrived`, like an enabled port with no sample yet. Tell them apart
  with `enabled()`, after `start()` or in a `StepHarness`.
- An output follows the same rules; a disabled output has no publisher.
- A failed `start()` reads `hypha: cycle 'control': input 'speed': NotAvailable`, or, with a reason
  from the library, `hypha: cycle '<name>': <StatusName>: <reason>`.

#### Input values

`examples/speed/src/speed_monitor.cpp` reads `usable()`, `verdict()` and `*port` of a `Latest`
input; the headers describe every accessor. Two counters on every input, both wrapping:

- `received()`: samples the source accepted, including those the age rule refused or the history
  overwrote.
- `deliveredCount()`: usable samples that became the value (one per new `Latest` value, each usable
  `Arrivals` sample). Use it as a message counter.

An output's `send()` serializes into one of its `perStep()` loans at once; the messages go out after
the step returns, in `send()` order (execution-model.md §6.1, failures §6.3). The log (module
`hypha`) shows a step exception's text once with the cycle name (no text for a non-`std::exception`).

A step sends at most `perStep()` messages on an output, 1 by default. The bound also sizes the
output's pool of loans, so it is not taken from the inputs. An output that sends once for each sample
of a trigger declares the trigger's bound: `Output<M> filtered{*this, "filtered", perStep(16)}` beside
`Arrivals<M> cloud{*this, "cloud", perStep(16)}`. A send past the bound fails the step with
`ResourceLimit`. The text names the output and its bound and, when a trigger brought more samples than
the bound, that trigger and its `perStep()` (#409):
`hypha: output 'filtered' exceeded its perStep(1) bound in one step (the default is 1); trigger 'cloud' brought 3 samples to this step: an output that sends once for each of them declares its input's bound, perStep(16)`.

- A step stamp that `RosTime` cannot hold fails the step with `InvalidState`; the step is not called,
  and `runNode` returns 70.
- A port's destructor releases its cycle. While the `WaitSet` runs, the destroy is refused: the cycle
  fails at its next tick with `InvalidState` without touching the freed ports, and the node keeps it
  until the `Node` is destroyed. A cycle that outlives its `Node` does nothing when destroyed.
- A stream that sends only what changed (a costmap's update windows) sends its whole state to a
  subscriber that joined (#358). A `latched` output keeps only the last message, which for such a
  stream is a change, not the state. The step compares `subscriberCount()` with the count it saw at
  its last step and sends a snapshot when the count rose:

  ```cpp
  const size_t now = this->grid.subscriberCount().value_or(0U);
  if (now > this->seen) { this->grid.send(fullGrid()); } else { this->grid.send(changedWindow()); }
  this->seen = now;
  ```

  The count is the transport's at that instant, so a subscriber that leaves and one that joins
  within one period cancel out, and the newcomer waits for the next rise or a periodic snapshot. A
  change sent before the step saw the join may reach the newcomer first, so a reader drops changes
  until its first snapshot, as ROS costmap readers do. In a `StepHarness` the count is empty: a
  step test calls the snapshot branch directly.

Reference: `<hypha/cycle_latest.h>`, `<hypha/cycle_arrivals.h>`, `<hypha/cycle_output.h>`,
`<hypha/cycle_input.h>`, `<hypha/cycle.h>`.

#### Test a step without a bus

`hypha::testing::StepHarness` (`<hypha/testing.h>`, not in `hypha/hypha.h`) runs the step of a cycle
that was not started: no node, no shared memory, and a parameter file only for optional ports and
`deliver()`. `crates/hypha-cxx/test/test_cycle_doc_examples.cpp` tests the controller above with it;
the header gives the setters and rules, and `testing.h` lists what a harness step shares with a
started cycle and what it leaves out. `send()` outside a step throws
`std::logic_error("hypha: output '<port>': send() outside a step")`, so a `setup()` that sends fails
start-up: send an initial message from the first step.

What the steps sent. `sent(port)` holds what the last step sent, in send order; the next `step()`
clears it. `allSent(port)` holds what every step sent since the harness was made, each as a
`testing::SentMessage<M>` with `step` (the step's `CycleTime::now`) and `message`. A step that throws
keeps what it sent before the throw. `clearSent()` empties both, for a test that checks a phase of a
run. A test of many steps, or a replay compared with a recording, reads `allSent()` instead of
collecting `sent()` after each step (#419).

Which ports are enabled. The harness predicts what a start would enable, from the parameter file
a `Node` or `ConfigContext` holds when the harness is built.

- An `optionalTopic` port is enabled when its table (`[ports.inputs.<name>]` or
  `[ports.outputs.<name>]`) sets a non-empty `topic`. A missing table or `topic`, `topic = ""`, or no
  file leaves it disabled, so the step takes the unwired branch. The constructor throws `ConfigError`
  for an optional port whose `topic` a start would refuse, or whose entry is a plain string
  (`mag = "/x"`), and `ParameterError` for a `topic` that is not text.
- A port that requires its topic, or sits on a `hypha::Topic{...}` literal, is enabled without a
  check; a start refuses a bad one, the harness does not.
- To test an optional port's branch, wire it in the test's file: `deliver()` to the input gives the
  step its three verdicts (usable, stale, never arrived), and `sent()` keeps what the step sends. An
  enabled output reports a subscriber (`hasSubscribers()` true).
- On a disabled input, `deliver()`, `set()`, `setStale()` and `setStagnant()` throw
  `std::logic_error` naming the table that lacks a `topic`; `setNeverArrived()` is allowed, since it is
  true of a disabled port. A disabled output counts sends and keeps none, so its `sent()` is empty.
- The harness opens no endpoint and checks no table keys but `topic`, `silence_ms` and a service
  port's keys.

Feeding inputs

- `harness.deliver(port, value, sentAt)` gives a `Latest` port a value sent at `sentAt`. Each later
  `step(time)` judges it as a capture does: usable while `time.now - sentAt <= silence_ms` (read at
  `deliver()`, so a `Node` or `ConfigContext` must hold the file), stale after. A port without
  `silence_ms`, without a table, or `unsupervised` never goes stale. `fresh()` is true in the first
  step that finds the value usable; `lastKnown()` keeps a value that was usable once. A value stale in
  its first judged step is never held. A `sentAt` after the step time is stale with age 0 until then
  (a real cycle on simulated time does not admit such a sample at all).
- `set()`, `setStale()` and `setNeverArrived()` state a verdict directly; a later `set()` or
  `deliver()` replaces it. Counters advance as on the bus: the next step counts each given value in
  `received()` and each usable one in `deliveredCount()`, so two values before one step are two
  received, one delivered. `setNeverArrived()` zeroes both.
- `harness.deliver(port, samples, newestSentAt)` does the same for an `Arrivals` port: the samples go
  to the next step only, and each later step judges the port by `newestSentAt`, so a stopped publisher
  gives `Stale` steps. Samples whose newest is already stale in the taking step are not delivered.
- A `Transforms` port of the TF companion gets its transforms through its two `Arrivals` inputs:
  `hypha::testing::deliver(harness, node.tf, {...})` as from `/tf`, `deliverStatic` as from
  `/tf_static` (`<hypha/tf/testing.h>`, [cpp-api/tf.md](tf.md) section 10.1). Lookups answer as in a
  started cycle, from the same buffer, which keeps what earlier steps took.

```cpp
hypha::testing::deliver(harness, node.tf, {odomInMap});  // geometry_msgs::TransformStamped values
hypha::testing::deliverStatic(harness, node.tf, {lidarInBase});
harness.step(node, time);                                // node.tf.lookup("map", "lidar", at) finds it
```

Services: the test is the service peer (`hypha/testing/step_harness_services.h`); there is no
fake server or client.

- `harness.request(port, request, {.client, .sentAt})` delivers a request to a `Requests` port, as
  `rosservice call` would, and returns a probe: `queued()` (no step read it), `deferred()`,
  `replied()` with `response()`, `refused()` or `failed()` with `reason()`, `answeredAt()`, and
  `describe()` for a test message.
- `harness.calls(port)` lists the requests the last step sent on a `Calls` port.
  `harness.answer(port, response)` and `harness.outcome(port, hypha::CallOutcome::Timeout, "after 1
  s")` end its oldest call in flight (`Refused`, `NoServer`, `NotSent`, `ServerLost` or `Timeout`),
  read by the next step, or with a time `at` by the first step after it. With no call in flight they
  throw `std::logic_error`.
- The library runs a harness step's services as a started cycle's on simulated time, so section 8.5
  holds: a step at T reads requests sent before T (by default just before the next step), in order, at
  most `per_step`; answers and calls leave after the step; a request read and left alone is refused; a
  step that throws answers what it read as failed, ends its calls `NotSent`, and passes unread outcomes
  to the next step, where a successful step drops and counts them; a call open past its timeout ends
  `Timeout`.
- `per_step`, `outstanding` and `timeout_ms` are read from the parameter file and refused as a start
  refuses them; a port without a table keeps the defaults.

```cpp
UavManager                  node;  // section 8.6
hypha::testing::StepHarness harness{node};
auto takeoff = harness.request(node.takeoff, {});
harness.step(node, at(0));
ASSERT_EQ(harness.calls(node.switchController).size(), 1U);
harness.answer(node.switchController, {.success = true});
harness.step(node, at(10));
harness.outcome(node.switchTracker, hypha::CallOutcome::Timeout, "after 1 s");
harness.step(node, at(20));                     // disarms: toggle_output first
harness.answer(node.toggleOutput, {.success = true});
harness.step(node, at(30));                     // then arming
harness.answer(node.arming, {.success = true});
harness.step(node, at(40));
ASSERT_TRUE(takeoff.replied()) << takeoff.describe();
EXPECT_EQ(takeoff.response().message, "could not activate the tracker (timeout after 1 s)");
```

Clock: the harness moves no clock. In a started cycle `hypha::now()` returns `CycleTime::now`
during the step; in a harness step it returns the process clock, so step code reads the `CycleTime`
it is given. A test of code that still calls `hypha::now()` sets simulated time itself:
`hypha::enableSimTime(time.now)` once, `hypha::setSimTime(time.now)` before each `step()`,
`hypha::disableSimTime()` at the end. `steadyNow()` is real time and is never set.

Replaying a recording: `hypha::testing::McapReplay` (`<hypha/testing/mcap_replay.h>`) replays an
MCAP file of ROS 1 messages into a harness, so a golden-sample test is one gtest.

- `feed(port)` takes the topic each `Latest` or `Arrivals` input resolves (a table topic needs a
  `Node` holding the parameter file). `feedIfPresent(port)` returns `false` and leaves the port unfed
  when the file lacks the topic, for an input only some recordings hold.
- `next(harness)` delivers one step's samples and returns its `CycleTime`, while `stepDue()`.
  `read<M>(topic)` returns every message of a topic, decoded, with log and publish time, for golden
  outputs.
- Steps lie on the period's grid, as in a replay cycle (execution-model.md §11.1): the first is the
  first multiple after the earliest fed sample, and each step gets the samples whose log time (the
  stamp `hypha play` sends) is strictly before its deadline. Both port kinds get samples through
  `deliver()`, so each step judges a port by its newest sample.
- `endAt(time)` adds the silent tail: steps continue through the last deadline at or before `time`
  (for a golden topic's end, `read<M>(topic).back().logTime`), so a test sees ports go stale and
  outputs follow.
- Link `hypha::testing_mcap` (option `HYPHA_BUILD_TESTING_MCAP`, on by default) beside `hypha::sdk`. A
  refusal throws naming the fault, file and topic. `crates/hypha-cxx/test/test_mcap_replay.cpp` tests
  it against a started cycle on the bus.

```cpp
hypha::testing::StepHarness harness{detector};
hypha::testing::McapReplay  replay{"fixture.mcap", hypha::Hz(20.0)};
replay.feed(detector.position);
while (replay.stepDue()) {
    const hypha::CycleTime time = replay.next(harness);
    harness.step(detector, time);
}
```

#### Input supervision

Give each input that counts for health a silence limit in its table. For an input whose data comes
through a relay (a device driver, the ROS bridge, a gateway), declare its life sign in code:
`arbiter.setAlive(&VehMode::Life_Cnt_Arbiter)` before `start()`. An input from a hypha cycle needs
none, and an unchanging payload is not stagnant
([communication-integrity.md](../communication-integrity.md)).
`examples/sensor_fusion/config/fusion.toml` sets `silence_ms` and `ignored` per sensor.

```toml
[ports.inputs.arbiter]
topic = "/vehicle/mode"
silence_ms = 250
stagnation_ms = 500      # only with setAlive()
ignored = false          # optional; default false
```

The parameter file cannot switch supervision off, and code sets no limit value:

- `silence_ms` is required on an enabled input, `advisory` or not, unless `unsupervised`, and refused
  on an `unsupervised` one. `silence_ms = 0` is no limit. `stagnation_ms` is required with
  `setAlive()` and refused without it.
- A missing required key fails `start()` with `NotAvailable`; a `CycleNode` under `runNode` exits 78
  (a composed cycle exits as the application decides):
  `hypha: cycle '<cycle>': input '<port>': missing key 'silence_ms': an input needs a limit, 0 for none, or the tag hypha::unsupervised: NotAvailable`.
- A limit is 0 (none) or 1 ms to 3600 s; `limitMax(d)` lowers the top for the port. A value outside
  fails `start()`; nothing is clamped. The limit is inclusive: a value exactly `silence_ms` old is
  usable.
- An unknown key fails `start()`, naming port and key. Known keys: `topic`, `ignored`, `silence_ms`,
  `stagnation_ms` with `setAlive()`, and any key the application read before `start()` (section 9,
  port tables).
- A sharing port has no `topic` key. An enabled port without a table name reads no limit and needs
  `unsupervised`, else `start()` fails with `an input without a table has no time limit and needs the
  tag hypha::unsupervised`.
- A port with no silence limit and no `setAlive()` is never stale. A disabled port needs no limits.
  `ignored = true` starts the port with its fault overridden, and fails `start()` on a port with no
  limit.
- The alive value of a `Latest` port is read from its value, of an `Arrivals` port from the step's
  newest sample; a step with no sample keeps the last value.

There is no state enum: `!enabled()`, `received() > 0`, `usable()`, `stale()`, `stagnant()`,
`ignored()` and the cycle's `inputsOk()` answer the questions. `bindingHealth()` returns the counts
with the supervision report; its `.stale` and `.stagnant` show the faults even while `ignored`
overrides them, as the `~/state` row does, while `stale()` and `stagnant()` hide an ignored fault.
Each change is logged once (execution-model.md §6.4 lists the lines). Reference:
`<hypha/cycle_input.h>` (`stale()`, `stagnant()`, `setAlive()`, `setIgnored()`),
`<hypha/cycle_runtime.h>` (`inputsOk()`).

#### A reset: `clear()`

A node that resets (robot_localization's `reset` and `set_pose`, an EKF restart) forgets what its
inputs and TF input hold with `clear()`, in the step:

```cpp
void RosEkf::reset()                        // called from step()
{
    for (OdomInput& input : this->odom_inputs) {
        input.port.clear();                 // hypha::Arrivals<nav_msgs::Odometry>
    }
    this->transforms.clear();               // tf2's tfBuffer_.clear(); static ones stay
    this->filter_.reset();                  // the node's own state, as upstream
}
```

The clear applies when the step returns; the rest of the step still reads its capture. Later steps
see only later samples. Until one arrives the input has no value (`has()` false) and is
`NeverArrived`, and it turns `Stale` when the newest pre-clear sample passes `silence_ms`: a clear
restarts no timer and hides no silent source. A trigger port cannot be cleared (`std::logic_error`).
Dropped pending samples count in `bindingHealth().cleared_total`. A `Transforms` port forgets its
dynamic transforms and keeps the static ones; lookups miss until a new transform arrives. On a
replay a clear at step T forgets what T's cut admitted, the same in every run and `--chunk`. In a
`StepHarness`, `harness.cleared(port)` says whether the last step cleared the port. Rules:
[execution-model.md](../execution-model.md) §6.8.

### 5.5 Cycle composition (L2)

Use `hypha::Cycle` when ports are built at run time, when one state object serves two rates, or when
the ports are not members of a class. The step is a named functor.
`examples/sensor_fusion/src/fusion_main.cpp` builds `sensor_count` inputs this way, and
`examples/sim_twin/src/sim_twin.cpp` runs three composed cycles on `/clock`.

```cpp
struct Relay {
    std::deque<hypha::Latest<std_msgs::Float64>>* inputs;
    hypha::Output<std_msgs::Float64>*             sum;

    void operator()(const hypha::CycleTime&) const {
        double total = 0.0;
        for (const auto& input : *this->inputs) {
            if (input.usable()) {
                total += input->data;
            }
        }
        this->sum->send({.data = total});
    }
};

hypha::Cycle cycle("relay");
std::deque<hypha::Latest<std_msgs::Float64>> inputs;   // a deque: elements never move
for (const std::string& parameter : topicParameters) {
    inputs.emplace_back(cycle, parameter);
}
hypha::Output<std_msgs::Float64> sum{cycle, "topic_sum"};
cycle.setRate(hypha::Hz(50.0));
hypha::require(cycle.start(node, Relay{&inputs, &sum}));
```

A composed cycle reads no `[cycle]` table. Declare it before its ports, so each port is destroyed
first and releases the cycle. The rules of §5.4 apply to its ports, triggers and supervision.
Reference: `<hypha/cycle_runtime.h>`.
