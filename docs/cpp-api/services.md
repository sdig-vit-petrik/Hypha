# C++ API: Services

Part of the [C++ API guide](../cpp-api.md) (sections 8). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 8. Services

A service is a request and its answer between nodes, typed by a ROS 1 `.srv` (design:
[native-services.md](../design/native-services.md)). A name has at most one server, across every version
of its type, and a call ends in exactly one outcome. Sections 8.1 to 8.3 cover plain nodes and
`ApplicationNode`s; section 8.5 the cycle ports `Requests<Srv>` and `Calls<Srv>`.

Shipped services: the SDK ships `std_srvs` (`Empty`, `Trigger`, `SetBool`) and the ROS 1 Noetic
services of the packages whose messages it ships, each as `<package>/<Name>.h` with `Request`,
`Response`, `TYPE_NAME` and `MD5`, and the `.srv` unchanged, so the MD5 is ROS's: `nav_msgs/GetMap`
(`6cdd0a18...`), `GetPlan`, `LoadMap`, `SetMap`; `sensor_msgs/SetCameraInfo` (`bef1df59...`);
`diagnostic_msgs/AddDiagnostics`, `SelfTest`; `tf2_msgs/FrameGraph`. A ROS client through the bridge, a
recorded call and code written against `nav_msgs::GetMap` meet them as in ROS. The other shipped
packages (`std_msgs`, `geometry_msgs`, `rosgraph_msgs`) have no services. `hypha_generate_messages()`
with `SRV_DIR` generates an application's own, and can add to an SDK package (section 1.1). A map does
not fit the default 4 KiB service bound (section 8.4): the server and its clients include one header
that specializes `hypha::ServicePolicyOf<nav_msgs::GetMap>` with bounds for their map, 64 MiB at most.

### 8.1 A server

```cpp
#include <std_srvs/SetBool.h>

auto server = node.advertiseService<std_srvs::SetBool>(
    "set_enabled", [this](../hypha::Request<std_srvs::SetBool>& request) {
        if (!this->ready_) {
            request.refuse("not initialised");   // the client reads Refused
            return;
        }
        request.reply({.success = true, .message = request->data ? "on" : "off"});
    });
```

```toml
[ports.servers.set_enabled]
service = "~/set_enabled"          # /<node>/set_enabled
```

- The handler runs on the run thread, between turns, like a subscription callback. It does one of
  three things: `reply(response)`, `refuse()` or `refuse("why")`, or `defer()`. A request left without
  any of them is refused when the handler returns (`the server's handler did not answer the request`),
  counted and logged once. A handler that throws answers its request as failed (the client reads
  `ServerLost`) and fails the run, as any throwing callback does.
- Names: `hypha::Service{"/abs/name"}` instead of a port fixes the name in code. A port without a
  table is refused with `ConfigError` (exit 78), and the message prints the stanza to add. A second
  server of a name a live node serves is refused (`ResourceLimit`), naming the holder and its type.
- Destroying the `ServiceServer` ends every request it holds: their clients read `ServerLost`.

Deferred answers: `request.defer()` returns a `hypha::Deferred<Srv>`, a move-only handle any
thread answers later with `reply()` or `refuse()`. Here the camera's handler hands the request to the
worker that owns the device, which answers between two grabs:

```cpp
void setup(hypha::Node& node) override
{
    this->setExposure_ = node.advertiseService<camera_control_msgs::SetExposure>(
        "set_exposure", [this](../hypha::Request<camera_control_msgs::SetExposure>& request) {
            this->commands_.push({request->target_exposure, request.defer()});
        });
}

// on the worker, between two grabs
while (auto command = this->commands_.tryPop()) {
    float reached = 0.0F;
    const bool success = this->device_.setExposure(command->target, reached);
    command->reply.reply({.reached_exposure = reached, .success = success});
}
```

A `Deferred` destroyed while it holds a request refuses it (`a deferred request was destroyed
unanswered`): no request ends in silence. After its server is destroyed, or its client left, `reply()`
returns `Disconnected`. An answer from another thread carries the process's framework time and is not
part of a deterministic replay.

### 8.2 A client in a node

```cpp
auto trigger = node.serviceClient<std_srvs::SetBool>(hypha::Service{"/localization/ekf/trigger_node"});
if (trigger.call({.data = true}, [](../const hypha::CallResult<std_srvs::SetBool>& r) {
        if (!r.ok() || !r.response().success) HYPHA_LOG_WARN("trigger_node: {}", hypha::describe(r));
    }) != hypha::CallStatus::Sent) {
    HYPHA_LOG_WARN("trigger_node: not sent");
}
```

`call()` sends at once and returns a `[[nodiscard]] hypha::CallStatus`: `Sent`, or a local refusal
that sends and calls nothing: `Busy` (the client has its limit of calls in flight, including calls the
server still holds after they timed out) or `TooLarge` (above the bound). After `Sent` the callback
runs exactly once with the outcome, on the run thread at a later turn, never inside `call()`:

| `CallOutcome` | When | `mayHaveRun()` | `safeToRetry()` |
|---|---|---|---|
| `Answered` | the server replied; `ok()` and `response()` | yes | no |
| `Refused` | `refuse()`, a request left unanswered, a `Deferred` destroyed unanswered, a response above its bound | no | yes |
| `NoServer` | no live server of the stream until the timeout | no | yes |
| `NotSent` | nothing was sent: the transport refused the request, or a blocking call was `Busy` or `TooLarge` | no | yes |
| `ServerLost` | the server exited, crashed or was destroyed; its handler threw; its answer did not verify | yes | no |
| `Timeout` | no answer within the timeout | yes | no |

- `describe(result)` gives the outcome as one line: `refused: not armed`, `timeout after 1 s (policy
  defaultService)`.
- A client may call before its server exists: the call waits in one of its slots, is sent when a
  server appears, and ends `NoServer` at its deadline. `ready()` (ROS 1 `exists()`) says whether a
  live server exists now; `pending()` whether an outcome is still to come.
- Destroying the client drops its in-flight outcomes uncalled.
- The timeout is the policy's (1 s for `defaultService`). `hypha::timeout(d)` as the last argument of
  `serviceClient()` overrides it in code, and `timeout_ms` in the client's table overrides both:

```toml
[ports.clients.trigger]
service = "/localization/ekf/trigger_node"
timeout_ms = 2000
outstanding = 1                    # calls in flight, at most the policy's
```

### 8.3 A blocking client: a worker thread, a test, a tool

```cpp
auto takeoff = node.serviceClient<std_srvs::Trigger>(hypha::Service{"/uav1/uav_manager/takeoff"}, hypha::blocking);
if (!takeoff.waitForServer(hypha::Duration::fromSeconds(5))) { /* no server */ }
const hypha::CallResult<std_srvs::Trigger> r = takeoff.callAndWait({});
```

A blocking client is attached to no `WaitSet`: `callAndWait()` waits on the calling thread and returns
the outcome; a call refused before sending reads `NotSent`. On the run thread, in any callback,
`callAndWait()` and `waitForServer()` throw `InvalidState`, since that thread must deliver the answer;
the message says to use `call(request, onResult)`. The library starts no thread for it.
`callAndWait()` and `waitForServer()` count their timeout on the host's monotonic clock, also under
`HYPHA_USE_SIM_TIME=1`: a `/clock` that stops or never starts does not hold the calling thread. A
client of a node's `WaitSet` counts its timeout on the node's clock, simulated or not.

From the shell, `hypha service call <service> '<toml>'` (`'data = true'`) is the operator's `rosservice
call`. A server registers its `.srv` definitions when created, so the tool encodes the request, prints
the response, and exits with a code per outcome ([tools.md](../tools.md), `hypha service`). Every client,
the tool's included, logs each finished call as a `hypha_msgs/ServiceCall` on `<service>/calls` while
someone reads it (`hypha topic echo /camera/set_enabled/calls`; recorded by `hypha record`). A record
carries the first 16 KiB of request and response, their lengths and a `truncated` flag, so logging
needs no payload bound.

### 8.4 Limits, and services in a cycle

A service has a policy as a topic does (section 7): a `hypha::ServicePolicy`, mapped to the type by
`hypha::ServicePolicyOf<Srv>` in a header both ends include. The default, `defaultService`, admits 8
clients (and 3 more for tools), 2 calls in flight each, 4 KiB each way, and a 1 s timeout. A request
above its bound is `TooLarge` at `call()`; a response above it gives the server `TooLarge` from
`reply()` and the client `Refused` with the sizes. Map-sized data goes on a latched topic; a service
carries a small request and its acknowledgement.

### 8.5 A server and a client in a cycle

In a cycle a service is a port (`hypha/cycle_service.h`, `CycleNode::Requests`, `CycleNode::Calls`).
Requests are an input of the server's steps and calls an output of the client's, so a service changes
nothing between two steps and a replay repeats it exactly (FSR-44).

```cpp
class ControlManager final : public hypha::CycleNode {
    Requests<mrs_msgs::String>  switchTracker{*this, "switch_tracker"};  // [ports.servers.switch_tracker]
    Calls<std_srvs::SetBool>    arming{*this, "arming"};                  // [ports.clients.arming]
    Arrivals<nav_msgs::Odometry> odometry{*this, "odometry"};

    void step(const hypha::CycleTime&) override {
        for (hypha::Request<mrs_msgs::String>& request : this->switchTracker.requests()) {
            request.reply({.success = this->select(request->value), .message = "switched"});
        }
        if (auto result = this->arming.result()) {          // the call of an earlier step
            if (!result->ok()) HYPHA_LOG_WARN("arming: %s", hypha::describe(*result).c_str());
        }
        if (this->mustDisarm() && this->arming.call({.data = false}) != hypha::CallStatus::Sent) {
            HYPHA_LOG_WARN("arming: %s", hypha::toString(this->arming.lastStatus()));
        }
    }
};
```

- Requests: `requests()` gives the step at most `per_step` requests of the server's table (default
  8); a second call in the same step gives the same ones. Each is answered by `reply()`, `refuse()` or
  `defer()`, and the answer leaves after the step, with its outputs. A request read and left alone is
  refused after the step. A step that never calls `requests()` reads none: they wait for a later step,
  bounded by the client's timeout. A failed step sends no output and no answer: the requests it read
  end `ServerLost` (`server step failed`), since the step may have changed state.
- Deferred: a `Deferred<Srv>` (from `defer()` in a step or from a plain server's handler) answered
  during a step of any cycle of the node leaves after that step, and `reply()` returns `Ok` at once. If
  that step then fails, the client reads `ServerLost` (`server step failed`) and the `Deferred` is used
  up. An answer that cannot leave after the step is logged. Answered on another thread or in a plain
  callback, it leaves at once. A chain of calls is a `hypha::Sequence` (section 8.6).
- Calls: `call()` stages a call: `Sent`, `Busy` (the port has `outstanding` calls in flight,
  default 1, this step's included) or `TooLarge`. A sent call leaves after the step, stamped with its
  time. A failed step sends none: each call it staged ends `NotSent`, which the next step reads.
- Outcomes: `result()` gives the next outcome the step holds, `results()` all of them: the
  outcomes of earlier steps' calls. An outcome a successful step does not read is dropped after it,
  logged once and counted (`unreadResults()`), so fire-and-forget does not wedge the port; a failed step
  passes its unread outcomes to the next step. Timeouts count in framework time: a call of a step at S
  times out at the first step at or after S + timeout.
- Replay: on simulated time a step at T holds the requests and outcomes stamped before T, requests
  ordered by stamp, client node, client port and sequence. A request is served at the server's first
  step after the client's, and its answer read at the client's first step after that, whatever
  `--chunk` or turn order, also for two cycles of one `WaitSet` (execution-model.md §6.6 item 5). Cycles
  of two `WaitSet`s of one node are not held against each other: logged, and not deterministic. A
  triggered server reads a request at its next trigger after it, so a server triggered only by its
  client's topic serves the client's call of step `t` at the client's next trigger (the trigger at `t`
  and the request share a stamp, and requests are cut before it).
- Outside the replay: a request from `hypha service call` or a plain node is served at the first
  step after it came, and the answer of a server that reports no progress is read at the first step
  after it came, whatever the stamps: not deterministic, logged once.
- A step that fails on replay fidelity (a lost input) has already sent its answers and calls, as it
  sent its outputs.
- A `testing::StepHarness` drives these ports with the test as client and server, by the same rules
  (section 5.4, "Test a step without a bus").

### 8.6 A chain of calls: `hypha::Sequence`

A callback that calls one service after another and then replies (MRS `uav_manager`'s takeoff,
`docs/design/native-services.md` §8.2) is a `hypha::Task`, a C++ coroutine that a `hypha::Sequence`
runs over steps. Both are in `hypha/sequence.h`, a tier-2 companion that `hypha/hypha.h` does not
include. It reads in the order of the ROS callback, and each failure is a value the code handles.

```cpp
class UavManager final : public hypha::CycleNode {
  public:
    Requests<std_srvs::Trigger> takeoff{*this, "takeoff"};
    Calls<mrs_msgs::String>     switchController{*this, "switch_controller"};
    Calls<mrs_msgs::String>     switchTracker{*this, "switch_tracker"};
    Calls<mrs_msgs::Vec1>       trackerTakeoff{*this, "tracker_takeoff"};
    Calls<std_srvs::SetBool>    toggleOutput{*this, "toggle_output"};
    Calls<std_srvs::SetBool>    arming{*this, "arming"};
    Calls<std_srvs::Trigger>    eland{*this, "eland"};

    void step(const hypha::CycleTime& time) override {
        for (hypha::Request<std_srvs::Trigger>& request : this->takeoff.requests()) {
            if (this->takeoffSeq_.running()) {
                request.reply({.success = false, .message = "takeoff in progress"});
            } else {
                this->takeoffSeq_.start(request.defer(), this->runTakeoff());
            }
        }
        this->takeoffSeq_.advance(time);  // in every step while it runs
    }

  private:
    hypha::Task<std_srvs::Trigger::Response> runTakeoff() {
        auto a = co_await hypha::call(this->switchController, {.value = "MpcController"});
        if (!succeeded(a)) co_return co_await this->disarm("could not activate the controller", a);
        auto b = co_await hypha::call(this->switchTracker, {.value = "LandoffTracker"});
        if (!succeeded(b)) co_return co_await this->disarm("could not activate the tracker", b);
        co_await hypha::sleepFor(hypha::Duration::fromMillis(300));  // the motors ramp up
        auto c = co_await hypha::call(this->trackerTakeoff, {.goal = this->takeoffHeight_});
        if (!succeeded(c)) {
            auto e = co_await hypha::call(this->eland, {});
            co_return {.success = false,
                       .message = "takeoff was not successful (" + c.description() + "); eland: "
                                  + e.description()};
        }
        co_return {.success = true, .message = "taking off"};
    }

    /// Turn the output off, then disarm, and fail the takeoff with the reason.
    template <typename Srv>
    hypha::Task<std_srvs::Trigger::Response> disarm(std::string what, hypha::CallResult<Srv> why) {
        co_await hypha::call(this->toggleOutput, {.data = false});
        co_await hypha::call(this->arming, {.data = false});
        co_return {.success = false, .message = what + " (" + why.description() + ")"};
    }

    template <typename Srv>
    static bool succeeded(const hypha::CallResult<Srv>& r) { return r.ok() && r.response().success; }

    hypha::Sequence<std_srvs::Trigger> takeoffSeq_;
    double                             takeoffHeight_{1.5};
};
```

- `co_await hypha::call(port, request)` stages the call as `port.call()` does and resumes with its
  `CallResult` in the first step that reads the outcome (answered, refused, no server, not sent, server
  lost, timeout). A `Busy` or `TooLarge` call resumes at once as `NotSent` with that status.
- `co_await hypha::sleepFor(d)` resumes at the first `advance()` at least `d` of step time later;
  `co_await hypha::until(pred)` once `pred()` holds, checked when reached and at each `advance()`. A Task
  may `co_await` another Task (`disarm()` above).
- `start(request.defer(), task)` begins the Task at the next `advance(time)`, which runs it until it
  waits on something not ready. Its `co_return` answers the request, which leaves after the step.
  `hypha::Sequence<>` runs a Task that answers nothing, such as work after the answer. `running()`,
  `waitingFor()` (`the outcome of a call to 'switch_tracker'`, `the end of a sleep`, `a condition`) and
  `lastAnswer()` show where it is.
- A Task or an `advance()` that throws ends the sequence, refuses the request with the reason and
  rethrows: the step fails, and its client reads `ServerLost`. Destroying a running sequence refuses its
  request.
- A step that does not read an outcome drops it, so call `advance()` in every step while the sequence
  runs; otherwise the next `advance()` throws `std::logic_error` naming the port. Read no other outcome
  of a port the sequence waits on, and keep no reference to step-local data or an input's value across
  a `co_await`.
- The sequence follows the step's inputs and time alone, so a replay repeats it. One frame is
  allocated per Task called; `advance()` allocates nothing.

`advance()` takes the step's time, not `hypha::now()`, so a sleep counts in step time under a
`testing::StepHarness` too. `crates/hypha-cxx/test/test_sequence.cpp` tests this takeoff with every
failure branch, and `test_cycle_doc_examples.cpp` compiles the example.
