# C++ API

A task guide to the C++ SDK: for each task, what to write and which program under
[examples/](../examples/README.md) does it. Each class and method is documented in its
public header (section 13 lists them). The run and its timing are in
[execution-model.md](execution-model.md), pitfalls in
[engineering-traps.md](engineering-traps.md), the C ABI in
[interface-specification.md](interface-specification.md).

A node includes `<hypha/hypha.h>`. Opt-in headers: `<hypha/testing.h>` for the step harness
(section 5.4), and the tier-2 companions, such as the TF tools under `<hypha/tf/...>`
(section 10).

`hy` is a namespace alias of `hypha` (`hy::Node` is `hypha::Node`), declared in
`hypha_base/short_namespace.h`. Types, lookup, specializations (`hypha::QosOf`) and compiler
messages keep the name `hypha`. A program with its own global `hy` defines
`HYPHA_NO_SHORT_NAMESPACE` before the first hypha include. This guide writes `hypha::`.

| Task | Section | Example |
|---|---|---|
| A node that steps over its inputs at a rate | [1](#1-quick-start), [5.4](cpp-api/cycles.md) | `examples/speed`, `examples/scan_cycle` |
| A program with its own `main()` and a bounded run | [2](cpp-api/nodes.md) | `examples/sensor_fusion/src/probe_main.cpp` |
| Time, timers, simulated time | [3](cpp-api/nodes.md) | `examples/sim_twin` |
| Publish outside a cycle | [4](cpp-api/publish-subscribe.md) | `examples/sim_twin/src/sim_clock.cpp` |
| Handle each message as it arrives | [5](cpp-api/publish-subscribe.md), [5.2](cpp-api/publish-subscribe.md) | `examples/sensor_fusion/src/probe_main.cpp` |
| Optional and advisory inputs | [5.3](cpp-api/publish-subscribe.md) | `examples/scan_cycle` |
| Triggered cycles, a `/clock` driver, latched outputs, `failRun()` | [5.4](cpp-api/cycles.md) | `crates/hypha-cxx/test/test_triggered_cycle.cpp`, `test_clock_driver.cpp` |
| Ports built at run time | [5.5](cpp-api/cycles.md) | `examples/sensor_fusion` |
| Raw bytes and loans | [6](cpp-api/publish-subscribe.md) | `examples/large_payload`, `examples/bench` |
| A service policy for a topic | [7](cpp-api/qos.md) | `examples/large_payload/inc/large_frame_qos.h` |
| Services | [8](cpp-api/services.md) | `crates/hypha-cxx/test/test_cycle_services.cpp` |
| Parameters and lists | [9](cpp-api/parameters.md) | `examples/sensor_fusion`, `examples/scan_cycle` |
| Transforms | [10](cpp-api/tf.md) | `crates/hypha-cxx/test/test_transforms_port.cpp` |
| Logging | [11](cpp-api/logging.md) | `examples/speed`, `examples/scan_cycle` (`[log]` in `config/*.toml`) |
| Large payloads and sensor pipelines | [12](cpp-api/pipelines.md) | `examples/large_payload`, `examples/bench` |

## 1. Quick start

A node whose work is one step over its inputs is a `hypha::CycleNode`: ports are members,
`step()` is a method, and the ports read their topics from the parameter file
(`examples/speed/src/speed_monitor.cpp` is a full one):

```cpp
#include <hypha/hypha.h>
#include <geometry_msgs/Pose.h>
#include <geometry_msgs/Twist.h>

class Follower : public hypha::CycleNode {
    hypha::Latest<geometry_msgs::Pose> pose{*this, "pose"};
    hypha::Output<geometry_msgs::Twist> command{*this, "command"};
    void step(const hypha::CycleTime&) override {
        if (pose.usable()) command.send(follow(*pose));   // follow() is the application's
    }
};

int main(int argc, char** argv) {
    return hypha::runNode<Follower>(argc, argv, "follower");
}
```

The parameter file is the program's one argument:

```toml
[cycle]
rate_hz = 50.0

[ports.inputs.pose]
topic = "/pose"

[ports.outputs.command]
topic = "/cmd_vel"
```

A node that handles each message as it arrives uses callback endpoints:

```cpp
#include <hypha/hypha.h>
#include <geometry_msgs/Pose.h>
#include <sensor_msgs/LaserScan.h>

void onScan(const hypha::Subscriber<sensor_msgs::LaserScan>::ConstPtr& scan);

int main() {
  hypha::Node node("my_node");
  auto pub = node.advertise<geometry_msgs::Pose>(hypha::Topic{"/pose"});
  auto sub = node.subscribe<sensor_msgs::LaserScan>(hypha::Topic{"/scan"}, onScan);
  const hypha::RunResult result = node.run();
  return result.ok() ? 0 : 1;
}
```

`hypha::Topic{...}` is a topic fixed in code; a bare string names a port table of the
parameter file (section 9). A default-constructed `hypha::Node` is a handle to the process
session, for code without the `Node` at hand (`hypha::Node().advertise<T>(...)`). It needs a
named `Node` first, or it throws `... failed: InvalidState: no session exists; create a named
hypha::Node first`.

In the object form the endpoints are members, and `hypha::bind` makes a member function the
callback. `hypha::bind<&C::onInput>(*this, index)` binds leading arguments, such as which of
several inputs a sample came from:

```cpp
#include <hypha/hypha.h>
#include <hypha_log/hypha_log.h>
#include <sensor_msgs/Imu.h>

HYPHA_LOG_MODULE_INIT("attitude_node")

class AttitudeNode {
 public:
  AttitudeNode()
      : node_("attitude_node"),
        out_(node_.advertise<sensor_msgs::Imu>(hypha::Topic{"/attitude"})),
        in_(node_.subscribe<sensor_msgs::Imu>(
            hypha::Topic{"/imu"}, hypha::bind<&AttitudeNode::onImu>(*this))) {}

  hypha::RunResult run() {
    return this->node_.run();   // calls onImu on this thread for each message
  }

 private:
  void onImu(const hypha::Subscriber<sensor_msgs::Imu>::ConstPtr& imu) {
    if (!this->out_.publish(*imu)) {
      HYPHA_LOG_WARN_THROTTLE(1.0, "attitude not sent: {}",
                              this->out_.lastPublishStatus().name());
    }
  }

  hypha::Node node_;
  hypha::Publisher<sensor_msgs::Imu> out_;
  hypha::Subscriber<sensor_msgs::Imu> in_;
};
```

A `Node` must exist before an endpoint; `runNode` creates it for an application. A node that
reacts to messages and runs until stopped is a `hypha::ApplicationNode` whose `setup(Node&)`
creates its endpoints ([ros1-migration-guide.md](ros1-migration-guide/application-node.md#102-the-application));
the `main()` forms are for bounded probes and tools (section 2). SIGINT and SIGTERM make
`ok()` false and stop the run. `crates/hypha-cxx/test/test_quick_start_doc_examples.cpp` and
`test_cycle_doc_examples.cpp` (sections 5.4, 5.5, 10.1) compile these examples.

## Parts

| File | Sections |
|---|---|
| [Messages](cpp-api/messages.md) | 1.1 |
| [Nodes, time and clock](cpp-api/nodes.md) | 2, 3 |
| [Publishing and subscribing](cpp-api/publish-subscribe.md) | 4 to 6 |
| [Cycles](cpp-api/cycles.md) | 5.4, 5.5 |
| [Service limits and queues](cpp-api/qos.md) | 7 |
| [Services](cpp-api/services.md) | 8 |
| [Parameters](cpp-api/parameters.md) | 9 |
| [Coordinate frame transforms](cpp-api/tf.md) | 10 |
| [Logging](cpp-api/logging.md) | 11 |
| [Event-driven sensor pipelines](cpp-api/pipelines.md) | 12 |

## 13. Complete API reference

The reference is the doc comments of the public headers; no build runs Doxygen (`docs/Doxyfile`
renders them for a reader who has it). Every result type prints as a name: `Status::name()`, and
`hypha::name()` of a `TransformError`, an `InputVerdict` or a `StopReason`; a value outside the enum
reads `"Unknown"`. `<hypha/hypha.h>` includes all of them except `hypha/testing.h` and the
companions: the three `hypha/diagnostic_*.h`, `hypha/sequence.h` and `hypha/tf/*.h`.

| Header | Holds |
|---|---|
| `hypha/node.h` | `Node`, `RunResult`, `StopReason`, `Timer`, `ok`, `nodeName`, `requestStop` |
| `hypha/application_node.h` | `ApplicationNode`, `runNode`, `failRun`, `stopToken`, the exit codes |
| `hypha/worker.h` | `sleepFor`, `sleepUntil`, `Rate`: a worker's sleep and rate, ended by the node's stop |
| `hypha/handover.h` | `Handover<Kinds...>`: the bounded queue from foreign threads to the publishing worker, with counted drop-oldest |
| `hypha/callback.h`, `hypha/topic.h` | `bind<&Class::method>(object)`; `Topic`, `validateTopicName` |
| `hypha/options.h`, `hypha/qos.h` | The option tags; `Qos`, `QosOf`, `defaultQos`, `tfQos`, `imageQos`, `cloudQos`, `mapQos` |
| `hypha/message_size.h` | `serializedSize(message)`, `serializedSize(head, loanedBytes)`: the bound of a payload |
| `hypha/publisher.h`, `hypha/subscriber.h` | `Publisher<M>`, `Subscriber<M>`, `MessagePtr<M>` |
| `hypha/cycle.h` | `Hz`, `CycleTime`, `InputVerdict`, `CycleHealth`, `BindingHealth` |
| `hypha/cycle_node.h` | `CycleNode`; it includes `cycle_runtime.h` (`Cycle`), `cycle_latest.h`, `cycle_arrivals.h` (with `cycle_arrivals_merge.h`: `visitArrivalsInOrder`), `cycle_output.h`, `cycle_input.h` (with `cycle_sharing.h`: `sharing`), `cycle_supervision.h`, `cycle_port.h` |
| `hypha/testing.h` | `testing::StepHarness` |
| `hypha/sequence.h` | `Sequence<Srv>` and `Task<T>`: a chain of service calls in the steps of a cycle; `call`, `sleepFor` and `until` to await (section 8.6) |
| `hypha/tf/transforms.h`, `hypha/tf/transform_buffer.h`, `hypha/tf/broadcaster.h`, `hypha/tf/transform_check.h`, `hypha/tf/buffer_core.h`, `hypha/tf/testing.h` | `Transforms`; `TransformBuffer`; `TransformBroadcaster`, `StaticTransformBroadcaster`; `TransformError`, `TransformTopics`, `transformRefusal`; `tf::BufferCore`; `testing::deliver`, `testing::deliverStatic` (section 10) |
| `hypha/raw_api.h`, `hypha/raw.h` | Raw endpoints, `lookupDefinition`, `listNodes`; `RawSample`, `NodeInfo`, `Metric`, `SubscriberMetrics` |
| `hypha/diagnostic_updater.h`, `hypha/diagnostic_status.h`, `hypha/diagnostic_functions.h` | `DiagnosticUpdater`, `DiagnosticTask` and its two kinds; `DiagnosticStatusWrapper`; `FrequencyStatus`, `TimeStampStatus`, `TopicDiagnostic`, `HeaderlessTopicDiagnostic` |
| `hypha/status.h` | `Status`, `ConfigError`, `require` |
| `hypha/config.h` | `config()`, `ConfigView`, `ParameterError`; it includes `config_file.h` (`ConfigContext`, `ConfigFile`), `config_list.h` (`ConfigList`), `config_matrix.h` (`Matrix`) and `constraints.h` (`constraints`) |
| `hypha/camera_info.h` | `readCameraInfo`, `readCameraInfoIfPresent`, `writeCameraInfo`: the calibration in TOML as `sensor_msgs::CameraInfo` |
| `hypha/introspection.h`, `hypha/metrics.h` | `introspect`, `nodeState`, `reportChecks`, `HealthCheck`; `metrics`, `metric` |
| `hypha_base/time.h`, `hypha_base/clock.h`, `hypha/message_stamp.h` | `Duration`, `Time`, literals; `now`, `isClockValid`, `steadyNow`, simulated time; `toRosTime`, `rosTimeFromSeconds`, `rosTimeFromNanos`, `fromRosTime` |
| `hypha_base/short_namespace.h` | the alias `hy` of `hypha`; `HYPHA_NO_SHORT_NAMESPACE` leaves it out |
| `hypha_log/hypha_log.h` | The `HYPHA_LOG_*` macros |
| `hypha/hypha_ffi.h` | The C ABI below them all: [interface-specification.md](interface-specification.md) |
