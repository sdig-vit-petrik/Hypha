# Migrate a ROS 1 node: the procedure

Part of [Migrate a ROS 1 node](../ros1-migration-guide.md).

## 3. Procedure

### Step 1: Make the inventory

Read the ROS node, its launch files, its YAML parameter files and its tests. Write this table in your
notes. Do not write code yet.

| Item | Record |
|---|---|
| Subscriptions | Topic, type, queue size, callback, and what the callback does: *stores the latest value* or *does work for each message*. |
| Publications | Topic, type, where it is published (callback or timer), latched or not. |
| Timers | Period, callback. |
| Parameters | Name, type, default, where it is read; values from launch and YAML files. |
| Remaps and namespaces | Every `<remap>`, `ns=`, relative topic name. |
| Services | Name, type, server or client, timeout. |
| Time | Uses of `ros::Time::now()`, `header.stamp`, `ros::Duration`, `use_sim_time`. |
| Own staleness checks | Every place the code compares a message time with now. |
| Diagnostics | Each `diagnostic_updater` task and topic diagnostic: name, levels, values, period; the `/diagnostics` consumers (section 4). |
| TF | Broadcaster, static broadcaster, listener. |
| Tests | Each test file, its framework, and whether it needs a ROS master. |
| Items of [section 7](reference.md#7-stop-and-ask) | Each one. |

Check: every subscription, publication, timer and parameter has one row. If the table has an item of
section 7, stop and ask.

### Step 2: Design the cycle

Map the inventory to one cycle per timer rate or per set of event inputs.

- A node with one timer has one rate cycle.
- A node with no timer, whose work runs in the callbacks of one or several subscriptions, has one
  triggered cycle with those inputs as triggers.
- A second timer whose callback works on the node's state (a slower loop, a status publish, a gains
  update) is a grid the step polls first: `hypha::companions::CycleTimer` of Hypha-playground's
  `ports/hypha_companions`.
- One process has one `CycleNode`. A second step with inputs of its own is a composed `hypha::Cycle` with
  its own name.

| ROS 1 | hypha cycle |
|---|---|
| Timer callback that computes and publishes | The cycle node's `step()`, at `rate_hz` in `[cycle]`. |
| Each subscription whose callback computes and publishes, in a node with no timer | A `hypha::Arrivals<T>` member made a trigger with `setTrigger(port)` in `setup()`, one call per such subscription, and no `rate_hz`. `step()` runs once per sample of any trigger: the port that fired holds that one sample in `samples()`, every other trigger none. The step calls the original callback of the port whose `samples()` is not empty. |
| Subscription whose callback only stores the latest value | A `hypha::Latest<T>` member. |
| Subscription whose callback does work per message (counts, integrates, buffers, filters) | A `hypha::Arrivals<T>` member. The step calls the original callback once per sample, in order. |
| Publisher | A `hypha::Output<T>` member; call `send(message)`. |
| Member variables the logic changes | Members of the cycle node. Use the original logic class as a member when there is one. |
| Constant tuning (`gain`, limits) | Members, read from TOML in the constructor or `setup()`. |
| Own staleness check (`now - stamp > timeout`) | The port's `silence_ms` (carry the old timeout's value); read `usable()` or `stale()`. Delete the timeout parameter. A use of the source time as data stays (logic). |
| A timeout of 0.0 (valid until replaced, as `twist_mux`'s locks and inputs) | `silence_ms = 0` in the port's table: no time limit; `NeverArrived` before the first sample, `Usable` after, never stale. Code that treated an expired input and a never-set untimed one differently reads `port.untimed()`, not `silence_ms`. An input that may never be published (a pause switch) is also `advisory`, so `~/state` does not wait for it. A trigger with `silence_ms = 0` runs no fallback of its own. Leaving the key out is refused: there is no untimed input by omission. An input with no limit in any deployment is tagged `unsupervised` instead. |
| A store-then-take buffer between callback and timer (input image, slot, double buffer) | Delete it: the `Latest` port is the buffer. Read `*port` when `fresh()`; `lastKnown()` holds the old value. |
| A second `ros::Timer` (a 10 Hz status beside a 100 Hz loop, a gains timer) | A `hypha::companions::CycleTimer` member (Hypha-playground's `ports/hypha_companions`) at that rate. The first lines of `step()` poll it: `if (timer.poll(time)) { onTimer(); }`, or `for (auto n = timer.poll(time).periods; n > 0; --n) { onTimer(); }` where the body must run once per period to match upstream. Then the step reads its ports ([cpp-api.md](../cpp-api.md) §5.4, "A second rate in a step"). |
| `timer.start()`, `timer.stop()`; `createTimer(..., autostart = false)` | Poll the timer only while it runs. `timer = hypha::companions::CycleTimer{period};` starts it again on a grid anchored at its next poll. |
| `ros::TimerEvent` of that timer | `CycleTimer::Tick::periods` counts the grid instants the poll covered. The step's own `time.now` is `current_real`. |

`silence_ms` judges age from the time the sender sent the sample, not from `header.stamp`. When the old
timeout and `silence_ms` differ, the old timeout decided the behaviour: carry its value. A node that needs
the measurement's age computes it from the payload, as logic.

A `Latest` port gives the same value again in each step while it is usable. That is right for a callback
that only stores a value. A callback with an effect per message (a counter, an integrator, a queue) must
use an `Arrivals` port, or it runs too often.

A triggered cycle ([execution-model.md](../execution-model.md) §6.6, [cpp-api.md](../cpp-api.md) §5.4,
"Triggered cycles"):

- The trigger port, for example `hypha::Arrivals<nav_msgs::Odometry> ground_truth`, becomes the trigger
  in `setup()` with `this->setTrigger(this->ground_truth)`. Its table in the node's TOML file
  has a `silence_ms` (100, say), and no `[cycle]` table sets `rate_hz`: a rate and a trigger exclude each other.
- Each trigger has its own `silence_ms`. Carry the input's old timeout if it had one, else the longest gap
  the input may have; a timeout of 0.0 is `silence_ms = 0`, a trigger with no limit and no fallback of its
  own.
- When no step ran for the shortest trigger `silence_ms`, a fallback step runs with every trigger's
  `samples().empty()`, and each trigger past its own limit `stale()`; it repeats every shortest
  `silence_ms`. Handle it in `step()`: `estimation_manager` publishes no estimate and logs the input as
  stale.
- In every step each trigger is judged by its newest sample against its own limit, so `usable()` of a
  trigger that did not fire says whether its last sample is still valid. A trigger that may idle for long,
  such as a joystick, is `advisory`, so its silence is no finding of `hypha doctor`.
- On simulated time a step runs at its trigger sample's send time T, sees every other input cut at T, and
  its outputs carry T. On host time the step's time, and its outputs' stamp, is the wall time at the step's
  start, later than the sample's own stamp (execution-model.md §6.6 item 2). The other subscriptions
  become `Latest` or `Arrivals` ports as in the table, and a TF listener a `hypha::Transforms` port
  (Hypha-playground's `ports/hypha_companions`).

A node with several inputs whose callbacks each publish is one triggered cycle with one trigger per
input. Samples at one instant step in port construction order, so a node that chooses between its inputs,
as `twist_mux` does by priority, decides with `usable()` of every trigger and forwards only the sample of
the port that fired; its output is then the same in either order
(`crates/hypha-cxx/test/test_twist_mux_shape.cpp`).

Check: each subscription has one input port, and each publication one output port.

### Step 3: Write the TOML file

Put the file beside the node, for example `config/<node>.toml`. Copy every scalar from the ROS launch and
YAML files, with its TOML type: a number is a number, not text. A YAML list maps to a TOML array, read with
`hypha::config().list(name)` ([cpp-api.md section 9](../cpp-api/parameters.md#9-parameters)).

```toml
gain = 0.5

[cycle]
rate_hz = 100.0

[node]
name = "speed_controller"

# silence_ms: older than this after it was sent, the input is stale.
[ports.inputs.speed]
topic = "/odom_speed"
silence_ms = 200

[ports.inputs.setpoint]
topic = "/speed_setpoint"
silence_ms = 200

[ports.outputs.command]
topic = "~/command"

[log]
level = "info"
console = true

[log.sink.main]
path = "logs/speed_controller.log"
rotation_mb = 5
rotation_count = 3
```

- A topic is absolute (`/odom_speed`) or private (`~/command`, which resolves to `/<node name>/command`).
  A relative ROS name (`odom_speed`) is refused: apply the ROS namespace and remaps by hand and write the
  full result.
- An input the deployment does not wire has `topic = ""` and is declared `optionalTopic`:
  `Latest<Float64> setpoint{*this, "setpoint", optionalTopic}`. The input is then disabled. Any other port
  fails the start when its table or topic is missing or empty. Add `advisory` when node health must not
  judge the input.
- A relative log path resolves against the TOML file's directory.
- `${NAME}` in any string (`[log]` and `include` too) expands from the environment; an unset or empty
  variable stops the node.
- A value that belongs to one input, such as a multiplexer's per-input priority (`priority = 100` in
  `[ports.inputs.joystick]`), is a key of its table beside `topic` and `silence_ms`. Read it with
  `hypha::config("ports.inputs.joystick")` in the constructor or `setup()`, before the cycle starts; an
  input-table key nothing has read by then fails `start()` as unknown, a `silence_ms` typo included. Do
  not repeat the input in a table of the node.
- Port names are unique per direction: each `[ports.inputs.<name>]` is one table, and the same for
  outputs. When an upstream configuration uses one name for two inputs (a velocity input and a lock both
  called `joystick`), rename one in its TOML table and port declaration, for example `joystick_lock`.

Check: every parameter and topic row of the inventory has one TOML entry.

### Step 4: Replace the build glue

Replace `catkin` in `CMakeLists.txt`. Keep the target names, the source lists and the existing comments.

```cmake
find_package(hypha CONFIG REQUIRED)

# Only when the node owns .msg files. One call for each package.
hypha_generate_messages(
  PACKAGE speed_controller_msgs
  MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/msg"
  DEPENDS std_msgs)

add_executable(speed_controller src/speed_controller_node.cpp src/controller.cpp)
target_link_libraries(speed_controller PRIVATE hypha::sdk speed_controller_msgs)
target_compile_features(speed_controller PRIVATE cxx_std_23)
install(TARGETS speed_controller RUNTIME DESTINATION "${CMAKE_INSTALL_BINDIR}")
install(DIRECTORY config/ DESTINATION "${CMAKE_INSTALL_DATADIR}/speed_controller")
```

- hypha's standard message packages (`std_msgs`, `geometry_msgs`, `sensor_msgs`, `nav_msgs`, `tf2_msgs`,
  ...) come with the SDK. Do not copy them into the node.
- The installed binary must find `libhypha_ffi`: set `INSTALL_RPATH` to the directory of `hypha::ffi`, as
  the `scan_cycle` example does, or create the target with `hypha_add_node()`, which links `hypha::sdk` and
  sets the RPATH ([getting-started.md](../getting-started.md)).
- Do not link the library statically.

Check: `cmake -S . -B build -DCMAKE_PREFIX_PATH=<hypha prefix>` configures.

### Step 5: Replace the node glue

Change only the ROS node file (the file with `main` and the ROS node class). Logic files stay as they
are, except the token edits of [section 5](reference.md#5-message-types-and-the-minimal-logic-edits).

The ROS node. `Controller` is ROS-free logic in `controller.h`:

```cpp
#include <ros/ros.h>
#include <std_msgs/Float64.h>
#include "speed_controller/controller.h"

class SpeedControllerNode {
public:
  SpeedControllerNode(ros::NodeHandle& nh, ros::NodeHandle& pnh) {
    pnh.param("gain", gain_, 0.5);
    pnh.param("rate", rate_, 100.0);
    controller_.setGain(gain_);
    speed_sub_ = nh.subscribe("odom_speed", 10, &SpeedControllerNode::speedCallback, this);
    cmd_pub_ = nh.advertise<std_msgs::Float64>("command", 1);
    timer_ = nh.createTimer(ros::Duration(1.0 / rate_), &SpeedControllerNode::timerCallback, this);
  }

  // Measured speed from odometry, in m/s.
  void speedCallback(const std_msgs::Float64::ConstPtr& msg) { controller_.addSpeed(msg->data); }

  void timerCallback(const ros::TimerEvent&) {
    std_msgs::Float64 cmd;
    cmd.data = controller_.update();
    cmd_pub_.publish(cmd);
  }
  ...
};
```

The hypha node file; `controller.h` and `controller.cpp` do not change. Put the cycle node class in a
header of the node (for example `speed_controller_node.h`) so the tests can include it. Here it is in
one file:

```cpp
#include <hypha/hypha.h>
#include <std_msgs/Float64.h>

#include "speed_controller/controller.h"

HYPHA_LOG_MODULE_INIT("speed_controller")

namespace {
using Float64 = std_msgs::Float64;

class SpeedControllerNode final : public hypha::CycleNode
{
  public:
    SpeedControllerNode()
    {
        this->controller.setGain(
            hypha::config().required<double>("gain")
        );
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        for (const Float64& sample : this->speed.samples()) {
            this->controller.addSpeed(sample.data);
        }
        const bool speedUnavailable = this->speed.verdict() == hypha::InputVerdict::Stale ||
                                      this->speed.verdict() == hypha::InputVerdict::NeverArrived;
        if (speedUnavailable) {
            // The response the user approved for missing speed.
            this->command.send({.data = 0.0});
            return hypha::degraded("no speed: commanding 0");
        }
        this->command.send({.data = this->controller.update()});
        return hypha::ready();
    }

    Controller controller;

    // Measured speed from odometry, in m/s.
    hypha::Arrivals<Float64> speed{*this, "speed"};
    hypha::Output<Float64>   command{*this, "command"};
};
}  // namespace

int main(int argc, char** argv)
{
    return hypha::runNode<SpeedControllerNode>(argc, argv, "speed_controller");
}
```

What changed and why:

- The comment on `speedCallback` moved to the port that now carries the same value; no comment was lost.
- `speedCallback` was one line of glue around `controller_.addSpeed(...)`. The loop calls the same logic
  once per message, as ROS did.
- An `Arrivals` port gives a step at most `perStep(n)` samples (default 8): set it above `input rate /
  rate_hz`. The port's queue is the service maximum, so a burst of that size needs no setting.
- `timerCallback` became `step()`, and `cmd_pub_.publish(cmd)` became `send(message)`;
  `controller_.update()` is the same call. The rate is `rate_hz` in `[cycle]`, so the node reads and
  checks no rate.
- The ROS node had no rule for missing speed. The stop output is an approved behaviour change: ask the
  user for it, do not choose it yourself.
- `hypha::runNode` loads the TOML file of `argv[1]` (optional), constructs the node (`hypha::config()`
  works there; the process has not joined the bus), joins the bus, calls `setup()`, starts the cycle,
  checks that every parameter key was read, reports the node state on `~/state`
  and runs until a stop. Its error line names the phase: `node failed in <phase>: <what>`. It returns 78
  when the configuration is refused before the run (the file, an unread key, a
  `hypha::ParameterError`), 70 when the run fails or `failRun(reason)` is called
  (`failRun(ConfigError)`: 78), and 2 for more than one argument. Without the file the node starts with
  no parameters and no `[log]` table, so the first required key stops it.
- `[node].name` overrides the name in code.

When the logic lives in the node class's methods rather than a separate class, keep that class: remove
its ROS members (`ros::Subscriber`, `ros::Publisher`, `ros::Timer`, `NodeHandle`) and constructor glue,
derive it from `hypha::CycleNode`, and add the ports as members. Do not move method bodies.

Check: the node compiles with no ROS header and no `ros::` name.

### Step 6: Port the tests

- gtest tests of logic compile against hypha message types with the include edits of section 5. Do
  not change their assertions or names.
- Tests of a callback or a timer of a cycle node run its `step` through
  `hypha::testing::StepHarness` (`hypha/testing.h`), without starting the node. An `ApplicationNode`'s
  callback has no step and `StepHarness` does not run it: test its logic as here, and its start-up and
  bus as in [section 10.10](application-node.md#1010-test-an-application). Keep the test name and every assertion, and add
  one test for each verdict the ROS test did not cover: usable, stale, never arrived.

```cpp
#include <gtest/gtest.h>
#include <hypha/hypha.h>
#include <hypha/testing.h>

TEST(SpeedControllerStep, CommandsAfterAUsableSpeedArrived)
{
    SpeedControllerNode node;
    node.controller.setGain(0.5);
    hypha::testing::StepHarness harness{node};
    harness.set(node.speed, std_msgs::Float64{4.0});
    hypha::CycleTime time;
    time.now = hypha::Time::fromNanos(1'000'000'000);
    harness.step(node, time);
    EXPECT_EQ(harness.sent(node.command).size(), 1U);
}
```

  - The setters (`set`, `setStale`, `setNeverArrived`, `setStagnant`) give a port what a capture would,
    for `Latest` and `Arrivals` alike (cpp-api.md, "Test a step without a bus").
  - An `optionalTopic` input or output is enabled in the harness only when the test's TOML gives its
    table a non-empty `topic`. With no table, no `topic` or `topic = ""` it is disabled, and `deliver()`,
    `set()`, `setStale()` and `setStagnant()` on it throw.
  - A `Transforms` port gets its transforms from `hypha::testing::deliver(harness, node.tf, {...})`
    (`/tf`) and `deliverStatic(harness, node.tf, {...})` (`/tf_static`), both in `<hypha/tf/testing.h>`
    of Hypha-playground's `ports/hypha_companions`,
    so a step that transforms from a sensor frame
    is tested with that frame's transform, not only with identity frames.
  - The harness moves no clock: the step reads the `CycleTime` it is given, for its decisions and its
    stamps. Ported code that still calls `hypha::now()` gets the process clock in a harness step; until
    it is changed, the test sets simulated time to the step's time (`hypha::enableSimTime`,
    `hypha::setSimTime`). `steadyNow()` is real time and is never set.

  To test the branch behind an optional input, wire it in the test's TOML. The wired input needs a
  `silence_ms` too, which `deliver()` reads:

```toml
[ports.inputs.mag]
topic = "/test/mag"
silence_ms = 100
[ports.outputs.debug]
topic = "/test/debug"
```

```cpp
TEST(ImuFilterStep, ReadsTheMagnetometerWhenItIsUsable)
{
    hypha::ConfigContext        ctx{"test/with_mag.toml"};  // before the harness
    ImuFilterNode               node;
    hypha::testing::StepHarness harness{node};
    harness.deliver(node.mag, sensor_msgs::MagneticField{}, hypha::Time::fromNanos(1'000'000'000));
    hypha::CycleTime time;
    time.now = hypha::Time::fromNanos(1'050'000'000);
    harness.step(node, time);
    EXPECT_EQ(node.mag.verdict(), hypha::InputVerdict::Usable);
}
```

  The `ConfigContext` (or a `Node` that holds the file) must exist before the harness, which reads the
  `topic` then. Only one exists at a time, so the branch for a port that is left out (`topic = ""` or no
  table) is a second fixture with its own file and `ConfigContext`.
- Recorded regression tests (golden fixtures of a ROS bag and the ROS node's outputs): convert each
  ROS 1 bag with `mcap convert` (a ROS 2 bag with `hypha convert`). Replay it through `StepHarness` and
  through the bus (`hypha play --clock` with `hypha record --sync`), keep the ROS comparison rule, and
  report each fixture's agreement. The step replay is one gtest with `hypha::testing::McapReplay`
  (`hypha/testing/mcap_replay.h`; link `hypha::testing_mcap`): it feeds the recorded inputs into the
  harness step by step, on the deadlines and with the sample ages a bus replay gives, and `read<M>()`
  returns the golden outputs decoded. A triggered node is replayed without a rate and with
  `replay.setTrigger(port)` for each trigger. Feed an optional input that only some recordings hold with
  `feedIfPresent(port)`. Replay a recording whose publishers stop early through the silence with
  `replay.endAt(time)`, so the test sees the stale steps and the cleared outputs. Python is needed only to
  generate fixtures (cpp-api.md, "Test a step without a bus").

```cpp
TEST(DetectorGolden, Fixture01MatchesTheRosNode)
{
    hypha::Node                 node("detector_golden", "test/detector_test.toml");
    Detector                    detector;
    hypha::testing::StepHarness harness{detector};
    hypha::testing::McapReplay  replay{"test/fixtures/01.mcap", hypha::Hz(20.0)};
    replay.feed(detector.position);
    replay.feed(detector.markers);
    const std::vector<hypha::testing::Recorded<geometry_msgs::Pose>> golden =
        replay.read<geometry_msgs::Pose>("/detector/pose");
    while (replay.stepDue()) {
        const hypha::CycleTime time = replay.next(harness);
        harness.step(detector, time);
        compareWithGolden(harness.sent(detector.poses), golden, time);
    }
}
```

- An `ApplicationNode` has no step: see [section 10.10](application-node.md#1010-test-an-application).
- rostest tests need a ROS master and do not run under hypha. Port the harness to a test that starts
  the node with a test TOML and drives it with `runFor()`, or to step tests. Keep every case; report a
  case you cannot port.
- Put tests in the node's test folder, in files named for the behaviour they test, with positive and
  negative cases.

Check: every test that existed before still exists and passes, and the step has a test for each
verdict of each input.

### Step 7: Run and verify on the bus

Reading the diff is not verification. Run the binary.

1. Start the node with its TOML file in a shell with `HYPHA_DOMAIN=<name>`, and use that domain for every
   tool and peer below.
2. Run `hypha node info <node>`. Compare its publications and subscriptions with the TOML file: the
   resolved topics. `hypha topic hz` on an output shows the rate.
3. `hypha topic list` shows every inventory topic the node has opened, with its type, sent or not (`-v`
   adds publishers and subscribers). A missing inventory topic has not been opened by anyone yet.
4. With no input publisher, `hypha topic echo /<node>/state` (published by `runNode`) shows the state
   and reason the step returns without its input, and the outputs follow the approved missing-input
   response.
5. Start the input (a peer node, `hypha play`, or `hypha_ros_bridge` from the ROS system). `~/state`
   shows `READY`, and `hypha topic hz` on each output shows `rate_hz`, or the rate the step
   publishes at. `hypha topic delay <input> <output>` is the node's `rostopic delay`: median, p99 and worst
   time from an input to the output it causes, with no payload decoded. `~/state` (`hypha top`) shows the
   step time as median, p99 and maximum, since start and over the last 10 to 20 s.
6. Stop the input. After its `silence_ms`, `~/state` shows the state the step returns for a stale input,
   and the outputs follow the approved stale-input response.
7. Compare the outputs with the ROS node for the same input: record both (`hypha record`), or run the ROS
   node through the bridge beside the hypha node. Replay a recorded input with `hypha play --topics
   <inputs>` and the input topics only: golden outputs must never reach the live output topics. For an
   `ApplicationNode`, `examples/sensor_pipeline/replay_check.sh` runs this replay and compares two outputs
   by stamp ([section 10.9](application-node.md#109-a-runnable-sensor-node-and-its-replay-check)).
8. Negative start checks: remove a required `[ports.inputs.<name>]` table, write a number as text, pass a
   second argument. Each stops the node with a message and a non-zero exit status.
9. `Ctrl-C` stops the node, and the process ends.

Check: each item gave the expected result. Write the results in the change description.

### Step 8: Deploy

Replace the ROS launch file with a `hypha launch` units file ([tools.md](../tools.md)), one unit per node,
with the TOML file as its only argument:

```toml
[[units]]
name = "speed_controller"
exec = "/opt/hypha/bin/speed_controller"
args = ["/etc/hypha/speed_controller.toml"]
restart = "on-failure"
restartDelaySeconds = 1.0

[units.env]
HYPHA_DOMAIN = "robot"
```

Two instances of one binary use two TOML files, with two `[node].name` values and their own port tables.
Every process of one system, tools included, uses the same `HYPHA_DOMAIN`.
