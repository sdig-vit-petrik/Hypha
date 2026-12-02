# Migrate a ROS 1 node: map, messages, traps and checks

Part of [Migrate a ROS 1 node](../ros1-migration-guide.md).

## 4. ROS 1 to hypha map

| ROS 1 | hypha |
|---|---|
| `ros::init`, `ros::NodeHandle` | `hypha::runNode<App>(argc, argv, name)`, with the TOML file as `argv[1]` |
| `ros::spin()` | `hypha::runNode` runs `node.run()` |
| `pnh.param("x", v, d)`, rosparam YAML | Top-level TOML key, `hypha::config().required<T>("x")` |
| `pnh.getParam("list", std::vector<T>&)`, a YAML list | TOML array, `hypha::config().requiredArray<T>("list")`; a parameter that is one value or a list: `requiredScalarOrArray<T>("list")` ([section 10.8](application-node.md#108-a-list-of-scalars-in-the-parameter-file)) |
| `XmlRpc::XmlRpcValue` of a struct or array, `getParam("sensors", xmlrpc_value)` | `hypha::config().list("sensors")`, one table for each entry, and in an entry arrays and lists of its own (`entry.requiredArray<double>("weights")`, `entry.list("points")`) |
| A namespace of parameters (`~inputs/a/..`, `~inputs/b/..`) whose names the node finds with `getParamNames` or `XmlRpc` | `hypha::config("ports.inputs").tables()`: each table, `key()` its name |
| A dotted parameter name (`probability_matrix.free_to_free`) a core declares through a parameters interface | A TOML table and key, `[probability_matrix]` with `free_to_free = 0.3`. Read the dotted name as it is: `hypha::config().required<double>("probability_matrix.free_to_free")`, or `hypha::config("probability_matrix").required<double>("free_to_free")`. No adapter is needed ([parameters](../cpp-api/parameters.md#9-parameters)) |
| An upstream parameter file key the node never reads | Drop it, or keep the file mirrored and list it: `unused = ["section.key"]` at the top of the file, or `hypha::config().ignore("section.key", "reason")` in code. An unread key that is not listed stops the node at start (exit 78) ([parameters](../cpp-api/parameters.md#9-parameters)) |
| A matrix parameter, a flat list read into a matrix by hand | `hypha::config().requiredMatrix<double>("mixer", rows, cols)`; 0 for one size takes it from the length |
| A value from a short list (a baud rate, a mode), checked by hand after `getParam` | `hypha::config().required<T>("baud_rate", hypha::constraints::oneOf({4800, 9600, 19200}))` |
| `<remap>`, `ns=` | `[ports.inputs.<name>]` or `[ports.outputs.<name>]` table with the full `topic` |
| Private topic `~x` | `~/x` in a ports table |
| A topic under `/hypha/` | A topic of another namespace: `/hypha` and the names under it are the framework's, and a port on one is refused with `InvalidTopic` |
| `nh.subscribe` that stores the latest value | `hypha::Latest<T>` port |
| `nh.subscribe` with work for each message | `hypha::Arrivals<T>` port |
| `nh.subscribe(topic, 1, callback)`: only the newest message | An `Arrivals<T>` port with `newestOnly`, a trigger when the callback did the work (cpp-api.md §5.4); the older pending messages are counted, not delivered. A `Latest<T>` port when the callback only stored the value |
| `message_filters` synchroniser | `Arrivals` ports; match `header.stamp` in the step. Trigger on the input that is published last: its step holds the partner samples sent before it, or with it by one step of one node, live and in a lockstep replay ([execution-model.md](../execution-model.md) §6.6). A partner sent after the trigger sample is not in that step |
| `nh.advertise` + `publish` | `hypha::Output<T>` port: call `send(message)`. A step sends one message per Output. A step that sends two declares the Output with `hypha::perStep(2)`: `hypha::Output<T> name{*this, "name", hypha::perStep(2)};` |
| `nh.createTimer` | The cycle rate, `rate_hz` under `[cycle]`; a second timer, a `hypha::CycleTimer` polled first in the step (Step 2) |
| `ros::TimerEvent` | `const hypha::CycleTime&`: `dt` (no value in the first step), `missed` |
| `ros::ok()` in the loop of a worker thread | `stop.stop_requested()`, `stop` being `this->stopToken()`, the `std::stop_token` that `runNode` stops when the run ends ([section 10.6](application-node.md#106-threads)). The loop ends there, or at the `false` of a sleep or a rate below. Every other blocking read in the loop takes a timeout that returns to this check, or a `std::stop_callback` that wakes it: a read with no way back never sees the stop, and the join then waits forever |
| `ros::Rate rate(hz)` and `rate.sleep()` in a worker thread | A steady-clock deadline that advances by one period and `hypha::sleepUntil(stop, next)` from the companion `<hypha/worker.h>`: `do { work(); next += period; } while (hypha::sleepUntil(stop, next));`. It returns `false` when the node stopped, not, as in ROS, when the pass overran: [cpp-api.md](../cpp-api/nodes.md#25-a-worker-thread-ends-at-the-nodes-stop). Host time, also under simulated time |
| `ros::Duration(s).sleep()`, `ros::WallDuration::sleep()`, `ros::Duration::sleep()` in a worker thread | `if (!hypha::sleepFor(stop, hypha::Duration::fromSeconds(s))) { return; }` (or a `std::chrono` span), which returns `false` at the stop. `sleepUntil(stop, steadyDeadline)` waits for a time point. A call whose result is dropped is a compile warning: a stopped sleep returns at once, so such a loop would spin |
| `tf_prefix` (added to every frame id) | None. Read it with `hypha::config().required<std::string>("tf_prefix")` and write each frame id in full, prefix included |
| Hand-written message age check (decides whether an input may be used) | The port's `silence_ms`, verdict `Stale`. A use of the source time as data stays logic |
| `ros::Time::now()` for a stamp | In a cycle step `time.stamp`; elsewhere `hypha::toRosTime(hypha::now())`. See cpp-api.md §3 |
| `header.seq` | The publisher writes it |
| `nh.advertiseService` in a plain or application node | `auto s = node.advertiseService<Srv>("<port>", [](hypha::Request<Srv>& r) { r.reply({...}); });` and `[ports.servers.<port>] service = "~/<name>"` (cpp-api.md §8.1) |
| a service callback `return false` | `r.refuse()` or `r.refuse("why")` |
| a service callback that works over time, or on another thread's device | `r.defer()`, then answer the `hypha::Deferred<Srv>` from the thread that finishes it; one destroyed unanswered refuses |
| `nh.serviceClient<Srv>(name)` in a plain or application node | `node.serviceClient<Srv>("<port>")`; the timeout is the policy's (1 s), or `timeout_ms` in `[ports.clients.<port>]` |
| `client.call(srv)` in a callback | `client.call(srv.request, onResult)`: `onResult` runs at a later turn with a `CallResult`. A blocking call on the run thread is refused (`InvalidState`) |
| `client.call(srv)` in a worker thread, a test or a tool | `node.serviceClient<Srv>(name, hypha::blocking)`, then `callAndWait(request)` |
| `ros::service::waitForExistence(name, t)`, `client.waitForExistence(t)` | In a node: nothing; a call waits for its server until its timeout. In a test or a tool: `blockingClient.waitForServer(t)` |
| `client.exists()` | `client.ready()` |
| `serviceClient(name, true)` (persistent) | The default: every client stays connected |
| a service whose response is a map, a path or a cloud | `nav_msgs/GetMap` and `GetPlan` are shipped: serve them with a `ServicePolicyOf` whose response bound fits the map (64 MiB at most). A bigger or continuing stream of data goes on a latched topic (cpp-api.md §8.4) |
| `std_srvs/*` | Shipped by the SDK: `Empty`, `Trigger`, `SetBool` |
| `nh.advertiseService(name, &C::cb, this)` in a `CycleNode` | A `Requests<Srv>` port: `for (auto& r : port.requests()) r.reply({...});` in the step, named by `[ports.servers.<port>] service` (cpp-api.md §8.5) |
| `client.call(srv)` in a `CycleNode` | A `Calls<Srv>` port: `port.call(srv.request)` in one step, `port.result()` in a later one (cpp-api.md §8.5) |
| a service callback that makes a chain of blocking calls (`call()` A, then B on A's success, then reply), or sleeps between them | A `hypha::Sequence<Srv>`: `seq.start(request.defer(), this->run())` and `seq.advance(time)` in every step; `run()` is a `hypha::Task<Srv::Response>` written in the callback's order, `auto a = co_await hypha::call(portA, {...}); if (!a.ok()) co_return {...};`, `co_await hypha::sleepFor(d)` for `ros::Duration(d).sleep()`, and its `co_return` is the reply (cpp-api.md §8.6) |
| `rosservice call` against the node under test, or a fake server node, in a test | `hypha::testing::StepHarness`: `auto r = harness.request(node.port, {...});` and after `harness.step(node, time)` `r.replied()`, `r.response()`; for a client, `harness.calls(node.port)` and `harness.answer(node.port, {...})` or `harness.outcome(node.port, hypha::CallOutcome::Timeout)`; no process, no bus (cpp-api.md §5.4, "Test a step without a bus") |
| `nav_msgs/GetMap`, `GetPlan`, `LoadMap`, `SetMap`, `sensor_msgs/SetCameraInfo`, `diagnostic_msgs/AddDiagnostics`, `SelfTest`, `tf2_msgs/FrameGraph` | Shipped by the SDK under their ROS names and with ROS's MD5: `node.advertiseService<nav_msgs::GetMap>(...)`. Do not copy the `.srv` into a package of the node's own (`map_server_msgs/GetMap`): its type name and MD5 would no longer be ROS's. A map is larger than the default bound: specialize `hypha::ServicePolicyOf<nav_msgs::GetMap>` (cpp-api.md §8.4) |
| a service of a package the SDK ships that ROS 1 does not have (the node's own `sensor_msgs/Foo.srv`) | `hypha_generate_messages(PACKAGE sensor_msgs SRV_DIR ...)` adds it beside the SDK's (cpp-api.md §1.1, "Adding to a package of the SDK"); link `sensor_msgs_additions` |
| `ROS_INFO("%f", x)` | `HYPHA_LOG_INFO("{}", x)`: a `std::format` string |
| `ROS_WARN_THROTTLE(1, ...)` | `HYPHA_LOG_WARN_THROTTLE(1.0, ...)` |
| `ROS_WARN_ONCE`, `ROS_WARN_COND` | `HYPHA_LOG_WARN_WHEN(condition, false, ...)`: writes when the condition becomes true |
| `tf2_ros::TransformBroadcaster` | Output on `/tf` of type `tf2_msgs::TFMessage` |
| `tf2_ros::StaticTransformBroadcaster` | An `Output<tf2_msgs::TFMessage>` declared with `latched` and `topic = "/tf_static"` in its ports table |
| A reset that clears state: robot_localization's `reset` service and `set_pose` (`tfBuffer_.clear()`, `clearMeasurementQueue()`), an EKF reinitialisation, a tracker reset | In the step: `port.clear()` on each input whose old samples must not reach the next step and `transforms.clear()` on the `Transforms` port (static transforms stay), beside the node's own reset. Applied when the step returns; later steps see only later samples, the inputs are `NeverArrived` until one arrives (cpp-api.md §5.4, execution-model.md §6.8). A queue the node keeps itself is the node's to empty |
| `diagnostic_updater::Updater updater;` with `updater.setHardwareID(id)`, `updater.add("Name", this, &Class::method)` | `hypha::DiagnosticUpdater updater{diagnostics};` over an `Output<diagnostic_msgs::DiagnosticArray> diagnostics{*this, "diagnostics"}` (`[ports.outputs.diagnostics] topic = "/diagnostics"`); the calls stay (`<hypha/diagnostic_updater.h>`, cpp-api.md §2.7) |
| A diagnostic task as the only place that says the device is absent (no one reads `/diagnostics`), or the driver's own health in a log line | The same task: `hypha::DiagnosticUpdater updater;` with no sink and no port. Its rows are in `~/state` (`NodeState.checks`), an `ERROR` one makes the node `DEGRADED` and `hypha top` shows it; a `WARN` one only shows. A node that has an aggregator builds it over the `Output` as above and gets both from the one declaration (cpp-api.md §2.7) |
| The updater's own timer, `~diagnostic_period`, `updater.update()` / `force_update()` | `updater.update()` in `step()` (it runs the tasks once per period, default 1 s); the period is a top-level key read with `hypha::config()` and given to `setPeriod`; `forceUpdate()` runs now |
| `diagnostic_updater::DiagnosticStatusWrapper`: `summary`, `summaryf`, `mergeSummary`, `add`, `addf`, `clear` | `hypha::DiagnosticStatusWrapper`: `summary`, `mergeSummary`, `add`, `clear`; a printf form (`summaryf`, `addf`) becomes the plain call with `std::format(...)`; the levels are `diagnostic_msgs::DiagnosticStatus::OK`, `WARN`, `ERROR`, `STALE` |
| `FrequencyStatusParam`, `FrequencyStatus`, `TimeStampStatus`, `TopicDiagnostic`, `HeaderlessTopicDiagnostic` | The same names in `hypha::` (`<hypha/diagnostic_functions.h>`); `tick(msg.header.stamp)` takes the `RosTime` stamp |
| `diagnostic_updater::DiagnosedPublisher` | An `Output` and a `TopicDiagnostic`: `diag.tick(stamp)` before `output.send(msg)` |
| `use_sim_time` | `HYPHA_USE_SIM_TIME=1` in the node's environment; this alone is `ros2 bag play`'s behaviour; `HYPHA_ENABLE_LOCKSTEP=1` for the player and every node of the launch adds the replay lockstep |
| rosbag record / play | `hypha record` / `hypha play`; a topic recorded with two versions of a message is two channels, replayed as two streams |
| `rosservice call /set_enabled "data: true"`, `rosservice call /move_to '{goal: {x: 1.0, y: 2.0}}'` (YAML) | `hypha service call /set_enabled 'data = true'`, `hypha service call /move_to 'goal = { x = 1.0, y = 2.0 }'` or `'goal.x = 1.0' 'goal.y = 2.0'` (TOML; tools.md, `hypha service`). Rewrite the request: `key: value` becomes `key = value`, `{a: 1}` becomes `{ a = 1 }`, text is quoted (`name = "left"`), `True` is `true`, a time is `{ secs = 1, nsecs = 0 }`. The response prints as TOML too. `rosservice list` / `info` are `hypha service list` / `info` |
| roslaunch | `hypha launch` |
| roscore | None. Nodes find each other through shared memory |
| A second message type or MD5 on a topic: roscore refuses the connection (`md5sum mismatch`) | Each type and each version (MD5) is its own stream of the topic: both are delivered, each to its own subscribers, and two versions of a message can run side by side during a migration. A subscriber whose version nobody publishes gets nothing; its counters (`otherSchemas`) and its `~/state` row (`other_schemas`) name the version that is published, and after 5 s without a publisher of its own it logs `topic '<t>' has publishers, none of type <T> (<md5>): published are <T> (<other md5>)`. Its input is `NeverArrived` if it never had a publisher, else `Stale` after its `silence_ms`, or `Usable` on the last value when it has no limit (cpp-api.md §5) |

Diagnostics (`diagnostic_updater`): a status task the application owns (device absent, fix lost,
rate low) keeps its task and its name. The node publishes it with `hypha::DiagnosticUpdater` as above,
and the system's `diagnostic_aggregator` reads `/diagnostics` as in ROS. The same task is in `~/state`
and `hypha top`: `ERROR` or `STALE` makes the node `DEGRADED` (not ready, as a stale required input
does); `WARN` does not. So a ported node whose device or fix is absent is no longer `INPUTS_USABLE` for
lack of an input to degrade. Choose the level by that rule: `ERROR` for a fact without which the node
cannot do its job, `WARN` for one that only needs a look.

- A node with no `diagnostic_aggregator` in its system still declares the tasks, with the updater that
  has no sink.
- An application counter that had nowhere to go (a queue's drops, grabs without an image) becomes a
  `WARN` task with the number in the message.
- A task keeps its logic: the method that fills the `DiagnosticStatusWrapper` changes only its include and
  namespace. The updater needs a node name, which a node under `hypha::runNode` has. A task that throws
  or sets no summary is an ERROR status naming the reason: keep that, and do not catch it.
- Test the tasks with `testing::StepHarness` (`harness.sent(node.diagnostics)`), like other outputs.
- The aggregator is another node: its `/diagnostics` input needs a `silence_ms` of the longest
  diagnostic period, and a `perStep` for the burst of all publishers.

Three kinds of diagnostic are not tasks:

- An input age check (`now - stamp > timeout`) is the port's `silence_ms` (section 2.1); `~/state` shows
  it and `hypha top` reads it. Drop the task, unless the system's aggregator configuration names that
  item: then keep it and say so in the report.
- A task that only says "the node is running" is `~/state`: drop it.
- A task that mirrors an output's rate is a `TopicDiagnostic` or `FrequencyStatus`, ticked where the node
  sends.

Queue sizing: `queue_size` has no counterpart, since there are no transport depths, history samples or
history byte limits to tune.

- `queue_size` 1, "only the newest", is the reader's choice alone: `newestOnly` on an `Arrivals<T>` port
  (trigger or not) keeps the queue of its `perStep()`, examines the newest pending sample and counts the
  older ones in `bindingHealth().work_limit_drops_total` and, for a required input, the `dropped` of its
  `~/state` row. Publishers and the topic's policy do not change, and a replay steps the same on every run
  (execution-model.md §6.6). A plain `subscribe` callback has no such option: port a `queue_size` 1
  callback as a triggered cycle.
- A topic's service policy (`hypha::Qos`, cpp-api.md §7) sets the deepest queue a subscriber may ask
  for, its `maxDepth`: 32 for the `default` policy of a type mapped to no other. A plain `Subscriber<T>`
  queues that many samples, and so does a `Latest<T>` cycle input.
- On an `Arrivals<T>` input, `perStep(n)` sets both the step's share and the queue: it is the ROS queue
  size of a node that processed every message. A `perStep` above the policy's `maxDepth` is refused at
  construction, so a queue deeper than 32 needs a policy with a deeper `maxDepth` (at most 1024), mapped
  to the type with `hypha::QosOf<M>` in a header both ends of the topic include.
- Publishers set no queue size. A variable-size message is growable unless the publisher names its
  largest message with `maxPayloadDynamic(bytes)` (on `advertise` or an `Output`) or its policy does
  (`Qos::maxPayloadDynamic`), which bounds the publisher's shared memory. A fixed-size message is bounded
  to its own size whatever is named.

An image or a point cloud is megabytes, and its publisher's pool holds a queue of it for every
subscriber the policy admits. A ROS node that published one with `queue_size` 1 therefore needs two things
the port names: a policy (the type's own `hypha::imageQos` or `hypha::cloudQos`, or one of your own as the
port option on both ends) and the bound, `hypha::maxPayloadDynamic(hypha::serializedSize(head, maxPoints *
pointStep))`. A cloud of varying size names the count it accepts, and a larger one is `TooLarge`. The
`default` policy would reserve 649 slots of that bound: over a gigabyte for a 1.7 MB cloud. The pool
formula, worked numbers and `hypha topic pool`: cpp-api.md §7.1.

A `Header` in a new message type: a ported ROS type keeps its `Header`; removing it changes the
definition and its MD5. A type written for hypha carries a `Header` only when it needs the time the data
describes (a measurement time for TF lookup, interpolation or ordering by source time) or a `frame_id`.
It needs none for freshness, loss or order: every frame carries the send time and a per-publisher
sequence, and the receiver checks them ([communication-integrity.md](../communication-integrity.md)).

A step stamps its messages with `time.stamp`. Outside a step, `hypha::toRosTime(hypha::now())` converts
the node's time; it throws only for a time no clock gives (negative, or after 2106).

A service name resolves from the port tables `[ports.servers.<port>]` and `[ports.clients.<port>]`, key
`service` (cpp-api.md §8).

## 5. Message types and the minimal logic edits

Generated hypha messages keep the ROS package namespace, the type name, the field names, and the `Ptr`
and `ConstPtr` aliases, so logic that uses message types compiles with few edits. The include line stays:
hypha installs `<sensor_msgs/Imu.h>` at the ROS 1 path. The process then uses hypha's headers instead of
ROS's own; it cannot include both. Make only these edits:

| ROS 1 | hypha | Edit |
|---|---|---|
| `boost::array<double, 9>` | `std::array<double, 9>` | Only where the logic names the type. A message field is a `std::array`. |
| `header.stamp` is `ros::Time` | `header.stamp` is `hypha_msgs::RosTime{secs, nsecs}` | `stamp.sec` to `stamp.secs`, `stamp.nsec` to `stamp.nsecs`. A call such as `stamp.toSec()` becomes `hypha::fromRosTime(stamp)` (`hypha/message_stamp.h`), which returns `std::optional<hypha::Time>`, empty when `nsecs` is one second or more. Check the optional, then call `.seconds()` on the value. Write no helper. |
| `ros::Time`, `ros::Duration` in logic | `hypha::Time`, `hypha::Duration` | Only when the logic itself measures time. |
| `ros::Duration::toSec()`, `ros::Duration::toNSec()`, `ros::Time::toSec()`, and `ros::Time` / `ros::Duration` arithmetic | `hypha::Duration::seconds()` (`double`), `hypha::Duration::nanos()` (`int64_t`), `hypha::Time::seconds()`. The operators keep their meaning: `Time + Duration`, `Time - Duration`, and `Time - Time`, which is a `Duration` | Rename the call. `ros::Duration(s)` is `hypha::Duration::fromSeconds(s)`, which throws `std::invalid_argument` for NaN or infinite `s`. |
| `ros::Time::now()` in logic | `hypha::now()` for framework time, `hypha::steadyNow()` for an interval. For a stamp, `hypha::toRosTime(hypha::now())` (`hypha/message_stamp.h`) | Keep the meaning of the original call. |
| `ros::Time::isSystemTime()` | `!hypha::isSimTime()` (`hypha_base/clock.h`, included by `hypha/hypha.h`) | Edit the call only. |
| `ros::Time::isValid()` of `ros::Time::now()`, and `ros::Time::waitForValid()` | `hypha::isClockValid()` (`hypha_base/clock.h`): true on host time, and on simulated time once the first `/clock` sample (or a set) arrived. There is no wait: the run reads `/clock`, so a loop in a constructor or `setup()` would wait for ever | In a cycle step delete the call: a step does not run before the first sample (execution-model.md section 11.1), so `time.now` is valid. In a callback of an `ApplicationNode`, test `isClockValid()` before a stamp is taken from `hypha::now()`; a worker thread polls it. A constructor or `setup()` has no clock yet: take the time at the first callback or step. |
| `hypha::now()` before the first `/clock` sample, on a node with `HYPHA_USE_SIM_TIME=1` (`hypha_base/clock.h`) | The placeholder zero: `Time` 0 ns, not a clock value. `hypha::isSimTime()` is already true and `hypha::isClockValid()` is false | Inside a step, use `time.now`. Elsewhere, ask `hypha::isClockValid()` (execution-model.md section 11.1: "The zero that a node starts with is a placeholder, not a value"). |
| `void cb(const Msg::ConstPtr& msg)` whose logic keeps the pointer | `samples()` gives a `const Msg&` for one step, and it is valid only until the step returns (section 6). | Copy the value into a member of the node (`Msg last;`, then `last = sample;`). If the callback only stores the latest value, use a `Latest` port instead (Step 2). |
| `void cb(const sensor_msgs::PointCloud2ConstPtr& msg)` (or `Image`) on a large message, a filter that reads it | `node.subscribe<hypha::View<sensor_msgs::PointCloud2>>(port, cb)` with `void cb(const hypha::ViewPtr<sensor_msgs::PointCloud2>& msg)`; in a cycle, `Arrivals<hypha::View<PointCloud2>>` (`samples()` gives a `ViewPtr` each) or `Latest<hypha::View<PointCloud2>>` (cpp-api.md section 5.0) | Rename the pointer type, one line (`using PointCloud2ConstPtr = hypha::ViewPtr<sensor_msgs::PointCloud2>;`, marked `// hypha port:` in a vendored core). The body reads unchanged: `msg->data.size()`, `msg->data[i]`, `PointCloud2ConstIterator(*msg, "x")`. An upstream test that passes a `shared_ptr<const PointCloud2>` compiles unchanged. Code that takes `const PointCloud2&` gets `hypha::toMessage(*msg)` (a copy). |
| A driver that copies its SDK's frame into `msg.data` and publishes (`memcpy(&image.data[0], pixels, n); pub.publish(image);`) | `auto loan = pub.loan(head, n); memcpy(loan->data().data(), pixels, n); pub.publish(std::move(*loan));` (cpp-api.md section 4) | Write the frame into the loan instead of `msg.data`; the head is the message without its data. A refused loan (`PoolExhausted`, `LoanLimit`) is no lost frame: fall back to `publish(msg)` or skip the frame. A cloud whose point count is known at the end: `publish(std::move(*loan), count * point_step)`. In a cycle, `Output<M>::loan()` and `send(std::move(*loan), used)`. |
| `boost::shared_ptr<Msg>`, `boost::make_shared<Msg>(...)` | `std::shared_ptr<Msg>`, `std::make_shared<Msg>(...)`. The generated `Msg::Ptr` is `std::shared_ptr` (for example `std_msgs/Float64.h`). | Glue only (the paragraph below the table): change the namespace and the include (`<memory>`). Nothing else. |
| `#include <sensor_msgs/point_cloud2_iterator.h>` (`PointCloud2Modifier`, `PointCloud2Iterator`, `PointCloud2ConstIterator`) | Works unchanged: the SDK installs ROS's own headers beside the messages (cpp-api.md §1.1). `*iter` reads and writes with `memcpy`, so it is safe on a received view too | None for `*it = v`, `v = *it`, `it[i]`, `++it`, `it != it.end()`. A `float&` or `float*` of an element (`float& r = *it`, `&*it`), `std::max(*it, 1.0F)` on a mutable iterator and `printf("%f", *it)` do not compile or read wrong: copy into a `float` first. Do not write a field table or byte copies by hand. |
| `#include <sensor_msgs/image_encodings.h>`, `<sensor_msgs/distortion_models.h>` (`image_encodings::BGR8`, `bitDepth`, `numChannels`, `isColor`, `isMono`, `isBayer`, `distortion_models::PLUMB_BOB`) | Works unchanged: the SDK installs ROS's own headers beside the messages (cpp-api.md §1.1) | None. Do not copy the file into the node. |
| `camera_info_manager::CameraInfoManager` (`loadCameraInfo(url)`, `getCameraInfo()`, `setCameraInfo()`, `isCalibrated()`), `camera_calibration_parsers::readCalibration(file, name, info)` / `writeCalibration`, the `camera_info_url` parameter and the calibration YAML | `#include <hypha/camera_info.h>`; `std::optional<sensor_msgs::CameraInfo> info = hypha::readCameraInfoIfPresent(hypha::config().path("camera_info_url"), &cameraName);` in the constructor or `setup()` (no value: uncalibrated, as `isCalibrated()` false), `hypha::readCameraInfo(path)` where the file is required, and `hypha::writeCameraInfo(path, info, cameraName)` in the `set_camera_info` handler. The calibration is TOML with the same keys (cpp-api.md section 9, *Camera calibration*); a calibration in the node's own file is a `[camera_info]` table, `hypha::readCameraInfo(hypha::config("camera_info"))` | Convert the YAML once by hand, key by key: `image_width: 640` becomes `image_width = 640`, likewise `image_height`, `binning_x`, `binning_y`; `camera_name: left` becomes `camera_name = "left"` and `distortion_model: plumb_bob` becomes `distortion_model = "plumb_bob"` (TOML text is quoted); each matrix block (`camera_matrix`, `distortion_coefficients`, `rectification_matrix`, `projection_matrix`) with `rows`, `cols` and `data: [...]` becomes the key with its `data` as a flat array, `camera_matrix = [fx, 0, cx, 0, fy, cy, 0, 0, 1]` (9 numbers for `camera_matrix` and `rectification_matrix`, 12 for `projection_matrix`, the length of `data` for `distortion_coefficients`); drop `rows` and `cols`, the reader checks the length; a `roi:` block becomes a `[roi]` table at the end of the file, `do_rectify = true` or `false`. Name the file `.toml`, beside the parameter file, and write its path in `camera_info_url`, not a `file://` or `package://` URL. `header` is empty: set `frame_id` and the stamp when sending. A bad file throws `ConfigError` naming the file and the key, and the node exits 78; a leftover `rows`/`cols`/`data` block is refused with the flat form to write. A missing file is no error with `readCameraInfoIfPresent`: log that the camera is uncalibrated, as `camera_info_manager` warns |
| A header-only library that ROS installs but that is not ROS API, such as `tf2/LinearMath` (`tf2::Quaternion`, `tf2::Matrix3x3`) | The same headers, copied into the node as third-party files with their licence. The SDK ships no math types. | Keep every use in the logic. In the copied headers edit only their ROS lines (`#include <ros/macros.h>` goes, `ROS_DEPRECATED` becomes `[[deprecated]]`), and list the copy and those edits in the change description. |
| `std::mutex` that only guards callbacks | No mutex. | Delete the mutex and its lock calls. Callbacks of one `WaitSet` never run at the same time (execution-model.md section 10.1), and a cycle step runs on that `WaitSet` (execution-model.md section 6.1). Keep a mutex only where a worker thread shares the data. |
| `pub.publish(msg);` on a plain `Publisher` (`publish` is `[[nodiscard]]`, `hypha/publisher.h`) | `pub.publishOrWarn(msg);` | A refused message is logged as a warning with the topic and the status, at most once a second for each publisher, and the call returns `false`. Use `if (!pub.publish(msg)) { ... }` with `pub.lastPublishStatus()` when the node reacts to a refusal. `publish` stays `[[nodiscard]]`: a dropped result is a silent failure. A cycle `Output::send` returns nothing, so this row does not apply to it. |
| `nh.subscribe("a", 1, &C::cb, this)` for several inputs of one class, where the callback must know which one (`boost::bind(&C::cb, this, _1, i)`) | `hypha::bind<&C::onInput>(*this, i)`: the arguments after the object are bound and come first in the call, as `std::bind_front` does: `void onInput(size_t i, const hypha::MessagePtr<M>& message)` | No named functor per input. A bound pointer must outlive the subscription. |

The `tf2/LinearMath` row does not cover `tf2/convert.h` (`tf2::convert`): it uses `ros::Time`, so do not
copy that header. Convert the fields by hand, one assignment per field, and list them in the change
description.

In glue, each `boost::` type becomes its `std::` equivalent, as the rows say. A logic file keeps its
`boost::` types (section 2.1), except a type that names a message field. The SDK ships no Boost, so the
node's own build provides the Boost headers its logic includes.

A message type hypha does not ship becomes a `.msg` file of the node and a `hypha_generate_messages()`
call; copy the `.msg` file unchanged. A standard service hypha ships (`nav_msgs/GetMap`,
`sensor_msgs/SetCameraInfo`, ...) is not copied: use it under its ROS name.

A ROS 2 core ports the same way: the SDK has ROS 1 names and defaults only (#417, #418). Its
`.msg` files are copied unchanged, subdirectories and `builtin_interfaces/Time` included
(cpp-api.md §1.1); a default value in one is refused, so delete it and set the field in the code.
A stamp has `secs` and `nsecs`, not `sec` and `nanosec`. A field starts at zero, a
`geometry_msgs/Quaternion` too (`w` is 0, not ROS 2's 1): code that relies on ROS 2's identity
default sets `w = 1` itself, or tf2's math turns the zero quaternion into NaN. `rclcpp::Time` and
`rclcpp::Duration` become `hypha::Time` and `hypha::Duration` (the rows above), `fmt::format`
becomes `std::format`, and `tf2/LinearMath` is copied as the row above says. The SDK ships no
`rclcpp`, `tf2` or `fmt` stand-ins.

A `bool` field decodes as in ROS 1: a zero byte is `false`, any other byte `true`. Some ROS 1 producers
send a nonzero byte other than 1 for `true`, so a typed hypha consumer accepts it; hypha itself writes
only 0 or 1.

## 6. Traps

- A relative topic is refused. `odom_speed` is not a valid hypha topic: write `/odom_speed` or
  `~/odom_speed`.
- A topic fallback in code hides a missing TOML entry. A port has none; give a plain subscriber or
  publisher no fallback for a required topic either.
- A text value is not a number. `gain = "0.5"` stops the node when read as `double`, by design.
- A `Latest` port repeats its value. Use `Arrivals` when the logic has an effect per message.
- The step must not block. No sleep, no file or device read, no wait for a reply. A blocking hardware
  driver runs on a thread the application owns and hands its data over through a bounded queue.
- Do not keep a pointer to a sample of `Arrivals::samples()`. Samples live until the step returns;
  copy what must outlive it into a member. A `Latest` port keeps its value between steps (`*port`).
- No `Node::timer` beside the cycle for the step's work. Its callback runs between steps, in an order
  the step cannot see. A second rate over the step's state is a `hypha::CycleTimer`, polled first.
- `INPUTS_USABLE` is not readiness. It only means the inputs are fresh. Publish an application
  readiness topic if the system needs one.
- One `[log]` table per process. A second node in the process with a different table fails with
  `InvalidState`.
- Stale shared memory after a crash can look like a code fault. Run `hypha clean` with the domain
  stopped before you hunt for a bug.
- A backward seek or a loop of `hypha play --clock` restarts the node. A node that reads a lower
  `/clock` ends its run with `ClockRewound` (with or without a timer, in the open loop too), as does a
  cycle that sees simulated time go back. `runNode` then builds the node and the application again in the same process
  ([execution-model.md](../execution-model.md) §11.1). Every member is built anew, so write no reset code for
  this. Only simulated time restarts it, not a host wall-clock step ([execution-model.md](../execution-model.md)
  §6.7, §11). A ROS node's own reset on a backward header stamp is logic: keep it.
- `replay not faithful`, or `the input history is shorter than one replay chunk`, under `hypha play
  --clock`, is a sizing fault of the replay, not of the step: the input's history could not hold what
  the cycle had not read yet. Check in order:
  1. The line names the topic. Take its rate from the recording (`hypha topic hz` during an open-loop
     `hypha play`).
  2. For an `Arrivals` port, the samples in one cycle period are rate × period. Compare with `perStep(n)`
     (8 unless set) and raise it ([cpp-api.md](../cpp-api.md) section 7). A burst counts by its peak, not
     the mean rate.
  3. For a `Latest` port, or when `perStep` suffices, look for a second publisher of the topic, or one that
     stamps ahead of the clock: the player splits only its own chunks to fit the queue
     ([replay-flow-control.md](../replay-flow-control.md) §6.7). Give the topic a deeper policy for them. A
     publisher that keeps sending while the node drains its inputs can also leave samples queued after the
     node's report, and the next chunk then overflows the queue.

## 7. Stop and ask

hypha has no equivalent for these. Stop and ask the user before you continue:

- A transform lookup that waits: `waitForTransform`, `lookupTransform` with a timeout, or `canTransform`
  in a loop. `hypha::TransformBuffer` lookups never wait (§10.7; [cpp-api.md](../cpp-api.md) section 10.2):
  the node holds its message until a later callback finds the transform, or drops it.
- `dynamic_reconfigure`, or a parameter changed at run time. Parameters are read once at start.
- `actionlib`.
- `nodelet` and in-process zero-copy between nodes. hypha nodes are processes, and shared memory gives
  zero-copy between them.
- A service caller that blocks on the reply inside a callback and whose logic cannot become a chain of
  steps. A plain node calls with `call(request, onResult)`, a cycle with a `Calls` port, and a chain of
  calls is a `hypha::Sequence` (section 4).
- Missing or stale input with no rule in the ROS node: ask which output is safe.
- A per-message latency requirement a triggered step does not meet on the target. Measure it first.
- A logic change you think is necessary. Report it; do not make it.

Every item here is also a gap report (section 8).

## 8. Report hypha gaps and blockers

A migration shows where hypha lacks a feature or has a defect. Flag each one and report it to the
developer who gave you the task; the developer reports it to the hypha maintainers. Do not report it to
the maintainers yourself.

- Blocker: the node cannot be migrated without the missing item, such as a lookup that must wait for
  its transform.
- Gap: the migration is possible, but a hypha feature would make it smaller or safer.
- Defect: hypha does not do what its documentation says: a verdict, a status code or a rate that
  differs from the documented one.
- Documentation fault: a page in `docs/` describes an API that does not exist, or a missing
  explanation cost you time.

Rules:

- Do not work around a gap in the node. No TF buffer, second age check, parameter reloader or copy of
  framework logic in the node: a workaround becomes a second implementation the framework must later
  replace. Stop at the gap and report it.
- Continue where the gap does not block. Finish the parts it does not touch, and mark the open part in
  the code with one comment naming the report.
- Prove a defect. Give the smallest command or test that shows it, the output you saw and the output
  the documentation states. Clear stale shared memory with `hypha clean` (domain stopped) first, so an
  environment fault is not reported as a defect.

Write each item in this form, in your report to the developer:

```text
[hypha BLOCKER | GAP | DEFECT | DOCS] <one-line title>
Node:        <node and file:line where it occurred>
ROS 1 use:   <the ROS feature or behaviour the node needs>
hypha today: <what hypha offers, with the doc section or header>
Impact:      <what the migration cannot do, or what it had to do instead>
Evidence:    <command, test or output; for a DEFECT the expected and the actual result>
Proposal:    <optional: the feature or fix that would remove it>
```

Put the list at the top of the change description, before the checklist. A migration with an open
blocker is not complete.

## 9. Production-ready checklist

Report each item in the change description, with the evidence.

- [ ] Logic files have no diff, except the edits of section 5.
- [ ] No file was reformatted. No comment was removed.
- [ ] Every test that existed before exists and passes.
- [ ] The step has tests for usable, stale and never-arrived inputs, positive and negative.
- [ ] No ROS header, `ros::` name or catkin call remains.
- [ ] Every topic comes from `[ports.inputs.<name>]` or `[ports.outputs.<name>]`; required topics have no
      code fallback.
- [ ] Every tuning value comes from the TOML file and is range-checked (`hypha::constraints`, or an
      exception in the constructor or `setup()`).
- [ ] Every input port has a `silence_ms` chosen from the input rate, and no other age limit.
- [ ] The response to each missing or stale input is explicit and approved.
- [ ] `main` only calls `hypha::runNode`, for a `CycleNode` and an `ApplicationNode` alike: one TOML file
      at most; a second argument stops the node with status 2.
- [ ] Every `diagnostic_updater` task is a `DiagnosticUpdater` task, or is replaced by `silence_ms` or
      `~/state` with the reason reported (section 4).
- [ ] The logged snapshot shows the expected topics and period.
- [ ] Step 7 was done on the bus, and its results are recorded.
- [ ] A `hypha launch` unit and an installed TOML file exist.
- [ ] Every blocker, gap, defect and documentation fault found is reported in the form of section 8. No
      blocker is open.
