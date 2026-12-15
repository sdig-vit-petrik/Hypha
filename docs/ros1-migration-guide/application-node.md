# Migrate a ROS 1 node: a driver, a thread or an event-driven node

Part of [Migrate a ROS 1 node](../ros1-migration-guide.md).

## 10. Porting an event-driven node: a Node with a bell

A hypha node has one shape, `hypha::Node`, started by `hypha::runNode<App>()`. Steps 1 to 8 port a
node whose work runs from a timer or from its inputs. This section covers the rest: a node that
reacts to each message, a node that owns worker threads, and a node that sent on a timer without
inputs.

- Steps 1 (inventory), 3 (TOML), 4 (build), 7 (run on the bus) and 8 (deploy) apply unchanged.
- The rules of [section 2](../ros1-migration-guide.md#2-rules) and the checks of
  [section 9](reference.md#9-production-ready-checklist) apply.
- The names below are in [cpp-api.md](../cpp-api.md) §1, §2, §3, §4, §5, §7 and §9.

### 10.1 Which target

| The ROS node | Shape |
|---|---|
| Its work runs from a timer, with or without inputs | A rate `Node`: `rate_hz` of `[cycle]`, or `setRate()` in `setup()` (Step 2) |
| Its work runs on each sample of one or several inputs | A triggered `Node`: an `Arrivals` port and `setTrigger(port)` once per input (Step 2) |
| It owns worker threads (a driver, a vendor SDK) | A `Node` with a bell: the thread rings, the step sends (section 10.6) |
| It is a shim of a ROS client library (#59) | Ports built at run time are a composed `hypha::Cycle` ([cpp-api.md](../cpp-api.md) §5.5); ask the user first ([section 7](reference.md#7-stop-and-ask)) |

There is no plain publisher, subscriber or timer in a node: they are test API
([cpp-api.md](../cpp-api.md) §2.8). What a triggered node adds over a ROS callback, and what it
costs:

| A triggered node adds | It costs |
|---|---|
| A verdict per input (`stale()`, `usable()`), and the input rows of `~/state` | A `silence_ms` for each supervised input, every trigger's included |
| Outputs held until the step succeeds: a failed step sends nothing ([execution-model.md](../execution-model.md) §6.1) | A fallback step to handle when every trigger is silent for the shortest `silence_ms` |
| Replay order: on simulated time the step runs at the sample's time, with the other inputs cut there, in the order the player settles ([execution-model.md](../execution-model.md) §6.6) | One decode of each sample into its port before the step, and a payload copy in the input's history ([execution-model.md](../execution-model.md) §6.2) |
| | On host time, a trigger older than its port's `silence_ms` runs no step and counts in that port's `age_rejections_total` |

`runNode` gives every node `~/state`, the refusal of an unread parameter key and the exit codes of
§10.2. Write the reason for a bell or a threaded design in the change description.

### 10.2 The application

Write the node as one class and start it with `runNode`; `main` is one line. The first class is a
ROS subscriber and a publisher: an `Arrivals` trigger and an `Output`, with no timer.

```cpp
#include <hypha/hypha.h>

#include <geometry_msgs/PoseStamped.h>
#include <sensor_msgs/PointCloud2.h>

class Locator final : public hypha::Node
{
  public:
    // The bus is not joined yet. Read and check the parameters here: a refused value
    // ends the run with exit 78.
    Locator() : gain_(hypha::config().required<double>("gain", hypha::constraints::positive()))
    {
    }

    // Choose what runs the step: here, each sample of `scan`.
    void setup() override
    {
        this->setTrigger(this->scan_);
    }

    // The ROS callback and its publish. The samples of one step are in `scan_`.
    void step(const hypha::CycleTime&) override
    {
        for (const sensor_msgs::PointCloud2& scan : this->scan_.samples()) {
            geometry_msgs::PoseStamped pose;
            pose.header = scan.header;
            pose.pose.position.x = this->gain_ * static_cast<double>(scan.width);  // the logic
            this->pose_.send(pose);
        }
    }

  private:
    double                            gain_;
    Arrivals<sensor_msgs::PointCloud2> scan_{*this, "scan"};  // [ports.inputs.scan]
    Output<geometry_msgs::PoseStamped> pose_{*this, "pose"};  // [ports.outputs.pose]
};

int main(int argc, char** argv)
{
    return hypha::runNode<Locator>(argc, argv, "locator");
}
```

A node whose work is periodic, with no input to trigger it, sets a rate and puts the work in
`step()`:

```cpp
void setup() override { this->setRate(hypha::Hz(10)); }
void step(const hypha::CycleTime&) override { /* periodic work */ }
```

`runNode` loads the parameter file (`argv[1]`, optional), constructs the class, joins the bus, calls
`setup()`, starts the cycle, refuses an unread parameter key, publishes `~/state`, calls `started()`
and runs until a stop. `setup()` and `started()` take no argument: the ports register with `*this`. An
exception ends the run with `node failed in <phase>: <what>`, `failRun()` with
`application failed: <reason>`, a failed run with `node run failed`. The exit code is for a supervisor:

| Code | Constant | When | `hypha launch` |
|---|---|---|---|
| 0 | `kExitClean` | the run stopped as requested | the unit's restart policy |
| 2 | `kExitUsage` | more than one argument | the unit's restart policy |
| 78 | `kExitConfiguration` | the parameter file or a parameter is refused; an unread key; `failRun(ConfigError)` | never restarts |
| 70 | `kExitRuntime` | anything else, and `failRun(reason)` | the unit's restart policy |

- The constructor and `setup()` throw `hypha::ConfigError` or `hypha::ParameterError` for a refused
  configuration (78); any other exception is 70. A missing or refused port table fails the start with
  a `ConfigError`, so a missing `[ports.inputs.<name>]` exits 78.
- `started()` runs after every check, just before the run: start worker threads and send
  latched messages there. Throw to refuse the run (70).
- `failRun("reason")` ends the run as failed from any thread (70). `failRun(hypha::ConfigError("reason"))`
  does the same for a configuration fault found after start (a first frame over the configured limit) and
  returns 78, which `hypha launch` does not restart. The first report decides the code.
- The destructor runs on every way out: its body, then the members (the ports), then the node. Stop
  and join every thread of the class in the body.
- A step runs in the run, on one thread. It must not block.

A test that needs a bus without a node builds a `hypha::testing::Bus`
([cpp-api.md](../cpp-api.md) §2.8). It publishes no `~/state`, refuses no unread key and maps its own
exit codes. A node that runs until stopped is never written that way.

### 10.3 Literal topic or port name

A bare string names a port table of the parameter file. ROS 1:

```cpp
std::string scanTopic;
pnh.param<std::string>("scan_topic", scanTopic, "/scan");   // string parameter
auto scan = nh.subscribe(scanTopic, 5, &Locator::onScan, this);
auto pose = nh.advertise<geometry_msgs::PoseStamped>("pose", 1);
```

hypha, with the topic names in the TOML file, as members of the node:

```cpp
Arrivals<sensor_msgs::PointCloud2> scan_{*this, "scan"};  // [ports.inputs.scan]
Output<geometry_msgs::PoseStamped> pose_{*this, "pose"};  // [ports.outputs.pose]
```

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
- An input may fix its topic in code, `{*this, "name", hypha::Topic{"/x"}}`; its limits still come from
  `[ports.inputs.name]`. An `Output` takes a port name only.
- An input a deployment may leave unwired takes `hypha::optionalTopic`; `topic = ""` then disables it, and
  `enabled()` is false once the cycle has started:

```cpp
Arrivals<nav_msgs::Odometry> odom_{*this, "odom", hypha::optionalTopic};

void started() override
{
    if (!this->odom_.enabled()) {
        HYPHA_LOG_INFO("odometry input is off");
    }
}
```

### 10.4 Time, status and logging

| ROS 1 | hypha | Meaning |
|---|---|---|
| `msg.header.stamp.toSec()` | `hypha::fromRosTime(msg.header.stamp)` (`hypha/message_stamp.h`) | Returns `std::optional<hypha::Time>`, empty when `nsecs` is one second or more. `Time::nanos()` gives integer nanoseconds. |
| `header.stamp = ros::Time::now()` | `header.stamp = hypha::toRosTime(hypha::now())` | Throws `std::out_of_range` for a time before the epoch or after 2106. |
| `header.stamp = ros::Time(seconds)`, `ros::Time(sec, nsec)`, `ros::Time().fromNSec(n)` | `hypha::rosTimeFromSeconds(seconds)`, `hypha::rosTimeFromNanos(n)` (`hypha/message_stamp.h`) | The same checks as `toRosTime`. Named by unit, not overloads of `toRosTime`, so an integer is never taken for seconds. |
| `ros::spin()` | `hypha::runNode<App>(argc, argv, "name")` | Serves the node's `WaitSet` until a stop and returns the exit code of §10.2. |
| `ros::shutdown()` from another thread | `hypha::requestStop()` | The one call another thread may make on a running node. For a failure, `failRun(reason)`. |
| `pub.publish(msg)` (no result) | `output.send(msg)`, in the step (no result) | The message goes out after the step returns. A refused send is counted and logged ([execution-model.md](../execution-model.md) §6.1, §6.3). |
| `ROS_WARN_THROTTLE(1, ...)` | `HYPHA_LOG_WARN_THROTTLE(1.0, "{}", x)` | The first call writes, later calls at most once per period, on host monotonic time. |
| `ROS_WARN_ONCE`, `ROS_WARN_COND` | `HYPHA_LOG_WARN_WHEN(state, false, ...)` | Writes when `state` turns from false to true at that call site. |
| `pub.getNumSubscribers()` | `output.subscriberCount()` | `std::optional<size_t>`. Empty: no count available (a disabled output, or a transport that cannot count). `0`: counted, no subscriber now. |

Skip optional work only on a counted zero, never on an empty count:

```cpp
const std::optional<size_t> count = this->debug_.subscriberCount();
const bool nobodyListens = count.has_value() && *count == 0U;
if (!nobodyListens) {
    this->debug_.send(buildDebugMessage());
}
```

The count is the subscribers of every node on the machine at that instant, not delivery.
`Output::hasSubscribers()` treats an empty count as watched.

### 10.5 Queue depth

ROS's `queue_size` maps to `hypha::perStep(n)` on an `Arrivals` port, which is also its queue. A ROS
IMU subscriber with `queue_size` 200 becomes:

```cpp
Arrivals<sensor_msgs::Imu> imu_{*this, "imu", hypha::perStep(200)};
```

- A queue holds 1 to 256 samples. A depth above 256 is refused with `InvalidArgument`, and the start
  fails. An `Arrivals` port without `perStep` holds 8; a `Latest` port holds 32.
- Each input has its own queue. The publisher and the other subscribers need no change, and
  the nodes may start in any order. There is no QoS to declare (cpp-api.md §7).

### 10.6 Threads

The framework creates no thread, and only the step thread calls hypha. A node with a thread of its
own (a driver's read loop) gives its cycle a bell: the thread rings it, and the step sends. `ring()`
never blocks and any thread may call it. Only `hypha::requestStop()`, `failRun()` and `Bell::ring()`
may be called from another thread while the node runs.

The application starts the thread in `started()` and joins it in its destructor. The node's stop is
`this->stopToken()`, a `std::stop_token` that `runNode` stops when the run ends, before the destructor,
whatever ended it (`requestStop()`, a signal, `failRun()`, a refused start-up). The thread takes it by
copy and ends its waits on it: `hypha::sleepFor()` and `hypha::sleepUntil()` of `<hypha/worker.h>` in
Hypha-playground's `ports/hypha_companions` ([cpp-api.md](../cpp-api/nodes.md#25-a-drivers-thread-runs-the-node-through-a-bell)) return
`false` at the stop, so a ten-second wait ends with the node. A blocking read in the loop takes a timeout that
returns to the loop check; a read with no timeout never sees the stop, and the join waits forever. A failing
thread calls `failRun()`. The second class is a driver thread that rings a bell, and whose step sends through
an `Output`:

```cpp
#include <hypha/hypha.h>

#include <sensor_msgs/PointCloud2.h>

#include <exception>
#include <mutex>
#include <optional>
#include <stop_token>
#include <thread>

sensor_msgs::PointCloud2 readFromDevice();  // the driver's blocking read, with a timeout

class LidarNode final : public hypha::Node
{
  public:
    ~LidarNode() override
    {
        if (this->worker_.joinable()) {
            this->worker_.join();  // the stop is already requested
        }
    }

    // The bell is the thread's way to run the step. After 0.5 s without a ring, a step
    // with no cloud runs, so the node notices a silent device.
    void setup() override
    {
        this->bell_ = this->addBell(hypha::Duration::fromMillis(500));
    }

    void started() override
    {
        this->worker_ =
            std::thread(&LidarNode::readLoop, this, this->stopToken());  // after the checks
    }

    // Only this thread calls hypha: it sends what the worker read.
    void step(const hypha::CycleTime& time) override
    {
        std::optional<sensor_msgs::PointCloud2> cloud;
        {
            const std::lock_guard<std::mutex> lock(this->mutex_);
            cloud.swap(this->cloud_);
        }
        if (cloud) {
            this->points_.send(*cloud);
        } else if (!time.atBell) {
            HYPHA_LOG_WARN_THROTTLE(1.0, "no cloud from the device");
        }
    }

  private:
    // The worker owns the device and never calls hypha, except Bell::ring().
    void readLoop(std::stop_token stop)
    {
        while (!stop.stop_requested()) {  // the node stopped
            try {
                sensor_msgs::PointCloud2 cloud = readFromDevice();
                {
                    const std::lock_guard<std::mutex> lock(this->mutex_);
                    this->cloud_ = std::move(cloud);
                }
                if (!this->bell_.ring()) {
                    return;  // the node is gone
                }
            } catch (const std::exception& error) {
                this->failRun(error.what());
                return;
            }
        }
    }

    Output<sensor_msgs::PointCloud2>        points_{*this, "points"};
    hypha::Bell                             bell_;
    std::mutex                              mutex_;
    std::optional<sensor_msgs::PointCloud2> cloud_;
    std::thread                             worker_;
};
```

- `Bell::ring()` returns `std::expected<void, hypha::Status>`: `InvalidState` before the cycle starts,
  `Disconnected` after the node is gone. Rings before the step runs merge into one step, so a node that
  takes one frame per step sees the newest; a thread that must not lose a frame keeps a queue, as below.
- `addBell(silence)` takes a silence limit as an input port has one: a fallback step with `atBell`
  false runs after it without a ring. A bell node has no rate (`setRate()` and a bell exclude each other).
- A bell is not recorded: a playback replaces a node that a bell steps with its recorded topics
  ([execution-model.md](../execution-model.md) §6.6 item 9).

A vendor SDK that calls back on its own threads (a lidar's cloud, IMU and fault callbacks) may not send
from them, since an `Output` belongs to the step thread. The callbacks push into a bounded queue and ring
the bell, and the step takes what is queued and sends it: ROS's callback queue, bounded, with drops
counted. Hypha-playground's `ports/hypha_companions` has `hypha::Handover<Kinds...>`
(`<hypha/handover.h>`): the depth is per kind, so a burst of IMU samples never pushes a cloud out, and a
full kind drops its oldest message, counts it and warns. The count is in `dropped()`, `dropped<Kind>()` and
the log, not yet in `~/state`. [examples/sensor_pipeline](../../examples/sensor_pipeline/README.md) has a
smaller queue of its own for one kind (`CloudQueue`), on the SDK alone.

A step counts the periods it did not run in, because the run loop ran longer than one period; read it where
the node can log it:

```cpp
const uint64_t missed = time.missed;   // CycleTime: periods never stepped in
```

An input counts the samples it lost before reading them, and the frames it refused:

```cpp
const uint64_t lost = this->scan_.state()->loss.sequence;   // frames lost before they were read
const hypha::InputState state = *this->scan_.state();       // state.transport.notNewer, .invalidFrame, ...
```

`loss.sequence` grows on a queue overflow. `state.transport.notNewer` counts frames that arrived and were
refused as not newer; a lost frame does not raise it. Read them in the step ([cpp-api.md](../cpp-api.md) §7).

### 10.7 TF in an application

The facts of [cpp-api.md](../cpp-api.md) §10 apply. The TF tools below are in Hypha-playground's
`ports/hypha_companions` (#550); how they attach to a `hypha::Node` is that package's:

- Dynamic transforms go to `/tf`: an `Output<tf2_msgs::TFMessage>` whose port table names `/tf`.
- A static broadcaster sends on a latched `/tf_static`. A late subscriber gets only the last message,
  so the broadcaster keeps every static transform it owns, by child frame, and sends the whole set each
  time. `hypha::StaticTransformBroadcaster` does this: `statics.send(baseToLidar)` keeps the transform
  and sends the set.
- `hypha::TransformBuffer` looks a transform up at a message stamp. The run fills it from `/tf` and
  `/tf_static`; a lookup never waits:

```cpp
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
joins any thread before that. Nothing is ingested unless the node runs. The buffer keeps 10 s of dynamic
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

[examples/sensor_pipeline](../../examples/sensor_pipeline/README.md) applies 10.2 to 10.8: a 400 Hz IMU
with a deep queue, 10 Hz point clouds of 262144 bytes of data, and a driver thread that rings a bell and
whose step sends through an `Output`. Its replay recipe, `replay_check.sh`, runs the node on simulated time
from a recorded fixture of 98296 bytes with `hypha play --clock` and `hypha record --sync`, and makes
three checks:

- Loss: the node prints each input's `state()->loss.sequence` and `state()`. A replay at `--rate 1`
  reports no missing frames; slow mode (`[slow] enabled = true`) shows a growing count, live and in a
  replay.
- Step misses: the node prints `CycleTime::missed`; slow mode's stalls show as misses.
- Comparison by stamp: `sensor_pipeline_compare` reads two recordings with the test MCAP reader and
  pairs the outputs by `header.stamp`: two runs of the node, or a run and the ROS node's golden output.

A node that a bell steps takes no part in the replay lockstep: a playback replaces it with its recorded
topics ([execution-model.md](../execution-model.md) §6.6 item 9). A node that needs a deterministic replay
steps at a rate or on triggers.

### 10.10 Test an application

Test a node at four levels, as [examples/sensor_pipeline](../../examples/sensor_pipeline/README.md) does
for the bus:

1. Logic: keep the ROS node's logic in classes that need no node, and test them as in Step 6. A
   step then only calls them.
2. The step: `hypha::testing::StepHarness` runs the step of any node without starting it (Step 6,
   [cpp-api.md](../cpp-api.md) §5.4). A node with a bell keeps what its thread read in a member, so the
   test fills that member and runs the step.
3. Start-up: run the binary with a missing parameter file, a malformed one, and one without its
   `[ports.*]` tables, and expect exit 78: `startup_exit_code.cmake`, registered per case in the example's
   `CMakeLists.txt` with `hypha_add_test`. The script is not installed with the SDK, but `hypha_add_test`
   is (`hyphaTesting.cmake`): a port against the installed SDK copies
   `examples/sensor_pipeline/startup_exit_code.cmake` from the hypha source tree into its own test folder
   and registers each case with `hypha_add_test` and `-P` on that copy, as the example does. Installing
   the script beside `hyphaTesting.cmake` is a follow-up.
4. The bus: replay a recorded input into the running node and compare its output by stamp:
   `replay_check.sh`, registered as `sensor_pipeline_replay_check`. The recipe, and the comparison with a
   ROS golden, are in the example's README. A test that feeds or watches the node with plain endpoints uses
   `hypha::testing::Bus` ([cpp-api.md](../cpp-api.md) §2.8).
