# Migrate a ROS 1 node: an ApplicationNode

Part of [Migrate a ROS 1 node](../ros1-migration-guide.md).

## 10. Porting an event-driven node: an `ApplicationNode`

Steps 1 to 8 end in a `CycleNode`. This section covers the other target: a `hypha::ApplicationNode` with
typed subscriptions, publishers and timers, started by `hypha::runNode<App>()` like a `CycleNode`.

- Steps 1 (inventory), 3 (TOML), 4 (build), 7 (run on the bus, except its input-verdict items) and 8
  (deploy) apply unchanged.
- The rules of [section 2](../ros1-migration-guide.md#2-rules) apply, except the cycle items. Of
  [section 9](reference.md#9-production-ready-checklist), the items on steps, `silence_ms` and verdicts do not apply;
  the `main`, launch-unit and installed-file items do.
- The names below are in [cpp-api.md](../cpp-api.md) §1, §3, §4, §5, §7 and §9.

### 10.1 Which target

| The ROS node | Target |
|---|---|
| Its work runs from a timer | A rate `CycleNode` (Step 2) |
| Its work runs on each sample of one or several inputs | A triggered `CycleNode`: `setTrigger(port)` once per input (Step 2) |
| It owns worker threads | An `ApplicationNode` |
| It is a shim of a ROS client library (#59) | An `ApplicationNode` |

What a triggered cycle adds over an `ApplicationNode`, and what it costs:

| A triggered cycle adds | It costs |
|---|---|
| A verdict per input (`stale()`, `usable()`), and the input rows of `~/state` | A `silence_ms` for each supervised input, every trigger's included |
| Outputs held until the step succeeds: a failed step publishes nothing ([execution-model.md](../execution-model.md) §6.1) | A fallback step to handle when every trigger is silent for the shortest `silence_ms` |
| Replay order: on simulated time the step runs at the sample's time, with the other inputs cut there, in the order the player settles ([execution-model.md](../execution-model.md) §6.6) | One decode of each sample into its port before the step, and a payload copy in the input's history ([execution-model.md](../execution-model.md) §6.2) |
| | On host time, a trigger older than its port's `silence_ms` runs no step and counts in that port's `age_rejections_total` |

`runNode` gives both targets `~/state`, the refusal of an unread parameter key and the
exit codes of §10.2. An `ApplicationNode` has nothing of the first column: only cycle inputs judge
freshness ([cpp-api.md](../cpp-api.md) §5.1). `Node::run()` calls every callback on one thread, and each
`publish()` goes out at once (the model: [execution-model.md](../execution-model.md) §3, §4, §11.2). Write
the reason for choosing an `ApplicationNode` in the change description.

### 10.2 The application

Write the node as one class and start it with `runNode`; `main` is one line.

```cpp
#include <hypha/hypha.h>

#include <geometry_msgs/PoseStamped.h>
#include <sensor_msgs/PointCloud2.h>

class Locator final : public hypha::ApplicationNode
{
  public:
    // The bus is not joined yet. Read and check the parameters here: a refused value
    // ends the run with exit 78.
    Locator() : gain_(hypha::config().required<double>("gain", hypha::constraints::positive()))
    {
    }

    // Create every subscription, publisher and timer here, and nowhere else. The members
    // hold them.
    void setup(hypha::Node& node) override
    {
        this->scan_ = node.subscribe<sensor_msgs::PointCloud2>(
            "scan", hypha::bind<&Locator::onScan>(*this)
        );  // [ports.inputs.scan]
        this->pose_ = node.advertise<geometry_msgs::PoseStamped>("pose");  // [ports.outputs.pose]
        this->timer_ =
            node.timer(hypha::Duration::fromMillis(100), hypha::bind<&Locator::onTick>(*this));
    }

  private:
    void onScan(const hypha::MessagePtr<sensor_msgs::PointCloud2>& scan)
    {
        geometry_msgs::PoseStamped pose;
        pose.header = scan->header;
        pose.pose.position.x = this->gain_ * static_cast<double>(scan->width);  // the node's logic
        if (!this->pose_.publish(pose)) {
            HYPHA_LOG_WARN_THROTTLE(
                1.0, "pose not sent: {}", this->pose_.lastPublishStatus().name()
            );
        }
    }

    void onTick()
    {
        // periodic work
    }

    double                                       gain_;
    hypha::Subscriber<sensor_msgs::PointCloud2>  scan_;
    hypha::Publisher<geometry_msgs::PoseStamped> pose_;
    hypha::Timer                                 timer_;
};

int main(int argc, char** argv)
{
    return hypha::runNode<Locator>(argc, argv, "locator");
}
```

`runNode` loads the parameter file (`argv[1]`, optional), constructs the class, joins the bus, calls
`setup()`, refuses an unread parameter key, publishes `~/state`, calls `started()`
and runs until a stop. An exception ends the run with `node failed in <phase>: <what>`, `failRun()` with
`application failed: <reason>`, a failed run with `node run failed`. The exit code is for a supervisor:

| Code | Constant | When | `hypha launch` |
|---|---|---|---|
| 0 | `kExitClean` | the run stopped as requested | the unit's restart policy |
| 2 | `kExitUsage` | more than one argument | the unit's restart policy |
| 78 | `kExitConfiguration` | the parameter file, a parameter or an endpoint policy is refused; an unread key; `failRun(ConfigError)` | never restarts |
| 75 | `kExitRewind` | simulated time went back (`Status::ClockRewound`) | always restarts |
| 70 | `kExitRuntime` | anything else, and `failRun(reason)` | the unit's restart policy |

- The constructor and `setup()` throw `hypha::ConfigError` or `hypha::ParameterError` for a refused
  configuration (78); any other exception is 70. `subscribe` and `advertise` throw `ConfigError` for a
  missing or refused port table, so a missing `[ports.inputs.<name>]` exits 78.
- `started(hypha::Node&)` runs after every check, just before the run: start worker threads and send
  latched messages there. Throw to refuse the run (70).
- `failRun("reason")` ends the run as failed from any thread (70). `failRun(hypha::ConfigError("reason"))`
  does the same for a configuration fault found after start (a first frame over the configured limit) and
  returns 78, which `hypha launch` does not restart. The first report decides the code.
- The destructor runs on every way out: its body, then the members (the endpoints), then the node. Stop
  and join every thread of the class in the body.
- A callback runs in the run, on one thread. It must not block.

A custom `main()` that builds a `hypha::Node` is for a bounded probe or tool that ends by itself
([cpp-api.md](../cpp-api.md) §2). It publishes no `~/state`, refuses no unread key and
maps its own exit codes. A node that runs until stopped is never written that way.

### 10.3 Literal topic or port name

`hypha::Topic{...}` names a literal topic fixed in code; a bare string names a port table of the
parameter file. ROS 1:

```cpp
std::string scanTopic;
pnh.param<std::string>("scan_topic", scanTopic, "/scan");   // string parameter
auto scan = nh.subscribe(scanTopic, 5, &Locator::onScan, this);
auto pose = nh.advertise<geometry_msgs::PoseStamped>("pose", 1);
```

hypha, with the topic names in the TOML file, in `setup(hypha::Node& node)`:

```cpp
this->scan_ = node.subscribe<sensor_msgs::PointCloud2>(
    "scan", hypha::bind<&Locator::onScan>(*this));                 // [ports.inputs.scan]
this->pose_ = node.advertise<geometry_msgs::PoseStamped>("pose");  // [ports.outputs.pose]
this->tfOut_ = node.advertise<tf2_msgs::TFMessage>(hypha::Topic{"/tf"});  // a literal topic
```

Assign each endpoint to a member, as in §10.2: an endpoint held by a local dies when `setup()` returns.

```toml
[ports.inputs.scan]
topic = "/lidar/points"

[ports.outputs.pose]
topic = "~/pose"
```

- The `scan_topic` parameter is gone: the topic is the `topic` key of `[ports.inputs.scan]`. A plain entry
  `scan = "/x"` is refused.
- A topic is absolute (`/lidar/points`) or private (`~/pose`, which is `/<node name>/pose`). A relative
  name is refused with `InvalidTopic`.
- An input a deployment may leave unwired takes `hypha::optionalTopic`; `topic = ""` then disables it, and
  `enabled()` is false:

```cpp
this->odom_ = node.subscribe<nav_msgs::Odometry>(
    "odom", hypha::bind<&Locator::onOdom>(*this), hypha::optionalTopic);
if (!this->odom_.enabled()) {
    HYPHA_LOG_INFO("odometry input is off");
}
```

### 10.4 Time, status and logging

| ROS 1 | hypha | Meaning |
|---|---|---|
| `msg.header.stamp.toSec()` | `hypha::fromRosTime(msg.header.stamp)` (`hypha/message_stamp.h`) | Returns `std::optional<hypha::Time>`, empty when `nsecs` is one second or more. `Time::nanos()` gives integer nanoseconds. |
| `header.stamp = ros::Time::now()` | `header.stamp = hypha::toRosTime(hypha::now())` | Throws `std::out_of_range` for a time before the epoch or after 2106. |
| `header.stamp = ros::Time(seconds)`, `ros::Time(sec, nsec)`, `ros::Time().fromNSec(n)` | `hypha::rosTimeFromSeconds(seconds)`, `hypha::rosTimeFromNanos(n)` (`hypha/message_stamp.h`) | The same checks as `toRosTime`. Named by unit, not overloads of `toRosTime`, so an integer is never taken for seconds. |
| `ros::spin()` | `hypha::runNode<App>(argc, argv, "name")` | Runs `node.run()` and returns the exit code of §10.2. |
| `ros::shutdown()` from another thread | `hypha::requestStop()` | The one call another thread may make on a running node. For a failure, `failRun(reason)`. |
| `pub.publish(msg)` (no result) | `publish(msg)` returns `bool` (`[[nodiscard]]`); `lastPublishStatus()` gives the `Status` of the last attempt | The status names the reason: a disabled publisher, a message too large, an exhausted pool, a transport failure. |
| `ROS_WARN_THROTTLE(1, ...)` | `HYPHA_LOG_WARN_THROTTLE(1.0, "{}", x)` | The first call writes, later calls at most once per period, on host monotonic time. |
| `ROS_WARN_ONCE`, `ROS_WARN_COND` | `HYPHA_LOG_WARN_WHEN(state, false, ...)` | Writes when `state` turns from false to true at that call site. |
| `pub.getNumSubscribers()` | `pub.subscriberCount()` | `std::optional<size_t>`. Empty: no count available (a disabled publisher, or a transport that cannot count). `0`: counted, no subscriber now. |

Skip optional work only on a counted zero, never on an empty count:

```cpp
const std::optional<size_t> count = pub.subscriberCount();
const bool nobodyListens = count.has_value() && *count == 0U;
if (!nobodyListens) {
    pub.publish(buildDebugMessage());
}
```

The count is the subscribers of every node on the machine at that instant, not delivery. A cycle
`Output::hasSubscribers()` treats an empty count as watched.

### 10.5 Queue depth

A subscriber queues the `maxDepth` of its topic's policy; 32 is the `default` policy's. A topic that
needs a deeper queue, such as a ROS IMU subscriber with `queue_size` 200, needs a policy of its own.
Declare it once, in the policy header every node of the stack includes, and map the type to it:

```cpp
// my_stack/qos_policies.h: included by every node of the stack
#include <hypha/qos.h>
#include <sensor_msgs/Imu.h>

namespace my::policies {
inline constexpr hypha::Qos imu{
    .name = "imu", .publishers = 2, .subscribers = 4, .maxDepth = 200};
}

template <>
struct hypha::QosOf<sensor_msgs::Imu>
{
    static constexpr hypha::Qos value = my::policies::imu;
};
```

- `maxDepth` is 1 to 1024; `publishers` and `subscribers` 1 to 256; `name` 1 to 32 letters, digits, `_`,
  `-` or `.`. A value outside is refused with `InvalidArgument`.
- Every typed endpoint of the topic declares the same name and limits (through `QosOf<M>` or the
  `hypha::Qos` option). Another policy is refused with `QosMismatch`: `advertise` and `subscribe` throw
  `hypha::ConfigError`.
- The endpoint that opens a topic first creates it. A raw endpoint, `hypha play` or a bridge declares no
  policy, so it creates the topic with `default`, and a typed endpoint with the deeper policy is then
  refused. Start the application nodes first, or map the type to `default`.

### 10.6 Threads

`Node::run()` runs every subscription and timer callback on one thread, and the framework creates no
thread. An endpoint belongs to one thread at a time, so a worker that publishes owns its publisher, or the
application serializes every access to it. Only `hypha::requestStop()` and `failRun()` may be called from
another thread while the node runs.

The application starts a worker in `started()` and joins it in its destructor. The node's stop is
`this->stopToken()`, a `std::stop_token` that `runNode` stops when the run ends, before the destructor,
whatever ended it (`requestStop()`, a signal, `failRun()`, a refused start-up). The worker takes it by
copy and ends its waits on it: `hypha::sleepFor()` and `hypha::sleepUntil()` of `<hypha/worker.h>` in
Hypha-playground's `ports/hypha_companions` ([cpp-api.md](../cpp-api/nodes.md#25-a-worker-thread-ends-at-the-nodes-stop)) return
`false` at the stop, so a
ten-second wait ends with the node. A blocking read in the loop takes a timeout that returns to the loop
check; a read with no timeout never sees the stop, and the join waits forever. A failing thread calls
`failRun()`:

```cpp
#include <hypha/hypha.h>

#include <sensor_msgs/PointCloud2.h>

#include <chrono>
#include <exception>
#include <stop_token>
#include <thread>

sensor_msgs::PointCloud2 readFromDevice();  // the driver's blocking read, with a timeout

class LidarNode final : public hypha::ApplicationNode
{
  public:
    ~LidarNode() override
    {
        if (this->worker_.joinable()) {
            this->worker_.join();  // the stop is already requested
        }
    }

    void setup(hypha::Node& node) override
    {
        this->points_ = node.advertise<sensor_msgs::PointCloud2>("points");
    }

    void started(hypha::Node& /*node*/) override
    {
        this->worker_ = std::thread(&LidarNode::readLoop, this, this->stopToken());  // after the checks
    }

  private:
    // The only user of points_ once the thread runs.
    void readLoop(std::stop_token stop)
    {
        auto next = std::chrono::steady_clock::now();
        do {
            try {
                const bool sent = this->points_.publish(readFromDevice());
                if (!sent) {
                    HYPHA_LOG_WARN_THROTTLE(
                        1.0, "cloud not sent: {}", this->points_.lastPublishStatus().name()
                    );
                }
            } catch (const std::exception& error) {
                this->failRun(error.what());
                return;
            }
            next += std::chrono::milliseconds(100);  // ros::Rate rate(10)
            std::this_thread::sleep_until(next);
        } while (!stop.stop_requested());  // the node stopped
    }

    hypha::Publisher<sensor_msgs::PointCloud2> points_;
    std::thread                                worker_;
};
```

A vendor SDK that calls back on its own threads (a lidar's cloud, IMU and fault callbacks) may not publish
from them, since a publisher belongs to one thread. The callbacks push into a `hypha::Handover<Kinds...>`
(`<hypha/handover.h>` of Hypha-playground's `ports/hypha_companions`), and the one worker pops and publishes: ROS's callback queue, bounded, with drops
counted.

```cpp
using Messages = hypha::Handover<sensor_msgs::PointCloud2, sensor_msgs::Imu, hesai::LossPacket>;

// the node's member; the depth is per kind, so a burst of IMU samples never pushes a cloud out
Messages handover_{hypha::config().required<uint32_t>("handover_depth"), this->stopToken()};

// the vendor's threads (never waits; a full kind drops its oldest message, counts it, warns)
void onCloud(const Cloud& cloud) { this->handover_.push(toRos(cloud)); }
void onImu(const Imu& imu)       { this->handover_.push(toRos(imu)); }

// the worker, in the place of its sleep or rate: ends at the node's stop, after the drain
while (auto message = this->handover_.pop()) {
    std::visit([this](const auto& content) { this->send(content); }, *message);
}
HYPHA_LOG_INFO("hand-over: {} messages dropped", this->handover_.dropped());
```

`popFor(timeout)` also returns empty at the timeout (`stopped()` tells the two apart), for a worker that
checks a state between messages. A subscriber callback that must not block (a write to a serial port)
pushes the same way, and the device's thread pops. The count is in `dropped()`, `dropped<Kind>()` and the
log, not yet in `~/state`. [examples/sensor_pipeline](../../examples/sensor_pipeline/README.md) has a
smaller queue of its own for one kind (`CloudQueue`), on the SDK alone.

A timer counts the periods it did not fire in, because a callback or the run loop ran longer than one
period; read it where the node can log it:

```cpp
const uint64_t missed = this->timer_.missedCount();   // periods never fired in
```

A subscriber counts the samples it lost before reading them, and the frames it refused:

```cpp
const uint64_t lost = this->scan_.missingSequences();      // frames lost before they were read
const hypha::InputState state = this->scan_.state();       // state.transport.notNewer, .invalidFrame, ...
```

`missingSequences()` (the `state.loss.sequence`) grows on a queue overflow. `state.transport.notNewer` counts frames that arrived and were
refused as not newer; a lost frame does not raise it. Both may be read from any thread while the node runs
([cpp-api.md](../cpp-api.md) §7).

### 10.7 TF in an application

The facts of [cpp-api.md](../cpp-api.md) §10 apply. The TF tools below are in Hypha-playground's `ports/hypha_companions` (#550):

- Dynamic transforms go to `/tf`: `node.advertise<tf2_msgs::TFMessage>(hypha::Topic{"/tf"})`.
- A static broadcaster publishes on a latched `/tf_static`. A late subscriber gets only the last message,
  so the broadcaster keeps every static transform it owns, by child frame, and sends the whole set each
  time. `hypha::StaticTransformBroadcaster` does this: `statics.send(baseToLidar)` keeps the transform
  and publishes the set.
- `hypha::TransformBuffer` looks a transform up at a message stamp. The node's run fills it from `/tf` and
  `/tf_static`; a lookup never waits and may come from any thread, a worker included:

```cpp
#include <hypha/tf/broadcaster.h>
#include <hypha/tf/transform_buffer.h>

// members of the application
hypha::TransformBuffer            tf_;
hypha::StaticTransformBroadcaster statics_;

// in setup(hypha::Node& node):
this->tf_ = hypha::TransformBuffer(node);
this->statics_ = hypha::StaticTransformBroadcaster(node);

// in started(), after the checks:
if (!this->statics_.send(baseToLidar)) {
    throw std::runtime_error("/tf_static not sent");
}

// in a callback, or in a worker thread while the node runs:
const std::optional<hypha::Time> stamp = hypha::fromRosTime(scan.header.stamp);
if (stamp.has_value()) {
    const auto found = this->tf_.lookup("map", "lidar", *stamp);
    if (!found) {
        // found.error() is a hypha::TransformError: UnknownFrame, NotConnected,
        // BeforeBuffer, AfterBuffer, InvalidFrame or Refused
    }
}
```

The application creates the buffer in `setup()` and destroys it with itself, as the header requires, and
joins any worker before that. Nothing is ingested unless the node runs. The buffer keeps 10 s of dynamic
transforms per frame unless the constructor gets another duration. `hypha::Transforms` is a cycle's port;
its lookup throws `std::logic_error` outside a step.

### 10.8 A list of scalars in the parameter file

A TOML array of numbers, flags or text is read with `requiredArray`:

```cpp
const std::vector<double> weights = hypha::config().requiredArray<double>("voxel_weights");
const std::array<double, 3> extrinsic = hypha::config().requiredArray<double, 3>("lidar_extrinsic");
const std::optional<std::vector<double>> offsets = hypha::config().optionalArray<double>("offsets");
```

- `requiredArray<T>` returns a `std::vector<T>`; `requiredArray<T, N>` a `std::array<T, N>`, and throws
  `ParameterError` for another length (`hypha: parameter 'lidar_extrinsic': expected 3 elements, found
  4`). `optionalArray` is empty only when the key is absent.
- Each element gets the conversion and range check of `required<T>`, and an error names the element
  (`lidar_extrinsic[2]`). Check the values' range in the application.
- A list of tables (`[[sensors]]`) is a `ConfigList`, whose entries may hold arrays and lists themselves.
- A parameter ROS accepts as one value or a list is written as an array in the TOML file (`topic =
  ["/a"]`) and read with `requiredArray<T>(key)`. A matrix is its flat row-major list, read with
  `requiredArray<T>(key)`. A list of lists (`[[1, 0], [0, 1]]`) is not read: write the flat list.

### 10.9 A runnable sensor node and its replay check

[examples/sensor_pipeline](../../examples/sensor_pipeline/README.md) applies 10.2 to 10.8 in two
`ApplicationNode`s: a 400 Hz IMU with `maxDepth = 200`, 10 Hz point clouds of 262144 bytes of data, one
timer, and one worker thread that owns the result publisher, looks the transform up at the cloud's stamp
and publishes. Its replay recipe, `replay_check.sh`, runs the node on simulated time from a recorded
fixture of 98296 bytes with `hypha play --clock` and `hypha record --sync`, and makes three checks:

- Loss: the node prints each subscriber's `missingSequences()` and `state()`. A replay at `--rate 1`
  reports `missing=0`; slow mode (`[slow] enabled = true`) shows a growing count, live and in a replay,
  since nothing waits for an `ApplicationNode`.
- Timer misses: the node prints `Timer::missedCount()`; slow mode's stalls show as misses.
- Comparison by stamp: `sensor_pipeline_compare` reads two recordings with the test MCAP reader and
  pairs the outputs by `header.stamp`: two runs of the node, or a run and the ROS node's golden output.

An `ApplicationNode` on simulated time takes no part in the replay lockstep (#153): its callbacks run as
samples arrive, and the player does not wait for it ([execution-model.md](../execution-model.md) §11.2).
Its replays differ from run to run; a node that needs a deterministic replay is built from cycles.

### 10.10 Test an application

`StepHarness` runs cycle steps, and an `ApplicationNode` has none. Test it at three levels, as
[examples/sensor_pipeline](../../examples/sensor_pipeline/README.md) does for the bus:

1. Logic: keep the ROS node's logic in classes that need no `Node`, and test them as in Step 6. A
   callback then only calls them.
2. Start-up: run the binary with a missing parameter file, a malformed one, and one without its
   `[ports.*]` tables, and expect exit 78: `startup_exit_code.cmake`, registered per case in the example's
   `CMakeLists.txt` with `hypha_add_test`. The script is not installed with the SDK, but `hypha_add_test`
   is (`hyphaTesting.cmake`): a port against the installed SDK copies
   `examples/sensor_pipeline/startup_exit_code.cmake` from the hypha source tree into its own test folder
   and registers each case with `hypha_add_test` and `-P` on that copy, as the example does. Installing
   the script beside `hyphaTesting.cmake` is a follow-up.
3. The bus: replay a recorded input into the running node and compare its output by stamp:
   `replay_check.sh`, registered as `sensor_pipeline_replay_check`. The recipe, and the comparison with a
   ROS golden, are in the example's README.
