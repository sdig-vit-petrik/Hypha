# hypha features

Status: inventory and first triage, 2026-11-08; the C++ API simplification of 2026-11-12
is in sections 3 and 4. The owner decides every keep, merge, delete or fix; this page
records the decisions.

Every public capability costs maintenance and buys nothing until an application uses
it. This page lists every public capability once, with
the question it answers and the code that uses it. `scripts/check-features.sh` (run by
`./check.sh`) fails when a C ABI function or a public C++ header appears in no row.

## 1. Rules

1. One question, one answer. A feature answers one user question ("is this input too
   old?", "how do I run code at a rate?"). Two features may not answer the same question.
2. The one-sentence test: if the difference between two features cannot be told in
   one sentence that a user will remember, merge them or delete one. `maxAge` beside
   `silence_ms` failed this test and became one limit.
3. A change that adds public surface states three things in its description: the
   question it answers, why no row below answers it, and what it removes or replaces.
   "Nothing" needs the owner's explicit approval. A public surface is a C ABI function, a
   public C++ header or type, a table key, a message field or a tool flag.
4. No second path. A replacement deletes the old mechanism in the same change; there
   are no compatibility paths (`AGENTS.md`).
5. Users decide: a feature that no application, example or tool uses outside tests
   is a candidate for deletion. The low-level C++ APIs are listed in section 3.12;
   they get no new application users.
6. The keep rule. A feature stays in hypha only if at least one of these holds:
   1. It needs runtime internals that the public API does not expose: transport, loans,
      capture, the clock.
   2. It is a guarantee across processes: lockstep replay, schema and MD5 matching, the
      topic-bound checksum, node liveness.
   3. A fault in it is one the developer cannot see: input supervision, stagnation,
      fail-stop configuration checks.
   4. It is the test instrument of a kept guarantee: `StepHarness`, `hypha_add_test`,
      `hypha play`, `hypha record`.

   Everything else is application code. Section 5 lists what applications build
   themselves. Nothing may become impossible for an application. All tools stay in this
   repository (#556).

## 2. Triage

Every area of section 3 is triaged after each large feature, and at least once a
quarter. Each row is scored on four questions; each "no" becomes an item of section 4.

| Criterion | Question |
|---|---|
| Needed | Does an application, a port, an example or a tool use it outside tests? |
| Unique | Does no other row answer the same question? |
| Unambiguous | Does its one-sentence rule hold? |
| Well built | One owning layer, a test of the error path, and docs? |

Usage below counts files outside tests in the first application built on hypha (`app`), the MRS port
(`mrs`, since moved out of this repository), the examples (`ex`) and the Rust tools (`tools`), on
2026-11-08.

## 3. Inventory

### 3.1 Node and process

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Node | How does a process join the bus? | `hypha::Node`, `node.h`, `hypha::bridge::node_create`, `node_create_from`, `node_name`, `node_ok`, `node_shutdown`, `node_default_waitset`; the node is a `rust::Box<bridge::Node>` whose drop leaves the bus | app 12, mrs 7, ex 11 |
| Application lifecycle | How does a node run construction, setup, start and the run in order? | `hypha::Node` (`setup()`, `started()`, no argument), `hypha::runNode` (extra arguments go to the application's constructor), `node.h`, `status.h`; the outcome of a blocking run is `RunResult` with `StopReason` (`run_result.h`) | app 9, mrs 7, ex 4 |
| Node report | Are this node's inputs and its own checks healthy? | Every `runNode` application publishes its state (inputs, and the checks it reports) on `~/state` once a second while it has a subscriber. `hypha::nodeState()` (`introspection.h`), `hypha::bridge::node_state`, `node_set_checks`. The report itself lives in `hypha_node` (`node_report_open`, `node_report_publish`, `hypha::bridge::node_report_open` and `node_report_publish`): the C++ `NodeReport` keeps its 1 s timer and calls it | all applications |
| Undecodable input sample | What happens to a cycle input sample that does not decode? | It is counted (`RequiredInput.undecodable`), logged at most once per 10 s, and judged as never sent; the step and the run go on. `hypha_cycle_image_reject_sample`, `HyphaCycleSampleView.sequence` | all applications |
| Node state counters | How is each required input of a node doing, from outside the process? | `hypha_msgs/NodeState`: `log_lines_dropped`, `log_write_failures`; `hypha_msgs/RequiredInput`: `age_nanos`, `stagnant`, `dropped`, `rejected`, `undecodable`. Step times and callback counts are in-process: `Cycle::health()`. `hypha top` shows the state | all applications |
| Input-to-output delay | How long does a node take from an input sample to the output it causes? | `hypha topic delay <input> <output> [--window <n>]` (#232; the `rostopic delay` of a node, no payload decoded): for each output frame, the time since the newest input frame sent at or before it, by the host monotonic send stamps in the frame headers, as median, p99, max and min of the last `--window` outputs, once a second. A cycle output takes its stamp when the step sends it, so a triggered node shows trigger to output and a rate node the age of its input when it leaves. Both topics on one host. `--by-stamp` (match `header.stamp`) is not built: it needs the payload decoded, which the tool avoids | tools (`docs/tools.md`) |
| Stop and failure | How does code end the run? | `hypha::requestStop`, `failRun` (`failRun(ConfigError)` ends it with 78), `hypha::bridge::waitset_request_stop`, `waitset_request_failure` | mrs 3, ex 3 |
| Exit classes | What exit code does a node end with for a given failure, and does a supervisor restart it? | `hypha::bridge::lifecycle_end` with `bridge::LifecyclePhase`, `bridge::LifecycleFailure` and `HYPHA_EXIT_*` (0 clean, 2 usage, 70 runtime, 78 configuration, or a restart when simulated time went back); C++ `runNode` and the `kExit*` constants of `node.h`; Rust `hypha_sdk::lifecycle`. Application lifecycle runs the phases and Stop and failure ends the run: neither says what the process exits with. The table is below the ABI, so a C++ and a Rust node end alike; it replaces `exitCodeFor` and the phase and failure types of `runNode` (#703) | app 9, mrs 7, ex 4 |
| Exit code of an own `main` | Which exit code does my own `main` end with? | C++ `hypha::endLifecycle(phase, failure, status, what)` (`node.h`): the public form of the call `runNode` makes, returning the code, or nothing for a restart, and logging `node failed in <phase>: <what>` for an escaped error. Exit classes answers which code a given failure gets, and `runNode` is the one caller that has the phases; a program with its own `main` (the gateway) had no way to ask, so it kept a table of its own. This replaced that table and its log lines in the C++ gateway of the time (the C++ `detail::endLifecycle` is now this function) (#703). The gateway is Rust since #847 and asks `hypha_sdk::lifecycle` | own `main` |
| Worker thread stop | How does a worker thread of an application sleep, or keep a rate, and end at the node's stop? | `Node::stopToken()` (a `std::stop_token`): a wait on it (`std::condition_variable_any`) ends at the stop, and a rate is a deadline that advances by one period. The stop is the one `runNode` already ends the run with; `sleepFor` and `sleepUntil` are in Hypha-playground's `ports/hypha_companions` (#550) | — |
| Hand-over to the publishing thread | How does data from a thread the node does not own (a vendor SDK's callback) reach the one thread that publishes? | A bounded queue of the application that ends at the node's `stopToken()`: `CloudQueue` of `examples/sensor_pipeline`, `hypha::Handover<Kinds...>` of Hypha-playground's `ports/hypha_companions` (#550). The thread then rings the node's bell (Bell, §3.3) and the step pops and sends: the bell is the wake of the `WaitSet` from a foreign thread (#931). A `Node::post` onto the run thread was not chosen: it puts the driver's conversion on the run thread | #233 |
| Refusal reason | Why did the library refuse a cycle? | `hypha_last_error` (thread-local; every other call clears it on entry, and a call that returns a status other than `Ok` leaves a reason, a generic one that names the call when it has none of its own); the C++ `start()` error carries it, and `hypha::StatusError::reason()` of a call that throws | — |
| Domain | Which whole system on the host is this? | `HYPHA_DOMAIN`; Rust: `hypha_sdk::domain` | all |
| ABI revision | Was the SDK built for this library? | `hypha_abi_revision`, `abi.revision` | all |
| Callback helper | How does a callback borrow its object? | `callback.h` | SDK |
| Umbrella header | What does an application include? | `hypha.h` | all |

### 3.2 Plain endpoints

One node type, `hypha::Node` (owner decision 2026-12-15, #930; it replaces the callback shapes of #661). A node sends through an `Output`, reads through `Latest` or `Arrivals`, and takes time from a rate, a trigger or a bell. The plain publisher, subscriber, timer and raw API and the old session handle are test API: `hypha::testing::Bus` and its endpoints. Pick the shape by the work:

| The work is | Shape | Where |
|---|---|---|
| A call at a fixed rate that owns no inputs | `Node`, `setRate()`, the work in `step()` | §3.3 |
| One handler per arriving message | `Node`, an `Arrivals<T>` input and `setTrigger()`; or a `Latest<T>` input read at a rate | §3.3 |
| A driver with threads of its own (vendor SDK, serial port) | `Node` with `addBell()`: the thread rings, the step sends through an `Output` | §3.3 |
| A step over inputs at a rate | `Node`, rate `rate_hz` of `[cycle]` | §3.3 |
| A step on each sample of one or several inputs | `Cycle::setTrigger` in a `Node` | §3.3 |
| A triggered step that also wakes at a time of its own | `Cycle::setDeadline` | §3.3 |
| A second step, or a cycle in a node written by hand | Composed `hypha::Cycle` | §3.3 |
| A simulator that drives `/clock` in lockstep | `Cycle::setClockDriver` | §3.3 |
| A test or probe that feeds or watches a node on a bus | `hypha::testing::Bus` | below |

The plain endpoints, as they stay:

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Test bus | How does a test feed and watch the node under test with plain endpoints? | `hypha::testing::Bus` (`testing/bus.h`): `Bus bus("name"[, "file.toml"])`, `advertise<M>(port \| Topic, options...)`, `subscribe<M>(port \| Topic, callback, options...)`, `timer(period, callback)`, `run()`, `runFor(limit)`; a default-constructed `Bus` joins no session. It exists only under `HYPHA_FEATURE_TESTING`: the default SDK has it, the vehicle build does not install it, and `#include <hypha/testing/bus.h>` fails there with an `#error`. `hypha/hypha.h` does not include it. `backend::SessionLease` (`backend/session.h`) joins and leaves the session for `runNode` and `Bus`. The node's own `~/state` report uses a small internal publisher and timer, not these endpoints. Five C functions only the testing API uses are declared under the feature: `hypha_waitset_attach_subscription`, `hypha_publisher_reserve_frame`, `hypha_loan_shrink`, `hypha_subscriber_state`, `hypha_subscriber_topic` (`abi.revision` 50) | tests |
| Typed publisher | How does a test publish a message outside a cycle? | `testing::Bus::advertise<T>()` (`testing::Publisher`, `testing/publisher.h`), `topic.h`, `hypha_publish`, `hypha_publisher_loan_frame`, `hypha_loan_send`, `hypha_loan_drop`, `hypha_publisher_destroy` | app 2, ex 2 |
| Typed loan | How do I write a camera frame or a lidar cloud straight into the shared-memory slot, once? | `Output<M>::loan(head, capacityBytes)` -> `Loan<M>` (`loan.h`: `message()`, `data()`, `Loan::put`, `send(Loan<M>&&[, usedBytes])`; `testing::Publisher<M>` has `loan` and `publish(Loan<M>&&[, usedBytes])`) for messages with a single trailing numeric array (`hypha::message_traits::LoanedField<M>`, 15 standard types). Refusals (`PoolExhausted`, `LoanLimit`, `InvalidArgument`) do not count as lost frames. Below: `LoanedBuffer::shrink`, `RawPublisherHandle::reserve`, `hypha_publisher_reserve_frame`, `hypha_loan_shrink`, `HYPHA_STATUS_LOAN_LIMIT` (`docs/cpp-api.md`) | camera and lidar driver ports (#255) |
| Zero-copy receive | How does a subscriber or a cycle read a camera frame or a lidar cloud where it arrived, without a copy? | `hypha::View<M>` (`view.h`, its field walks in `detail/view_fields.h`), generated for a message whose loaned field is an array of bytes (`Image`, `CompressedImage`, `PointCloud2`, `OccupancyGrid`, the byte MultiArrays): M's fields, decoded, the array a `std::span` of the received bytes. `hypha::ViewPtr<M>` owns one as `M::ConstPtr` owns a message (`msg->width`, `msg->data[i]`, `*msg`); it converts from a `std::shared_ptr<const M>`. `testing::Subscriber<View<M>>` (callback `const ViewPtr<M>&`), `Arrivals<View<M>>::samples()` (a `ViewPtr<M>` each), `Latest<View<M>>` (`*port`, `sample()`). The CRC is checked once, on receive. A ViewPtr reads the slot inside its callback or step; one held past the return owns a copy of the bytes, made once and logged; a cycle logs the copy as a warning, unless the node held the view with `hypha::keep(view)` (same type, no log). `hypha::toMessage(view)` copies one into an M. A cycle input on host time, or in an open-loop playback with no `Latest` port on the source, reads a message of 64 KiB or more in place in its history. `View<M>` stays beside the decoded message until #653 decides in-place readable messages (owner, 2026-12-11, #662). | camera and lidar consumers, the voxel filter port (#255) |
| Cycle loan | How does a cycle step write a large output in place? | `Output<M>::loan(head, capacityBytes)` gives a `Loan<M>` of the step; `Output<M>::send(Loan<M>&&[, usedBytes])` registers it, shrunk, in the order of the step's sends, sent after a successful step only. Several loans, of several outputs, may be held beside `send(const M&)`. A loan dropped unsent, or kept past its step, returns its slot; a send of a loan of an earlier step throws `std::logic_error`. A `StepHarness` keeps the message a loan sends in `sent()`. `Output<M>::sendInPlace(head, capacityBytes, fill)` is the one-path form: it falls back to memory of its own, and sends the same bytes, when the loan is refused. Below it: `hypha_cycle_emission_lend`, `hypha_cycle_emission_send`, `hypha_cycle_emission_return`. | the voxel filter port (#255) |
| Publisher readiness | Is anyone listening yet, and did someone join? | `testing::Publisher::subscriberCount()`, `Output::subscriberCount()`, `Output::hasSubscribers()`, `hypha_publisher_subscriber_count`; a step that compares the count with its last step's sends a snapshot to a subscriber that joined (cpp-api/cycles.md, #358) | app 1, tools, move_base |
| Typed subscriber | How does a test handle each message as it arrives? | `testing::Bus::subscribe<T>()` (`testing::Subscriber`, `testing/subscriber.h`), `hypha_subscribe_typed`, `hypha_subscriber_destroy`, `hypha_subscriber_topic` (testing feature) | ex 1 (tests only) |
| Topic name overloading | Can two message types, or two versions of one type, share a topic name? | Yes (#209): each MD5 is its own stream with isolated queues and slots. A subscriber whose own stream has no publisher warns `no publisher connected`; `hypha topic list -v` and `hypha top` name the published schemas from the bus listing (#333, #551). Untyped readers follow all streams via `StreamFollower` (`hypha_sdk`); tools label/filter by `--type`/`--md5`, ROS 1 bridge bridges the first stream. Uses existing MD5 + the schema hash of each listed stream (`docs/tools.md`) | tests; tools (`docs/tools.md`) |
| Wake on a sample | When does the run wake for a sample? | Publishers always notify on send. Callback subscribers and triggered-cycle triggers attach a listener and wake immediately; rate-cycle inputs drain on tick (or every turn under sim time) with no listener. Failed notifications count in `transport.failed_notifications`. Wildcard subscriptions poll every 1 ms (`docs/execution-model.md`) | all nodes |
| Standard services | Which `.srv` types does the SDK ship? | Each `.srv` generates its two halves as plain messages, `Srv::Request` and `Srv::Response` (`std_srvs::SetBool::Request` is `std_srvs/SetBoolRequest`), with the MD5 ROS gives each half, so an application sends them on a request topic and a reply topic; hypha has no request/response call (#552). `std_srvs/Empty`, `Trigger`, `SetBool` (`<std_srvs/SetBool.h>`), as it ships `std_msgs`; and the services of ROS 1 Noetic of the packages whose messages it ships, unchanged, so with ROS's MD5: `nav_msgs/GetMap`, `GetPlan`, `LoadMap`, `SetMap`, `sensor_msgs/SetCameraInfo`, `diagnostic_msgs/AddDiagnostics`, `SelfTest`, `tf2_msgs/FrameGraph` (`crates/hypha_msgs/upstream` records where they came from; `hypha_msgdef`'s `golden_srv_md5.txt` pins the MD5s; #315) | mrs, map_server and arena_camera ports |
| Publishing from the shell | How does an operator send one message, latched or at a rate, as `ros2 topic pub`? | `hypha topic pub <topic> '<toml>' [--type <package/Name>] [--msg-path <dir>] [--latched] [--rate <hz>] [--wait <s>]`: the type from the topic's streams or the message paths, the message as TOML, one key per field (`docs/tools/observing.md`, #413) | localization start-up, tests |
| Timer | How does a test run a callback at a rate? A node uses `setRate()`. | `testing::Bus::timer` (`testing::Timer`); a callback of the running `WaitSet` may create one (`hypha::bridge::waitset_attach_timer`, #90); it joins at the next work item | app 1, mrs 3, ex 3 |

### 3.3 Cycles

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Cycle node | How do I write a node whose work is a step? | `hypha::Node`, `node.h`; the cycle has the node's name and its rate is `rate_hz` of `[cycle]` | app 10, mrs 7, ex 3 |
| Composed cycle | How do I add a second step, or a cycle in a node I write myself? | `hypha::Cycle`, `hypha::Port`, `cycle.h`, `cycle_runtime.h`, `cycle_port.h`, `hypha_cycle_create` (the caller owns the handle), `hypha_cycle_commit`, `hypha_cycle_destroy`, `hypha_cycle_set_class_based` | app 2, mrs 2, ex 3 |
| Unit-testing a step | How is a step tested without a bus, and how does it drive inputs, outputs and deadlines? | `hypha::testing::StepHarness` (`testing.h`, not in `hypha.h`): `set`, `setStale`, `setNeverArrived`, `setStagnant`, `deliver` (ages `Arrivals`, #248), `step`, `sent` (the last step), `allSent` (every step, with its time; #419) and `deadline`. Refuses disabled `optionalTopic` ports; does not advance the process clock. A step runs through `detail::CycleRunner`, as a started cycle's does, over the library's step cycle (`hypha_step_cycle_*`: `begin` and `end` around the step, `sent_count` and `sent_message` for what it sent; held by the default-on `testing` feature of `hypha_ffi`, which turns on the `testing` feature of `hypha_node`; a vehicle build has neither the functions nor their declarations, its C++ SDK has no `step_harness.cpp`, and its install has no `testing.h`). Capture, supervision, output-budget and deadline rules run below the C ABI | tests |
| Silence in a step test | Is a delivered input too old at this step? | `StepHarness::deliver(port, value, sentAt)`: judged at each `step()` by the port's `silence_ms` via `value_usable_within` (no `Arrivals` variant) | tests |
| Golden-sample step test | How does a recorded MCAP fixture drive a step test, and how are its golden outputs read? | `hypha::testing::McapReplay` (`testing/mcap_replay.h`, link `hypha::testing_mcap`, `hypha_mcap_*`): `feed(port)`, `feedIfPresent(port)`, `stepDue()`, `next(harness)`, `endAt(time)`, `read<M>(topic)` -> `Recorded<M>` | tests |
| Test on the bus | How does a test that uses the bus stay apart from other tests and from a running system? | `hypha_add_test(<target>)` (CMake, beside `hypha_generate_messages()`): the test runs in the domain `t_<pid of ctest>_<n>` under the test root `t_`; `hypha clean --domain t_` removes the test domains nobody uses | mrs, scan_cycle, sensor_pipeline |
| Latest input | What is the newest value of a topic? | `hypha::Latest`, `hypha::Input`, `cycle_latest.h`, `cycle_input.h`; `*port` reads a usable value or throws `hypha::InputNotUsable`, `lastKnown()` reads an old one on purpose; `sentAt()`, `sequence()`, `publisherId()` read the frame header of the held value | app 6, mrs 8, ex 3 |
| Arrivals input | What arrived since the last step, in order? | `hypha::Arrivals`, `cycle_arrivals.h` (it includes `cycle_arrivals_merge.h`, the home of `visitArrivalsInOrder()`) | app 7, mrs 6 |
| Ports on one topic | How do several ports read one topic? | Each port on the topic has its own subscriber (`source.h`, internal: `hypha_input_source_create`, `hypha_input_source_destroy`, `hypha_cycle_bind_input`); a topic admits 64 subscribers | app 1, mrs 1 |
| Topic fixed in code | How does an input read a topic that no parameter file names? | `hypha::Topic`, `topic.h` | mrs, tests |
| Output | How does a step send? | `hypha::Output::send(message)`, `cycle_output.h`, `hypha_cycle_bind_output`, `hypha_cycle_emission_reserve`, `hypha_cycle_emission_commit` | app 9, mrs 8, ex 4 |
| Step image | What did this step capture? | `hypha_cycle_image_*`, which take the token of the step (`bridge::WorkKind::Step`) | SDK |
| Port options | How is one port captured or sent? | Tags in the declaration (`optionalTopic`, `advisory`, `unsupervised`, `perStep`, `newestOnly`, `latched`, `maxPayloadDynamic`, and `queueSize` on `testing::Bus::subscribe`), `options.h` | all cycle users |
| Newest sample only | How does an input or a trigger take only the newest pending sample, as ROS's `queue_size` 1? | `newestOnly` on an `Arrivals` port, `HYPHA_CYCLE_INPUT_MODE_NEWEST`; the passed samples are counted in `work_limit_drops_total` and, for a required input, `~/state` `dropped`; the topic's policy does not change | twist_mux port |
| Stream shape | Which service limits does a topic get? | One shape for every topic, as in ROS Noetic (#650): at most 64 publishers and 64 subscribers per stream, a subscriber queue of 1 to 256 samples (32 by default). No endpoint configures QoS. `hypha::queueSize(n)`, `perStep(n)` or the raw `depth` set a subscriber's queue; `maxPayloadDynamic(bytes)` bounds a publisher (cpp-api.md §7). Rust: `MAX_PUBLISHERS`, `MAX_SUBSCRIBERS`, `MAX_QUEUE`, `DEFAULT_QUEUE` | tests, ex 1 |
| Size of a large message | What bound do I name for an image or a cloud, and what does its pool reserve? | `hypha::serializedSize(message)` and `serializedSize(head, loanedBytes)` (`message_size.h`), `hypha topic pool`, the start-up line of a publisher; the rule in cpp-api.md §7.1 | camera and lidar driver ports (#241) |
| Second rate in a step | How does a step run work at a slower rate, or a timer it starts and stops (a ROS timer beside the loop)? | The step polls a grid on `CycleTime::now`; `hypha::companions::CycleTimer` of Hypha-playground's `ports/hypha_companions` is one (#555) | amcl, nav2d_sim, robot_state_publisher, ur5e_demo, autoware_multi_object_tracker |
| Triggered cycle | How do I step once per sample of one or several inputs? | `Cycle::setTrigger` once per trigger port, `hypha_cycle_set_trigger`; the port that fired is the one whose `samples()` is not empty | mrs 3 |
| Step deadline | How does a triggered step ask for a wake-up at an instant of its own, as a ROS timer a callback starts (a group timeout after its first cloud)? | `Cycle::setDeadline(Time)`, `clearDeadline()`, `CycleTime::atDeadline`, `hypha_cycle_emission_set_deadline`; independent of `silence_ms`, on host and simulated time (#465). Beside the fallback (`silence_ms`), which supervises an input; this is a timer of the step | tests |
| Bell | How does a node's own thread (a vendor SDK callback, a device read) run a step of its cycle? | `Cycle::addBell(silence)` returns a `hypha::Bell`; `Bell::ring()` from any thread; `CycleTime::atBell`; `hypha_cycle_add_bell`, `hypha_bell_ring`, `hypha_bell_destroy`. One bell a triggered cycle, with or without triggers; rings before a step merge into one; a silence limit runs a fallback like a port's; a ring after the cycle or node is gone is `Disconnected`; not recorded (#931) | tests |
| Clock driver | How does a simulator drive `/clock` in lockstep? | `Cycle::setClockDriver`, `hypha::ClockDriverOptions` (`cycle_clock_driver.h`), `hypha_cycle_set_clock_driver`, `hypha_cycle_expect_participant` | mrs 1 |

### 3.4 Input limits and supervision

Rule: **`silence_ms` is the input's age limit, from each sample's send time; past it the
input is stale. `stagnation_ms` with `setAlive()` is for a relayed source only: it catches
a source that stopped while its relay still sends. A payload that does not change is not a
fault.**

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Silence limit | Is this input too old to use? | `silence_ms` (required on every enabled input, advisory or not; `0` is no limit), `stale()`, `unsupervised` (the code's way to run without one), `cycle_supervision.h`, `hypha_cycle_bind_input_supervision`, `HyphaInputCapture.late` and `.stagnant` of `hypha_cycle_state` | app 3, mrs 3, ex 1 |
| Untimed input | Has this input no time limit (a ROS timeout of 0.0)? | `silence_ms = 0` or `unsupervised`, `Input::untimed()` (#238). Both spellings stay (owner, 2026-12-11, #662): `silence_ms = 0` in a port table, `unsupervised` for a port declared in code with no table (a `hypha::Topic`), or chosen at run time | ex twist_mux |
| Stagnation | Did the source behind a relay (driver, bridge, gateway) stop while the relay still sends? | `stagnation_ms`, `setAlive()`, `stagnant()` | app 1 |

### 3.5 Time

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Framework time | What time is it for this node? | `hypha::now()`, `hypha::bridge::clock_now_nanos`, `hypha_base/time.h` | app 7, mrs 1, ex 4 |
| Host time | How much real time passed? | `hypha::steadyNow()`, which returns `hypha::SteadyTime`: it does not mix with `Time` (#837), `hypha::bridge::clock_steady_now_nanos`, `hypha_base/clock.h` | app 2, ex 1 |
| Step time | When is this step? | `CycleTime` (`now`, `stamp`, `dt`, `missed`); `hypha::now()` returns `now` while the step runs | all cycle users |
| Simulated time | Does this process follow `/clock`? | `HYPHA_USE_SIM_TIME` (`1`/`true`; `follow` is refused), `hypha::bridge::clock_*_sim_time`. The default-on `replay` feature of `hypha_ffi` holds the four setters. A vehicle build (`--no-default-features`) has none of them, and refuses a node created with `HYPHA_USE_SIM_TIME=1` with `NotAvailable`; `scripts/check-vehicle.sh` checks that build | tests, tools |
| ROS stamps | How do I write or read a ROS `Header` stamp? | `hypha::toRosTime`, `hypha::fromRosTime`, `message_stamp.h` | app 9 |

### 3.6 Configuration

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Parameters | What did the node's TOML file set? | `hypha::config()`, `ConfigView`, `config.h`, `config_list.h`, `config_file.h` (`ConfigFile`: another TOML file, read apart), `hypha::bridge::node_config`, `config_value`, `config_list_len`, `config_list_value` | app 8, mrs 10, ex 7 |
| Scalar arrays | How do I read a list of numbers, flags or names? | `ConfigView::requiredArray<T>()`, `requiredArray<T, N>()`, `optionalArray<T>()`, `optionalArray<T, N>()`: each element is read as `required<T>` reads a value; no new C ABI function | none yet |
| Lists inside list entries | Can an entry of `[[sensors]]` hold an array or a `[[sensors.points]]` list? | `sensor.requiredArray<T>("weights")`, `sensor.list("points")` on an entry of `cfg.list("sensors")`; the list is named by its entry, `sensors[1].weights`, for `config_list_len`, `config_list_value`, `config_value` (no new function; #234) | mrs, nmea |
| Value checks | Is this value in range? | `hypha::constraints` in `constraints.h`, which `config.h` includes (`range(min, max)` with integer bounds compares an integer exactly, in C++: no number rule of Rust is repeated), `hypha::bridge::param_validate_number`, `param_validate_nonempty` | app 4 |
| File names | Where is the file a parameter names? | `ConfigView::path()`, `hypha::bridge::config_resolve_key`: against the directory of the file that wrote the key | app 4 |
| Port tables | Which topic does a port read or write? | `[ports.inputs.<name>]`, `[ports.outputs.<name>]`, `hypha::bridge::param_topic`, `topic_validate_public_name` | all |
| Reserved topic names | Which topic names are the framework's? | `/hypha` and every name under `/hypha/` except `/hypha/intercept/` (the state topics of `hypha intercept`): a publisher or subscriber of one is refused with `InvalidTopic` and the log says the prefix is reserved. The transport keeps its own streams there (`hypha/hk/` for housekeeping), and a topic's bus name only drops the leading `/`, so a topic `/hypha/hk/x` would collide with them. `hypha_core::port::is_reserved_topic_name` | all |
| Values of one port | Where does a value that belongs to one input (the priority of an input of a multiplexer) go, so that the node need not name every input twice? | A key of the input's `[ports.inputs.<name>]`, read with `config("ports.inputs.<name>")` before the cycle starts (constructor or `setup()`). A cycle input's `start()` accepts a key that the application has read and refuses any other that is not `topic`, `silence_ms` or, with `setAlive()`, `stagnation_ms`; any other table (an output) leaves it to the unread-keys check (#220) | tests (the `twist_mux` shape) |
| Key set in another scope | Why is a required key "not set" when the file has it? | `ConfigView::required<T>()` and the other required reads add `(found in [table])` or `(found at the top level)` to the message; `hypha::bridge::config_key_hint`; reads no key (#448) | any node |
| Unread keys | Did the file set a key nobody reads? | `hypha::bridge::config_unread_keys` | all (at start) |
| Unread-key check | How does start-up end when the file set a key nobody read, with one refusal text in every language? | `hypha::bridge::config_check_unread`: `Ok`, or `InvalidArgument` with `unread parameter(s): a, b` as the reason of its `Status`; Rust `hypha_sdk::lifecycle::config_check_unread`. Unread keys only lists the keys, so each caller builds the text. This replaces the text the C++ `runNode` built from `unreadKeys()`; a C++ and a Rust node now refuse alike (#703) | all (at start) |
| Keys not read on purpose | How do I keep a key that is set on purpose, but not read in this build or mode, without deleting it? | Code: `ConfigView::ignore(keyOrPrefix, reason)`, `hypha::bridge::config_ignore`. File: a top-level `unused = [...]`, whose every entry must be set. Both leave the unread keys and log the reason once at info (#119) | tests |
| Configuration without a node | How does a tool read a file before it joins the bus? | `hypha::bridge::config_create`; the `rust::Box` that adopts the configuration drops it | tools |
| Composition | How do files share values? | `include = [...]` | mrs |

### 3.7 Reporting

| Feature | Question it answers | API | Users |
|---|---|---|---|
| State | How is this subscriber, cycle or cycle input doing: what did it lose, by cause, refuse and hold, and is it stale or stagnant? Which samples did a subscriber miss? | One record, `InputState` (`input_state.h`, with `InputVerdict`, `InputCapture`, `InputLoss`, `InputTransport`): `loss` (`overflow`, `workLimit`, `sequence`), `ageRejections`, `transport`, and for a cycle input `capture` (`verdict`, `stagnant`, `late`, `ok`, age, held sample, `sampleCount`, `workLimitDrops`). C++: `testing::Subscriber::state()`, `testing::RawSubscriber::state()`, `Input::state()` (the same record inside a step, read from the step's image), `Cycle::health()`, `stale()`, `stagnant()`. C: `hypha_subscriber_state`, `hypha_cycle_state` (a `HyphaCycleState` head with `input_count` and the counters, then one `HyphaInputState` per input in binding order, with no names; `TooLarge` with the count when `capacity` is short), `hypha_cycle_image_binding` and `hypha_cycle_image_reject_sample` inside a step. Every struct the library fills starts with a `size` that the library checks exactly. The samples a subscriber missed are `loss.sequence`; C++ also gives them as `testing::Subscriber::missingSequences()` and `testing::RawSubscriber::missingSequences()`. Rust: `RawSubscriber::state()`, a `SubscriberState` handle that still reads the record (`read()`) and the count (`missing_sequences`) after the subscriber moved into a `WaitSet` attachment, and `RawSubscriber::missing_sequences` (no C ABI) | app 3, tools |

### 3.8 Logging

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Log | How do I write a log line? | `HYPHA_LOG_*`, `hypha_log/hypha_log.h`, `[log]`, `hypha::bridge::log_write`, `hypha::bridge::log_enabled`, `hypha::bridge::log_module_register` | app 15, mrs 11, ex 7 |
| Slow callback | Which callback is slow, and how do I set what slow means for this node? | The warning names the topic, `timer <period>` or `cycle '<name>'`, how long it took and the budget (`hypha: callback of topic '/x' took 46 ms, budget 10 ms, 9 warnings suppressed`), at most once a second for each. The budget is the node's `[log] slow_callback_ms` (0 to 3600000; 0 writes no line); without it, a timer or a cycle has its own period and a subscription 10 ms. No C ABI function: the key is read in Rust at node creation, and `slow_callbacks` of the run report counts the same callbacks (#128) | tests |

### 3.9 Discovery and schema

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Node and stream lists | Who is on the bus, and which streams does each node use? | `hypha_graph_snapshot` (one listing; `hypha_graph_snapshot_nodes` for the nodes alone, without a node; read with `hypha_graph_node` and `hypha_graph_topic`, released with `hypha_graph_destroy`), `hypha::listNodes()`, `hypha::listTopics()` (`graph.h`), `TopicInfo`: each stream with its publishers and subscribers outside the calling node. Held by the default-on `graph` feature of `hypha_ffi`; not in a vehicle build. The Rust SDK also names the node of each port; `hypha top` and `hypha node info` draw the graph from it | tools |
| Schema | What is the definition of a type I received? | Rust: `BusNode::resolve_schema_hash` (no C ABI), `hypha::SchemaIdentityCache` (one cache for the tools and the ROS bridge, replaces their copies), `hypha::is_valid_md5` | tools, ros bridge |
| Topic patterns | Does this topic match a pattern? | `hypha::topic_matches_pattern` (Rust, from `hypha_core`) | tools |

### 3.10 Replay

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Replay flow control | How does a replay wait for its nodes? | `/clock_progress` | tools |
| Replay start order | Can a node start after the player? | Yes: every topic has one shape, so player, recorder and nodes start in any order. The player ignores the `hypha.qos.*` channel keys of an older recording | tools |
| Lockstep wait report | Which node is a lockstep replay waiting for, and why did it stop? | `hypha play`: a notice after 1 s of waiting, and an error that names every awaited node after `--timeout` without progress (`replay-flow-control.md` §6.1, #148) | tools |
| Restart on a backward seek | How does a node start over when time goes back? | `runNode` builds the node and the application again in the same process; `HYPHA_STATUS_CLOCK_REWOUND` | tools, all nodes |
| Scheduling of a launch unit | How does a deployment run its control loop before the other load of the machine, with no change to the node? | Unit keys `nice`, and on Linux `scheduler`, `priority`, `cpus`, set by the `hypha launch` supervisor before the node runs (`hypha_sdk::sys::set_scheduling`, `docs/tools/running.md`); a refusal ends the unit with exit 78 (#369) | nav2d |
| Memory locking of a node | How does a real-time node avoid page faults, with no change to its code? | `HYPHA_MLOCK=1` makes node creation call `mlockall(MCL_CURRENT \| MCL_FUTURE \| MCL_ONFAULT)` (`hypha_sys::lock_memory`; Linux only); a value that is not an on/off switch, or a system refusal, is `InvalidArgument`, and `runNode` exits 70 as for any refused node creation. A page is locked when first touched, so a pool stays sparse. The kernel still counts each mapping in full against `RLIMIT_MEMLOCK`, so the limit or `CAP_IPC_LOCK` must cover the process baseline plus the pool of each publisher port the process owns or reads (`hypha topic pool`). A port holds the slots of its current subscribers, so a smaller port locks less, and a growth maps a new port; a subscriber that cannot map a pool fails its receive with `ResourceLimit` (`docs/tools/running.md`) (#590, #683) | all nodes |
| Open-loop playback | Can a replay run without waiting for its nodes, as `ros2 bag play` does? | `HYPHA_OPEN_LOOP=1`, read by `hypha play` and every node, selects it; the lockstep is the default (#549) | none yet (#102) |

### 3.11 Messages and tools

| Feature | Question it answers | Where | Users |
|---|---|---|---|
| Message generation | How does an application get its message types? | `hypha_msggen`, `hypha_generate_messages()`; every message compares with `==`, field by field | app, mrs, ex |
| Adding to a package of the SDK | How does an application add a message or a service to `sensor_msgs` or another package the SDK ships? | `hypha_generate_messages(PACKAGE sensor_msgs MSG_DIR ... SRV_DIR ...)` with the SDK's package name: the SDK's definitions are read, not emitted, a name the package has is refused, and the target is `sensor_msgs_additions` (`hypha_msggen --base-dir`; cpp-api.md §1.1; #315) | ports with a service of a standard package |
| Wire gaps and checksum in a `.msg` | How does a message file describe padding bytes and an inline CRC-32 for an auto-packed gateway route? | `##@Padding <type> <name>` and `##@CRC fcs32` before a `uint32` field (`hypha_msgdef`, `hypha_fieldbus` plan; `docs/gateway.md` §4.1). Used by customers outside this repository (owner, #709). `[routes.integrity]` is the route-level form | gateway users |
| Another TOML file | How does a node read a TOML file that is not its parameter file? | `hypha::ConfigFile file(path); file.view(prefix)` with every `ConfigView` reader; its keys count for its own `unreadKeys()`, not the node's (#265) | ports of camera drivers |
| Tools | How do I look at, record, replay, launch or bridge a system? | `hypha <tool>`, also `hy <tool>` and the link `hy<tool>` (`hytopic`, ...): `hypha topic`, `hypha top`, `hypha record`, `hypha play`, `hypha convert`, `hypha launch`, `hypha param`, `hypha node`, `hypha doctor`, `hypha foxglove`, `hypha_ros_bridge`, `hypha intercept`, `hypha clean`, `hypha load` (`docs/tools.md`) | operators |
| Topic list | Which topics does the bus have, and of which type, even before one publishes? | `hypha topic list [-v]` (`docs/tools.md`): one line per stream, `name  [type]`, with the MD5 start when a name has several types; it reads the transport's service listing and returns at once, so an advertised topic with no sample sent is listed; `-v` adds the publisher and subscriber counts (`BusNode::list_topics`, `TopicInfo`) | operators |
| ROS 2 bags | How do I replay a ROS 2 bag on hypha? | `hypha convert <bag.db3> -o <run.mcap>`, then `hypha play` (`docs/tools.md`): CDR into ROS 1 serialization from `.msg` definitions, `--xyzirc` for Autoware's point layout | operators |
| Fault injection | How do I change fields of a topic between a producer and its consumers? | `hypha intercept` (config file + latched state topic), driven from `hypha top`'s Intercept tab (`docs/tools.md`) | operators |
| Stale shared memory | How do I remove the shared memory of a domain nobody uses, after a crash or an upgrade? | `hypha clean --domain <prefix>`, or `hypha clean` for the domain of `HYPHA_DOMAIN` (`docs/tools.md`): it keeps a domain while one of its nodes lives, or while the run whose pid follows the prefix lives, and kills nothing. `./clean-shm.sh [--force]` in the repository wipes every domain of the host | operators, tests, `test.sh` |
| Domain shared memory | How much shared memory has a domain written? | `hypha_sdk::clean::domain_shared_memory(domain)`: the allocated blocks of the domain's `/dev/shm` objects on Linux, `None` on other systems, which do not tell it; 0 for a domain without objects, an error for a name that is not a domain (Rust SDK only, no C ABI) | `hypha load` |
| Load measurement | How do I measure latency, loss, missed periods and memory under a defined load, and check them against limits? | `hypha load <workload.toml> --report <file>` (`docs/tools.md`): worker processes from a workload file in a private domain, one JSON report, exit 0 / 1 / 70 | operators, NFR-03 to NFR-06 |

### 3.12 Low level C++ (decided 2026-11-08)

Every tool is Rust and uses the Rust SDK. The C++ SDK has no explicit `WaitSet`: a node
runs its one default `WaitSet` through `runNode`, and a test through `testing::Bus::run()`. Raw
endpoints are test API (`hypha::testing`) for tests that move bytes of any type; a new
application use needs the owner's approval.

| Feature | Question it answers | API | Users |
|---|---|---|---|
| Bridge calls | How does the SDK call the library without a C function? | `hypha::bridge::*` (`hypha_base/bridge.h`, the header that `crates/hypha_ffi/src/bridge.rs` generates, and `hypha::bridge::bytes` for text), the functions of the `cxx` bridge: the clock, log, configuration, parameter, topic-name, node, lifecycle and pulled `WaitSet` functions so far (#939). `backend/abi.h` compares the build id of the glue with the library | all C++ users |
| Raw endpoints | How does a node receive the bytes of one stream, and send bytes of a type known only at run time? | `testing/raw.h`, `testing/raw_api.h` (`testing::subscribeRawOfType`), `testing/raw_publisher.h` (`testing::rawPublisher`) | ex 2 |
| Fieldbus translation | How does a bridge map fieldbus datasets to messages whose type it learns at run time? | The crate `hypha_fieldbus` (`Manifest`, `Plan`), which the Rust gateway `apps/hypha_gateway` calls directly; no C ABI or C++ SDK (#847). The plan checks size, CRC and range and supervises its bus input (`docs/gateway.md`) | `apps/hypha_gateway` |
| Gateway plugin interface | How does an adapter add a proprietary transport or a TRDP or CANopen stack to the gateway without loading the C++ SDK? | `hypha_gateway/plugin.h`: the tables an adapter fills and `hypha_gateway_run()`, in the static library `hypha::gateway`. Its own revision, `HYPHA_GATEWAY_PLUGIN_REVISION`; not part of the C ABI of `libhypha_ffi`. C++ wrappers: `bridge.h`, `trdp_driver.h`, `can_driver.h` (`docs/gateway.md` §2, #847) | `examples/gateway` |
| Gateway diagnostics | Which route of a gateway refuses its input, how often and why? | `~/diagnostics` of a gateway node: `diagnostic_msgs/DiagnosticArray` with one status per route (counters by cause, the last refusal, the two CRC values) and per health check, sent only while the topic has a subscriber. One warning per route and report in the log, module `gateway`. `~/state` answers only whether the node is healthy (`docs/gateway.md` §6.1, #847) | gateway users |
| Explicit run loop | How does a tool own its run loop? | `hypha_sdk::WaitSet` (Rust: `new`, `run`, `run_for`; one handle per node at a time), `hypha_waitset_*` (the C++ SDK runs only the default one, through `runNode` or `testing::Bus`) | tools (Rust) |
| Subscription callbacks in a run loop | How does a Rust tool react to samples without polling? | `hypha_sdk::WaitSet::attach_subscription(subscriber, callback)`, `attach_waking_subscription` (samples end the current run once the turn delivered every queued one, so `run_for` returns at once) and `detach`, over `hypha_node::safe::waitset_attach_subscription` and the pull calls `waitset_next` and `waitset_done`, which the bridge wraps as `waitset_next` and `waitset_done` and the C ABI as `hypha_waitset_attach_subscription`; the SDK keeps each closure by its attachment id. A literal topic wakes the run per sample; a wildcard one is read every 1 ms. A callback `Err` fails the run, and `RunResult::err` carries its message. | `hypha intercept`, `hypha play` |
| Wait for samples of a reader | How does a Rust tool block until a subscriber it reads itself has data? | `hypha_sdk::WaitSet::attach_wake(&[&RawSubscriber])`: a registration that ends the run when one of the subscribers gets a sample, and leaves the sample to `try_receive`. It does not claim the subscribers. A sample that came since the last run ends the next run at once. `StreamFollower::wait(bus, timeout)` does it for the followed streams; the tools wait on it for at most 200 ms (`hypha topic echo`, `hz`, `delay`, `bw`, `foxglove`, `record`). Over `hypha_node::safe::waitset_attach_data_wake` (Rust only, no C ABI) | `hypha topic`, `hypha foxglove`, `hypha record` (#712) |
| Owning receive | How does a tool keep a sample after the callback? | `hypha_sdk::RawSubscriber::try_receive`, `ReceivedSample` (Rust SDK only, no C ABI) | tools (Rust) |
| CLI tool node name | How do several copies of one command-line tool run in one domain? | The node name `_hyphacli_<tool>` (`hypha::is_cli_node_name`): any number of processes hold it, `hypha top` does not show it, and any node start reclaims it when it is dead. It has no `~/` names and runs no cycle. It replaces the tools' own names and `hypha top`'s own-name filter. | tools: `hypha top`, `hypha topic`, `hypha node`, `hypha record` without `--sync` |

## 4. Decisions and open items

### Open
| Item | Notes |
|---|---|
| ABI folds for next wave | Pre-commit cycle setters (`hypha_cycle_set_class_based`, `_set_trigger`, `_set_clock_driver`, `_expect_participant`) stay separate. |

### Decided (archive)
| Item | Decision |
|---|---|
| State record (#659) | One record answers "how is it doing?" for a subscriber, a cycle and a cycle input (§3.7): loss by cause, age rejections, transport counters and, in a cycle, the capture with the verdict and the `stagnant` and `late` flags. The `HYPHA_FAULT_*` bit mask and the per-binding health structs are gone. An application reads `loss.total()` and does not re-derive loss from the counters. |
| Callback endpoints beside cycles | Superseded (2026-12-15, #930): one node type, `hypha::Node`. The plain endpoints are test API (`hypha::testing::Bus`), and a driver's thread rings a bell. The table of §3.2 says which shape to use. |
| Input limits | Always read `silence_ms` / `stagnation_ms` from port tables, at most one hour. An untimed input is declared, never omitted: `silence_ms = 0` or `unsupervised`; it is never stale, and an untimed trigger runs no fallback (#238). |
| Time & stamps | `toRosTime` throws `std::out_of_range` instead of returning `std::optional`. `fromSeconds` / `Duration * double` throw on NaN/Inf (#126). `hypha::now()` returns `CycleTime::now` during a step. `Rate` and clock sleeps removed in favor of a rate (`setRate()`; `testing::Bus::timer` in tests). |
| Process & threading | Every `runNode` node and `testing::Bus` of a process shares one session (ref-counted, `backend::SessionLease`) and one config (#97, #208). Concurrent `WaitSet` access is detected via atomic owner token and returns `InvalidState` (#83). |
| Replay & rewinds | Simulated time going backward ends the run with `ClockRewound` and restarts the process (FSR-37); in-place rewind removed (#130). The lockstep is the default; `HYPHA_OPEN_LOOP=1` selects open-loop playback (#102, #549). Plain callbacks do not participate in lockstep (#153). |
| Stream shape & payload bounds | One shape (#650): 64 publishers, 64 subscribers, a queue of 1 to 256 (default 32). Every subscriber is equal; a subscriber may open a topic first; the 65th endpoint is `ResourceLimit`, a queue above 256 `InvalidArgument`. `HyphaQos`, `hypha::Qos`, `QosOf` and the presets are deleted; status 17 is retired. Fixed-size types bound to encoded size; dynamic types grow from 4 KiB (`initial_payload` hint in the C ABI) unless `max_payload` is set. A port is chunks: it adds a chunk of each subscriber's queue plus 2, reserved whole, when it admits the subscriber, and releases it at its next housekeeping after the subscriber left (shm-transport §6.5); mapped memory never moves. A growth that `/dev/shm` or a mapping refuses never stops a send to an admitted subscriber: the new one waits, `HyphaInputTransport.waiting_publishers` counts the publishers that have not admitted it, `hypha topic list -v` shows `(n waiting)`, and the publisher tries again after 1, 2, 4, 8, 16, then every 32 s. A queue holds at most 64 MiB of samples in a port (`MAX_QUEUE_BYTES`); a publisher holds 1 to 64 loans; a payload bound above 4294967295 or a first slot above the bound is `InvalidArgument`. `hypha_cycle` owns per-step `EmissionBudget`. Large messages (#241): one pool rule, `qos::pool_samples_for` (cpp-api.md §7.1); `serializedSize` and `hypha topic pool` give the numbers: the tool prints what a port maps and reserves from `qos::port_bytes`, the function the transport sizes its chunks with, and refuses loans or a payload outside those limits; a port of 1 MB or more is logged, and one over half of `/dev/shm` warns. hypha does not check a container's memory limit; its sizing rule is in shm-transport §6.5. |
| C++ API & cycle simplification | Single endpoint constructors (`advertise`, `subscribe`, `timer`, throwing on error; test API since #930), compile-time port option tags (`optionalTopic`, `advisory`, etc.), `StepHarness`, `Node` rate from `[cycle]`, `setTrigger` accumulates multiple triggers (#206), `newestOnly` on an `Arrivals` port (#210: the reader takes the newest pending sample, the others are work-limit drops; the topic is unchanged), `hypha::Status` with `name()` (#100), `hypha::Port` & `hypha::Input<M>` public. Legacy builders, `*Options` structs, `prepare()`, `Switchable`, `overflow_policy`, `hypha_waitset_create`/`_destroy`, and dead C ABI items removed. |
| Application checks (#121) | An application's own health (device connected, fix held) is in `~/state` as `NodeState.checks` (`hypha_msgs/NodeCheck`: name, level, message), reported through the public `hypha::reportChecks(owner, checks)` (bridge `node_set_checks`). The rule is Rust's (`node_state.rs`): an `ERROR` or `STALE` check makes the node `DEGRADED` (`WAITING` still wins while an input never arrived), `WARN`/`OK` only show, an unknown level is a fault. A refused report (over 64 checks, a name over 128 bytes) changes nothing; a message over 256 bytes is cut. Hypha-playground's `DiagnosticUpdater` (`ports/hypha_companions`) reports one row per task. |

## 5. Not in hypha

Applications build these themselves, from public ports, subscribers and publishers (rule 6).
`ports/hypha_companions` and `ports/request_reply` are in Hypha-playground.

| Capability | How an application builds it |
|---|---|
| Request/response | A request topic and a reply topic; the client matches a reply by an id it carries (`ros1-migration-guide/reference.md` §4). Example: `ports/request_reply` |
| Actions | A goal, a cancel, a feedback and a result topic, each goal with its id, built as request/response |
| Parameter server, reconfiguration at run time | Parameters are read once at start. A value that changes at run time is an input topic the node reads in its step |
| Node lifecycle states | The node keeps its own state machine, driven by an input topic, and gates its outputs on it. `~/state` carries the input verdict and the checks, not a lifecycle state |
| Message filters, time synchronisers | `Arrivals` ports, with the stamps matched in the step (`ros1-migration-guide/reference.md` §4) |
| Diagnostic aggregation | A node that subscribes to `/diagnostics` and publishes the summary. `DiagnosticUpdater` in `ports/hypha_companions` publishes the rows it reads |
| TF | The frame tree, the transform buffer and the broadcaster over `/tf` and `/tf_static`. Example: `ports/hypha_companions` |
| Transport between hosts | A bridge process on one of the SDKs (`architecture.md` §4.2) |
| QoS configuration | Every topic has one shape; a subscriber sets only its queue depth (section 4, "Stream shape & payload bounds") |
| Composition in one process | Each node is a process that `hypha launch` starts. Shared memory gives zero copy between processes. Work that must share one process goes into one node |
| Timing histograms per step | The step reads the clock at its start and end and keeps its own histogram. `hypha load` measures latency and missed periods of a workload (section 3.11) |
