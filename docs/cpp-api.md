# C++ API

A task guide to the C++ SDK: for each task, what to write and which program under
[examples/](../examples/README.md) does it. Each class and method is documented in its
public header (section 13 lists them). The run and its timing are in
[execution-model.md](execution-model.md), pitfalls in
[engineering-traps.md](engineering-traps.md), the C ABI in
[interface-specification.md](interface-specification.md).

A node includes `<hypha/hypha.h>`. Opt-in headers for tests: `<hypha/testing.h>` for the step
harness (section 5.4) and `<hypha/testing/bus.h>` for `hypha::testing::Bus` (section 2.8). TF tools, `DiagnosticUpdater`, camera calibration, a worker's sleep, a hand-over
queue and the `sensor_msgs` helpers are application code: Hypha-playground's
`ports/hypha_companions` has them (#550).

| Task | Section | Example |
|---|---|---|
| A node that steps over its inputs at a rate | [1](#1-quick-start), [5.4](cpp-api/cycles.md) | `examples/scan_cycle` |
| A test that runs a node on a bus | [2.8](cpp-api/nodes.md) | `examples/scan_cycle/test/test_scan_cycle_bus.cpp` |
| Time, rates, simulated time | [3](cpp-api/nodes.md) | `examples/scan_cycle` |
| A driver's thread that runs a node | [2.5](cpp-api/nodes.md), [5.4](cpp-api/cycles.md) | `examples/sensor_pipeline` |
| Send a message | [4](cpp-api/publish-subscribe.md) | `examples/sensor_pipeline` |
| Read each message, or the newest | [5](cpp-api/publish-subscribe.md), [5.2](cpp-api/publish-subscribe.md) | `examples/sensor_pipeline/src/cloud_processor.cpp` |
| Optional and advisory inputs | [5.3](cpp-api/publish-subscribe.md) | `examples/scan_cycle` |
| Triggered cycles, a `/clock` driver, latched outputs, `failRun()` | [5.4](cpp-api/cycles.md) | `crates/hypha-cxx/test/test_triggered_cycle.cpp`, `test_clock_driver.cpp` |
| Ports built at run time | [5.5](cpp-api/cycles.md) | `crates/hypha-cxx/test/test_cycle_doc_examples.cpp` |
| Large payloads and loans | [4](cpp-api/publish-subscribe.md), [6](cpp-api/publish-subscribe.md) | `examples/large_payload` |
| An input's queue or an output's payload bound | [7](cpp-api/qos.md) | `examples/large_payload/inc/large_frame_type.h`, `examples/sensor_pipeline/inc/sensor_pipeline_bounds.h` |
| Parameters and lists | [9](cpp-api/parameters.md) | `examples/scan_cycle`, `crates/hypha-cxx/test/test_config_views.cpp` |
| Transforms | [10](cpp-api/tf.md) | Hypha-playground `ports/hypha_companions` |
| Logging | [11](cpp-api/logging.md) | `examples/scan_cycle` (`[log]` in `config/*.toml`) |
| Sensor pipelines | [12](cpp-api/pipelines.md) | `examples/large_payload`, `examples/sensor_pipeline` |

## 1. Quick start

A node is a `hypha::Node`: ports are members, `step()` is a method, and the ports read their
topics from the parameter file (`examples/scan_cycle/inc/scan_cycle/scan_cycle.h` is a full one):

```cpp
#include <hypha/hypha.h>
#include <geometry_msgs/Pose.h>
#include <geometry_msgs/Twist.h>

class Follower : public hypha::Node {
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
silence_ms = 200

[ports.outputs.command]
topic = "/cmd_vel"
```

A node has one execution model: a step over its ports. The step runs at a rate (`rate_hz` or
`setRate()`), on each sample of an `Arrivals` port (`setTrigger()`), or on each ring of a bell
(`addBell()`). A node reads and sends only in its step. A ROS node maps as follows:

| The ROS node | The hypha node |
|---|---|
| Sends on a timer | A rate: `setRate()`, and the step sends through an `Output<M>`. |
| Reacts to each message | An `Arrivals<M>` input and `setTrigger()`, or a `Latest<M>` input read at a rate. |
| Runs a driver's thread | A bell: the thread calls `bell.ring()`, and the step sends. Only the step calls hypha. |

`hypha::Topic{...}` fixes a topic in code; a bare string names a port table of the parameter
file (section 9). The node's lifecycle (`setup()`, `started()`, `stopToken()`, `failRun()`) is in
section 2. SIGINT and SIGTERM make `ok()` false and stop the run.
`crates/hypha-cxx/test/test_quick_start_doc_examples.cpp` and `test_cycle_doc_examples.cpp`
(sections 5.4, 5.5, 10.1) compile these examples.

## Parts

| File | Sections |
|---|---|
| [Messages](cpp-api/messages.md) | 1.1 |
| [Nodes, time and clock](cpp-api/nodes.md) | 2, 3 |
| [Publishing and subscribing](cpp-api/publish-subscribe.md) | 4 to 6 |
| [Cycles](cpp-api/cycles.md) | 5.4, 5.5 |
| [Queues and payload bounds](cpp-api/qos.md) | 7 |
| [Parameters](cpp-api/parameters.md) | 9 |
| [Coordinate frame transforms](cpp-api/tf.md) | 10 |
| [Logging](cpp-api/logging.md) | 11 |
| [Event-driven sensor pipelines](cpp-api/pipelines.md) | 12 |

## 13. Complete API reference

The reference is the doc comments of the public headers; no build runs Doxygen (`docs/Doxyfile`
renders them for a reader who has it). Every result type prints as a name: `Status::name()`, and
`hypha::name()` of an `InputVerdict` or a `StopReason`; a value outside the enum reads `"Unknown"`.
A `Status` is not a bool and does not convert to an integer: test it with `ok()`, and cast it
explicitly to reach the code or the C `HyphaStatus`. A call that throws on failure throws
`hypha::StatusError` (a `std::runtime_error`) with `status()` and the library's `reason()`;
`ConfigError` derives from it.
`<hypha/hypha.h>` includes all of them except `hypha/testing.h` and the headers under `hypha/testing/`.

| Header | Holds |
|---|---|
| `hypha/node.h` | `Node`, `runNode`, `ok`, `nodeName`, `requestStop`, `endLifecycle`, the exit codes |
| `hypha/run_result.h` | `RunResult`, `StopReason` |
| `hypha/callback.h`, `hypha/topic.h` | `bind<&Class::method>(object)`; `Topic`, `validateTopicName` |
| `hypha/options.h` | The option tags: `optionalTopic`, `advisory`, `unsupervised`, `newestOnly`, `latched`, `perStep`, `maxPayloadDynamic`, `queueSize` |
| `hypha/message_size.h` | `serializedSize(message)`, `serializedSize(head, loanedBytes)`: the bound of a payload |
| `hypha/loan.h` | `Loan<M>`, from `Output<M>::loan` |
| `hypha/cycle.h` | `Hz`, `CycleTime`, `CycleHealth` |
| `hypha/cycle_runtime.h` | `Cycle`, `Bell`; `node.h` includes it with `cycle_latest.h`, `cycle_arrivals.h` (with `cycle_arrivals_merge.h`: `visitArrivalsInOrder`), `cycle_output.h`, `cycle_input.h`, `cycle_supervision.h`, `cycle_port.h` |
| `hypha/graph.h` | `listNodes`, `listTopics`; `NodeInfo` (name, executable, pid, alive), `TopicInfo` (name, schema hash, publishers and subscribers outside this node) |
| `hypha/input_state.h` | `InputVerdict`, `InputState` (with `InputCapture`, `InputLoss`, `InputTransport`) |
| `hypha/testing.h` | `testing::StepHarness`, `testing::McapReplay` |
| `hypha/testing/bus.h` | `testing::Bus`, `testing::Timer` (not in the vehicle build) |
| `hypha/testing/publisher.h`, `hypha/testing/subscriber.h` | `testing::Publisher<M>`, `testing::Subscriber<M>`, `testing::MessagePtr<M>` |
| `hypha/testing/raw_publisher.h`, `hypha/testing/raw_api.h`, `hypha/testing/raw.h` | `testing::RawPublisher`, `rawPublisher`, `LoanedBuffer`; `subscribeRawOfType`, `RawSubscriber`, `RawType`; `RawSample`: bytes under a type identity known at run time |
| `hypha/status.h` | `Status`, `StatusError`, `ConfigError`, `require` |
| `hypha/config.h` | `config()`, `ConfigView`, `ParameterError`; it includes `config_file.h` (`ConfigContext`, `ConfigFile`), `config_list.h` (`ConfigList`) and `constraints.h` (`constraints`) |
| `hypha/introspection.h` | `nodeState`, `reportChecks`, `HealthCheck` |
| `hypha_base/time.h`, `hypha_base/clock.h`, `hypha/message_stamp.h` | `Duration`, `Time`, `SteadyTime`, literals; `now`, `steadyNow`, simulated time; `toRosTime`, `rosTimeFromSeconds`, `rosTimeFromNanos`, `fromRosTime` |
| `hypha_log/hypha_log.h` | The `HYPHA_LOG_*` macros |
| `hypha/hypha_ffi.h` | The C ABI below them all: [interface-specification.md](interface-specification.md) |
