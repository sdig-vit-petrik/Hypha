# C++ API: Cycles

Part of the [C++ API guide](../cpp-api.md) (sections 5.4, 5.5). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

### 5.4 Cycle node (L3)

A `hypha::Node` is a class: ports are members and `step()` is a method. It is the only node type.
Use it for a fixed set of topics, one rate, a set of triggers or a bell, and state in one object. The cycle has the node's name.
`examples/scan_cycle/inc/scan_cycle/scan_cycle.h` is the reference cycle node: its
[README](../../examples/scan_cycle/README.md) states each input's contract and has a test at three
levels (the logic alone, the step through `StepHarness`, the started cycle on the bus).

```cpp
#include <hypha/hypha.h>
#include <std_msgs/Float64.h>
class Controller final : public hypha::Node {
  public:
    hypha::Latest<std_msgs::Float64> speed{*this, "topic_speed"};
    hypha::Arrivals<std_msgs::Float64> setpoints{*this, "topic_setpoint"};
    hypha::Output<std_msgs::Float64> command{*this, "topic_command"};
    void setup() override {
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
*node creation*, *setup* (`setup()`: rate, triggers or bell), *cycle start*,
*configuration check* (no key left unread), *node report* (section 2), *started*
(`started()`), *run*. Then the application is destroyed and the node leaves the bus. The ports
register with `*this`, so `setup()` and `started()` take no argument. A
failure logs `node failed in <phase>: <what>`. The library writes that line and picks the code
(`hypha_lifecycle_end`), so a Rust node exits alike (`hypha_sdk::lifecycle`).

A program with its own `main()` ends the same way with `hypha::endLifecycle(phase, failure, status,
what)` (`hypha/node.h`), which `runNode` calls too. It takes a `HyphaLifecyclePhase` and a
`HyphaLifecycleFailure`, logs the line above for `HYPHA_LIFECYCLE_FAILURE_CONFIG_ERROR` and
`HYPHA_LIFECYCLE_FAILURE_EXCEPTION`, and returns the exit code, or nothing for a run that ended with
`ClockRewound`: build the node again then. `status` is read for `HYPHA_LIFECYCLE_FAILURE_RUN_ENDED`
only. `hypha_gateway` does this.

Exit codes (0, 2, 70, 78; `hypha/node.h`; restarts: tools.md, `hypha launch`):

- 78, a refused configuration: a `hypha::ConfigError` (a `ParameterError` among them) thrown from
  the constructor or `setup()`; a bad `node.name` or `[log]` table, refused when the file loads; and
  `failRun(hypha::ConfigError("..."))` from any thread, for a configuration fault only the running
  application can see (a first frame over the configured limit, a pixel format the device lacks),
  so a supervisor does not restart it. The first report decides the code.
- 70: `failRun(reason)`; a bad `HYPHA_USE_SIM_TIME` or `HYPHA_OPEN_LOOP`, a node name given in
  code, or a name another process holds (all fail *node creation*).
- No exit for `ClockRewound`: `runNode` destroys the application and the node and builds both
  again in the same process, from the same constructor arguments, which it copies. Static and
  global state is not built again. A program with its own `main` creates a new node itself
  (`replay-flow-control.md` §4.4).

An application that owns worker threads gives its cycle a bell and rings it from them (below, and
section 2.5).

- The rate has one source: `rate_hz` under `[cycle]`, `setRate()` in `setup()`, or triggers
  (`setTrigger(port)` once per trigger port). `rate_hz` with `setRate()` fails the start (`keep
  one`), and so does none (`neither a rate nor a trigger`).
- Port topics. An input takes `{cycle, "name"}`, `{cycle, hypha::Topic{"/x"}}` or
  `{cycle, "name", hypha::Topic{"/x"}}`, then its options; an `Output` takes a port name only
  (`hypha/cycle_latest.h`).
- Start. `start()` binds the ports in declaration order. A failure names cycle, port and status:
  `hypha: cycle 'controller_node': input 'topic_speed': NotAvailable`.
- One `Node` per process. A second step is a composed `hypha::Cycle` (5.5); a second rate
  inside the step is polled by the step ("A second rate in a step").
- Wake-up: on host time a rate step starts when the run wakes at its deadline: on Linux within
  the kernel's wake-up latency, on macOS late by up to half the wait and at most about 10 ms
  (execution-model.md §11). `CycleTime::now` is the wall time at the step's start, not the deadline.
- Queues: a `Latest` subscriber queues the default 32 samples, an `Arrivals` its `perStep`
  (section 7). The cycle history is sized below the ABI (`buffer_size + 1` for `Latest`,
  `buffer_size + perStep` for `Arrivals`) and counts samples, not bytes.

#### Ports on one topic

Two ports may read one topic. Each port has its own subscriber, limit keys and cursor. A topic
admits 64 subscribers (section 7).

#### Queued work, budget and overflow

An `Arrivals` port examines at most `perStep()` samples per step (default 8) and queues that many,
so `perStep()` is at most 256, the deepest subscriber queue (section 7). A larger one fails
`start()` with `InvalidArgument`, and `runNode` exits 70: a `perStep` fixed in code is a
programming error. Zero throws `std::invalid_argument` at construction.

A cycle port names one topic: a pattern (`/*/state`) in its table or in code fails `start()`
with `InvalidTopic`. A watchdog of several nodes names each node's `~/state` port. The
framework cannot tell a number came from the parameter file; to refuse one as a configuration fault
(78), read it with its range:

```cpp
Arrivals<Imu> imu{
    *this, "imu",
    perStep(config("ports.inputs.imu").required<uint32_t>("queue_size", constraints::range(1, 32)))};
```

A sample the age rule refuses still uses a slot. Pending samples beyond a share are the oldest; they
are dropped and counted (execution-model.md §6.5).

- `rate_hz` is the only key of `[cycle]`. Another key or a value out of range fails the commit,
  and the log names the key and value. Put root-level keys above the first table header. A
  composed `Cycle` reads none.
- Simulated time steps one deadline at a time; in the lockstep the player or a clock driver
  orders the nodes (execution-model.md §11.1).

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
  `header.stamp` (execution-model.md §6.6 item 2).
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

- Bell: `Cycle::addBell(Duration silence = {})`, called before `start()` (in the constructor or
  `setup()`), returns a `hypha::Bell` that the node gives to its own thread. `ring()` is safe
  from any thread, never blocks and returns `std::expected<void, Status>`: `InvalidState` before
  `start()`, `Disconnected` after the cycle or node is gone. Each ring runs a step with
  `CycleTime::atBell` true and every trigger empty; rings before the step merge into one. A cycle
  with a bell needs no `setTrigger()`. `silence` is zero (none) or a whole number of milliseconds
  from 1 ms to one hour; after it with no step a fallback step runs, as for a trigger's
  `silence_ms`. `addBell()` throws `std::logic_error` for a second bell or after `start()`, and
  `std::invalid_argument` for another limit; `start()` refuses a rate cycle with a bell. A bell is
  not recorded, and a playback replaces a node that a bell steps with its recorded topics
  (execution-model.md §6.6 item 9). This is how a driver's own I/O thread runs a node: the thread
  rings, the step sends through an `Output`, and only the step thread calls hypha (section 2.5):

  ```cpp
  class Camera final : public hypha::Node {
      hypha::Bell bell{this->addBell(500_ms)};           // a silent camera runs a fallback step
      Output<Image> image{*this, "image"};
      void step(const hypha::CycleTime& time) override { // atBell: the driver has a frame
          if (time.atBell) { this->publishFrame(); }
      }
      void onFrame() { static_cast<void>(this->bell.ring()); }   // the driver's thread
  };
  ```

- Other `Arrivals` ports hold, in a trigger step, the samples sent up to the trigger sample,
  including those one upstream step sent with it; a later one is in a later step. On simulated time
  that is every sample stamped at or before T, on every port.
- Refused at `start()`: a rate with a trigger ("a rate and a trigger exclude each other"), a
  `Latest` trigger ("the trigger must be an Arrivals port").

Newest only: ROS's `queue_size` 1: `Arrivals<Twist> cmd{*this, "cmd", newestOnly}` steps on the
newest pending sample and passes the older ones, as twist_mux's subscribers do.

- On host time a `newestOnly` trigger steps once per turn on the newest of its pending samples, so a
  slow step on a fast topic leaves no backlog; another trigger's sample between them still steps.
- On simulated time a step at T sees samples stamped up to T, and a later stamp is its own step, so
  only a second sample stamped T passes the first. Which sample steps follows from the recording,
  not from when the node got its turn (execution-model.md §6.6 item 7).
- A non-trigger `Arrivals` port with the tag examines one sample per step, the newest.
- A passed sample is counted, never silent: `state()->capture.workLimitDrops` of the step,
  `state()->loss.workLimit`, and `dropped` of a required input's `~/state` row. The
  queue keeps its `perStep()` depth, so a burst between two turns is not a transport loss, and the
  publishers are untouched.
- A ROS callback with `queue_size` 1 is a triggered cycle with this tag. C ABI:
  `HYPHA_CYCLE_INPUT_MODE_NEWEST`.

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

#### A second rate in a step

A second rate inside a step (the `ros::Timer` beside a loop) is application code over
`CycleTime::now`. The playground keeps one as `hypha::companions::CycleTimer`
(`ports/hypha_companions/include/hypha/companions/cycle_timer.h`).

#### Loss counters

Each loss has its own counter (execution-model.md §6.5); do not add them up. A transport drop
shows only as a gap in `loss.sequence`.

| Counter | Reads | Counts |
|---|---|---|
| `state()->loss.overflow` | `Arrivals` | Samples the history overwrote before this port read them. |
| `state()->loss.sequence` | every input | Transport sequence gaps, counted only by a queued input (on a replay, by every input). A `Latest` input counts none on host time. |
| `state()->ageRejections` | every input | Samples the age rule refused: received, not lost. |
| `state()->loss.workLimit`, `state()->capture.workLimitDrops` | queued inputs | Samples over the step's share, dropped on purpose, and samples a `newestOnly` port passed for a newer one; `capture.` counts the latest step only. |

#### Topic states of an input port

Enabled or disabled is configuration (the port's `topic`, section 5.3); counting for health is code
(`advisory`). `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` declares its setpoint
`optionalTopic, advisory` and falls back when the port is switched off.

- A disabled port has no subscriber and never a value, and the node state does not judge it.
- A disabled port reports `NeverArrived`, like an enabled port with no sample yet. Tell them apart
  with `enabled()`, after `start()` or in a `StepHarness`.
- An output follows the same rules; a disabled output has no publisher.
- A failed `start()` reads `hypha: cycle 'control': input 'speed': NotAvailable`, or, with a reason
  from the library, `hypha: cycle '<name>': <StatusName>: <reason>`.

#### Input values

`examples/scan_cycle/inc/scan_cycle/scan_cycle.h` reads `usable()` and `*port` of a `Latest`
input, and `examples/scan_cycle/test/test_scan_cycle_step.cpp` reads `verdict()`; the headers describe
every accessor. `received()` counts, wrapping, the samples the source accepted, including those the
age rule refused or the history overwrote.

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
- A port's destructor removes only that port. The cycle keeps running; its step must not use the
  destroyed port. The destructor of the `Cycle` releases it, and tells each port that is still alive
  that its cycle is gone. While the `WaitSet` runs, the destroy is refused: the cycle fails at its
  next tick with `InvalidState` without touching the freed ports, and the session keeps it until
  the session is left. A cycle that outlives its session does nothing when destroyed.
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
the header gives the setters and rules. A harness step runs through the same runner as a started
cycle's step. `send()` outside a step throws
`std::logic_error("hypha: output '<port>': send() outside a step")`, so a `setup()` that sends fails
start-up: send an initial message from the first step.

What the steps sent. `sent(port)` holds what the last step sent, in send order; the next `step()`
clears it. `allSent(port)` holds what every step sent since the harness was made, each as a
`testing::SentMessage<M>` with `step` (the step's `CycleTime::now`) and `message`. A step that throws
sends nothing, as in a started cycle. A test of many steps, or a replay compared with a recording,
reads `allSent()` instead of collecting `sent()` after each step (#419).

Which ports are enabled. The harness predicts what a start would enable, from the parameter file
a `testing::Bus` or `ConfigContext` holds when the harness is built.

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
  `deliver()`, so a `testing::Bus` or `ConfigContext` must hold the file), stale after. A port without
  `silence_ms`, without a table, or `unsupervised` never goes stale. `fresh()` is true in the first
  step that finds the value usable; `lastKnown()` keeps a value that was usable once. A value stale in
  its first judged step is never held. A `sentAt` after the step time is stale with age 0 until then
  (a real cycle on simulated time does not admit such a sample at all).
- `set()`, `setStale()` and `setNeverArrived()` state a verdict directly; a later `set()` or
  `deliver()` replaces it. The counter advances as on the bus: the next step counts each given value
  in `received()`, so two values before one step are two received. `setNeverArrived()` zeroes it.
- `harness.deliver(port, samples, newestSentAt)` does the same for an `Arrivals` port: the samples go
  to the next step only, and each later step judges the port by `newestSentAt`, so a stopped publisher
  gives `Stale` steps. Samples whose newest is already stale in the taking step are not delivered.

Clock: in a harness step, as in a started cycle, `hypha::now()` returns `CycleTime::now`, whatever
the process clock says: a step reads its own time, and simulated time that a test sets
(`hypha::enableSimTime`) does not reach it. The harness moves no clock outside a step. `steadyNow()`
is real time and is never set.

Replaying a recording: `hypha::testing::McapReplay` (`<hypha/testing/mcap_replay.h>`) replays an
MCAP file of ROS 1 messages into a harness, so a golden-sample test is one gtest.

- `feed(port)` takes the topic each `Latest` or `Arrivals` input resolves (a table topic needs a
  `testing::Bus` or `ConfigContext` holding the parameter file). `feedIfPresent(port)` returns `false` and leaves the port unfed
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
`examples/scan_cycle/config/control.toml` sets `silence_ms` on its speed input.

```toml
[ports.inputs.arbiter]
topic = "/vehicle/mode"
silence_ms = 250
stagnation_ms = 500      # only with setAlive()
```

The parameter file cannot switch supervision off, and code sets no limit value:

- `silence_ms` is required on an enabled input, `advisory` or not, unless `unsupervised`, and refused
  on an `unsupervised` one. `silence_ms = 0` is no limit. `stagnation_ms` is required with
  `setAlive()` and refused without it.
- A missing required key fails `start()` with `NotAvailable`; a `Node` under `runNode` exits 78
  (a composed cycle exits as the application decides):
  `hypha: cycle '<cycle>': input '<port>': missing key 'silence_ms': an input needs a limit, 0 for none, or the tag hypha::unsupervised: NotAvailable`.
- A limit is 0 (none) or 1 ms to 3600 s. A value outside
  fails `start()`; nothing is clamped. The limit is inclusive: a value exactly `silence_ms` old is
  usable, and an alive value unchanged for exactly `stagnation_ms` is not stagnant. A gateway route
  uses the same range and edge ([gateway.md](../gateway.md)).
- An unknown key fails `start()`, naming port and key. Known keys: `topic`, `silence_ms`,
  `stagnation_ms` with `setAlive()`, and any key the application read before `start()` (section 9,
  port tables).
- An enabled port without a table name reads no limit and needs
  `unsupervised`, else `start()` fails with `an input without a table has no time limit and needs the
  tag hypha::unsupervised`.
- A port with no silence limit and no `setAlive()` is never stale. A disabled port needs no limits.
- The alive value of a `Latest` port is read from its value, of an `Arrivals` port from the step's
  newest sample; a step with no sample keeps the last value.

There is no state enum: `!enabled()`, `received() > 0`, `usable()`, `stale()` and `stagnant()`
answer the questions. `state()` returns the capture (`verdict`, `late`, `stagnant`, `ok`) with the counts, as the
`~/state` row does. Each change is logged once (execution-model.md §6.4 lists the lines).
Reference: `<hypha/cycle_input.h>` (`stale()`, `stagnant()`, `setAlive()`).

### 5.5 Cycle composition (L2)

Use `hypha::Cycle` when ports are built at run time, when one state object serves two rates, or when
the ports are not members of a class. The step is a named functor. `start()` needs a session:
`runNode` joins it before `setup()`, and a `testing::Bus` joins it in a test.
`crates/hypha-cxx/test/test_cycle_doc_examples.cpp` compiles the example below.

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

A composed cycle reads no `[cycle]` table. Its ports and the `Cycle` may be destroyed in any order.
The rules of §5.4 apply to its ports, triggers and supervision.
Reference: `<hypha/cycle_runtime.h>`.
