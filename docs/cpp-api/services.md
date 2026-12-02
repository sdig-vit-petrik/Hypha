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

| `CallOutcome` | When | May have run | Safe to retry |
|---|---|---|---|
| `Answered` | the server replied; `ok()` and `response()` | yes | no |
| `Refused` | `refuse()`, a request left unanswered, a `Deferred` destroyed unanswered, a response above its bound | no | yes |
| `NoServer` | no live server of the stream until the timeout | no | yes |
| `NotSent` | nothing was sent: the transport refused the request, or the step that staged the call failed | no | yes |
| `ServerLost` | the server exited, crashed or was destroyed; its handler threw; its answer did not verify | yes | no |
| `Timeout` | no answer within the timeout | yes | no |

- `describe(result)` gives the outcome as one line: `refused: not armed`, `timeout after 1 s (policy
  defaultService)`.
- A client may call before its server exists: the call waits in one of its slots, is sent when a
  server appears, and ends `NoServer` at its deadline. `ready()` (ROS 1 `exists()`) says whether a
  live server exists now.
- Destroying the client drops its in-flight outcomes uncalled.
- The timeout is the policy's (1 s for `defaultService`). `timeout_ms` in the client's table
  overrides it:

```toml
[ports.clients.trigger]
service = "/localization/ekf/trigger_node"
timeout_ms = 2000
outstanding = 1                    # calls in flight, at most the policy's
```

### 8.3 Calling from a test or the shell

A client counts its timeout on the node's clock, simulated or not. A test or a tool calls with
`call(request, onResult)` and runs the node (`runFor()`) until `onResult` has run.

From the shell, `hypha service call <service> '<toml>'` (`'data = true'`) is the operator's `rosservice
call`. A server registers its `.srv` definitions when created, so the tool encodes the request, prints
the response, and exits with a code per outcome ([tools.md](../tools.md), `hypha service`).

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
  callback, it leaves at once.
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
