# C ABI specification: calls and nodes

Part of [C ABI specification](../interface-specification.md).

## Return convention

Every call that can fail returns `HyphaStatus`:

| Value | Name | Meaning |
|---|---|---|
| 0 | `Ok` | The call succeeded. |
| 1 | `InvalidArgument` | A pointer was null, or a length made no sense. |
| 2 | `InvalidTopic` | The topic name was empty or refused, a name under the reserved `/hypha/` included (below). |
| 3 | `PoolExhausted` | No buffer was free. A send or `hypha_publisher_loan_frame` drops this message, and subscribers count it lost; `hypha_publisher_reserve_frame` takes no sequence, and its caller may ask again. |
| 4 | `TooLarge` | The requested buffer is larger than the transport carries. |
| 5 | `Disconnected` | The endpoint is closed. |
| 6 | `Backend` | The transport failed for a reason of its own: a send that fails inside the transport, or an internal loan failure. Each cause has its own backend code in the table of `crates/hypha_shm/src/lib.rs`. |
| 7 | `Panic` | A foreign callback threw, or returned this status. What the callback did before it threw stays done. A Rust fault inside the library never returns this status: it aborts the process. |
| 8 | `BorrowLimit` | The subscriber already holds its effective maximum. No sample was consumed. |
| 9 | `InvalidFrame` | The received bytes are not an hypha frame. Accessor outputs are unchanged. |
| 10 | `InvalidOperation` | A subscriber was used in a second delivery style: owning receive or `WaitSet` dispatch. No sample was consumed. |
| 11 | `NotAvailable` | The requested value exists in principle but the backend cannot supply it right now (e.g. an unresolved schema). |
| 12 | `InvalidSchema` | A schema record failed validation, or a lookup found a record that does not match the requested identity. |
| 13 | `ResourceLimit` | A fixed internal capacity (schema publishers, resolver subscribers, the command queue) is exhausted. |
| 14 | — | Retired. No function returns it. |
| 15 | `CorruptPayload` | The frame CRC-32C does not match the sample's header fields, payload and topic. |
| 16 | `SequenceGap` | The frame sequence was not newer than the last one from its publisher. |
| 17 | — | Retired (`QosMismatch`, unused since endpoint QoS policies were removed, #650). No function returns it. |
| 18 | `Timeout` | A wait did not finish within its caller-supplied timeout. |
| 19 | — | Retired (`ServerUnavailable`, unused since application RPC was removed). No function returns it. |
| 20 | `InvalidState` | The call is not valid in the current state: a configuration call during a run, a nested run, a cycle call after its commit, an emission reservation left open. |
| 21 | — | Retired (`Stale`; the verdict `HYPHA_CYCLE_VERDICT_STALE` names a stale input). No function returns it. |
| 22 | `ClockRewound` | Simulated time went back under a timer or cycle of a `WaitSet`, or a node on simulated time read a `/clock` lower than its last one: a backward seek. Nothing rewinds in place; `runNode` builds the node and the application again in the same process. |
| 23 | `ApplicationFailed` | The application asked for its run to fail (`hypha_waitset_request_failure`, C++ `failRun()`). The run report carries it with `HYPHA_RUN_REASON_RUNTIME_FAILED`. |
| 24 | `LoanLimit` | The publisher's callers already hold all its loans (its loan count, two by default); the pool may have room. Lost frame or not as for `PoolExhausted`. Send or drop a held loan, then ask again. |

`Panic` reports a foreign callback that threw; the C++ SDK catches the exception
at the boundary and the call is reported as having had no effect. A fault inside
the Rust library is not a status: a Rust panic aborts the process, so no call
continues after one.

The cycle calls (`hypha_cycle_*`, `hypha_input_source_*`) give these causes:

| Status | Cause |
|---|---|
| `InvalidArgument` | A malformed pointer, option or index. |
| `InvalidOperation` | A competing receive style on a managed source. |
| `InvalidState` | An attachment conflict, a topology change during a run. An emission reservation left open or committed with none open. |
| `ResourceLimit` | A fixed resource limit, an allocation failure for an emission, or a publisher whose loan count is below an output's messages per step at bind. |
| `TooLarge` | An emission above the maximum payload of its publisher. |
| `Panic` | A foreign callback threw. |

## Rules that apply to every call

- The header gates three groups of declarations: `HYPHA_FEATURE_REPLAY` (the clock driver; the
  simulated-time setters are bridge functions, see the cxx bridge in
  [interface-specification.md](../interface-specification.md)), `HYPHA_FEATURE_TESTING` (`hypha_step_cycle_*` and five functions of the test
  endpoints, below) and `HYPHA_FEATURE_GRAPH`
  (`hypha_graph_*`). It defines all three unless `HYPHA_VEHICLE` is defined. A program
  linked to the vehicle build of the library defines `HYPHA_VEHICLE`; the CMake targets do
  it for a build with the option `HYPHA_VEHICLE`.
- Pointers may be null. Each function checks and returns
  `InvalidArgument`, or does nothing when it returns no status; it does not
  dereference blindly. Only `Ok` means an output parameter was filled.
- An input verdict is one code in every call and message: `HYPHA_CYCLE_VERDICT_USABLE` (0),
  `HYPHA_CYCLE_VERDICT_NEVER_ARRIVED` (1) and `HYPHA_CYCLE_VERDICT_STALE` (2), the values of
  `hypha_msgs/RequiredInput`. Stagnation is not a verdict: it is the `stagnant` flag of `HyphaInputCapture`, beside the
  `late` flag (no sample within the silence limit, an input that never arrived and has passed
  its limit included).
  The C++ SDK refuses a code it does not know with `InvalidState`.
- Strings are pointer plus length, UTF-8, not NUL-terminated, and borrowed for
  the duration of the call only. A null pointer or text that is not UTF-8 is
  `InvalidArgument`. The header names the few calls that take NUL-terminated text,
  and the null pointers that mean "none".
- Text and byte outputs use one size-query protocol. `out_len` receives the
  length. A `capacity` that is too small returns `TooLarge` and writes no byte, so the
  caller retries with `out_len` bytes; `out` may be null only with `capacity` 0. The
  output carries no terminating NUL. The caller owns the buffer.
- Handles are opaque and owned by the caller. Every `_create`/`hypha_publish`
  /`hypha_subscribe_typed` has exactly one matching `_destroy`. Destroying twice, or
  using a handle afterwards, is a caller fault the library cannot detect. The node's
  `WaitSet` and a cycle are borrowed handles that their owner destroys.
- Endpoint options. `hypha_publish` takes `HyphaPublisherOptions { size, latch,
  loaned_samples, max_payload, initial_payload }`. `hypha_subscribe_typed` takes
  `HyphaSubscriberOptions { size, depth, no_publisher_warning_after_nanos }`. `size` must equal
  the library's `sizeof` of the struct, or the call is `InvalidArgument`. A topic's service is
  not configured: every stream admits 64 publishers and 64 subscribers, and a 65th is
  `ResourceLimit`. A `depth` of 0 is the default 32; one above 256 is `InvalidArgument`
  ([runtime.md](runtime.md#service-limits-and-wildcards)).
- A loan must be released. `hypha_publisher_loan_frame` hands
  out a buffer that is returned by either `hypha_loan_send` or
  `hypha_loan_drop`. Losing the pointer holds a transport buffer until the
  publisher is destroyed. `hypha_loan_shrink` (`HYPHA_FEATURE_TESTING`) shortens an unsent loan to its first bytes
  (never longer): the slot keeps its size, the frame's `payload_len` says the shorter
  length, and subscribers see only those bytes.
  `hypha_publisher_reserve_frame` (`HYPHA_FEATURE_TESTING`) lends as `hypha_publisher_loan_frame` does, but a refusal
  takes no sequence number: it is for a caller that holds the loan to fill it and may ask
  again, and subscribers count no lost frame.
- A delivery lives for its call. In a subscription callback `delivery->payload` is valid
  until the callback returns; the sample is then released. A callback that needs the bytes
  later copies them.
- A cycle step is a work item: `hypha_waitset_next` hands it out as `HYPHA_WORK_STEP` with
  its `cycle` id, its `step_time` and a `token`. The image and emission calls take the token
  as `step`, until the step is done; a token that is done, or held by another thread, is
  `InvalidState`, and one never handed out is `InvalidArgument`. `hypha_waitset_done` ends
  the step: `HYPHA_STATUS_OK` sends what it staged, and any other status returns the loans
  unsent and fails the run with it. The caller owns the `HyphaCycle` handle that
  `hypha_cycle_create` writes, with the cycle's id, and frees it with `hypha_cycle_destroy`,
  also after the node's destruction. A destroy returns `void`, accepts null and never fails:
  it frees the handle, and the cycle leaves its `WaitSet` at once, or, while another thread
  uses the `WaitSet` or the caller works on a step of the cycle, at the next safe point of the
  thread that holds the `WaitSet`. `hypha_input_source_destroy` and
  `hypha_step_cycle_destroy` follow the same shape.
- A cycle loan lives one step. `hypha_cycle_emission_lend` lends a slot of an output
  for a message the step fills in place, named by a token; `hypha_cycle_emission_send`
  stages it with its first `len` bytes, in the order of the step's sends and commits, and
  `hypha_cycle_emission_return` gives it back unsent. A step may hold several beside a
  reserve; the end of the step returns those it still holds. It counts against the
  output's per-step count from the lend, and a refused lend (`PoolExhausted`, `LoanLimit`)
  counts nothing and latches nothing.
- `hypha_cycle_emission_set_deadline(step, at_nanos, armed)` asks, from inside the step of a
  triggered cycle, for a step with no sample at framework time `at_nanos`; `armed` zero drops
  the request. `HyphaCycleTime.at_deadline` is nonzero in that step. A rate cycle's step gets
  `InvalidState`; nothing is latched.
- `hypha_cycle_add_bell(cycle, silence_ms, out)` adds a bell to an uncommitted cycle of period 0
  and writes its `HyphaBell` handle, null first. The caller owns the handle and frees it with
  `hypha_bell_destroy`, which returns `void` and takes null; the cycle's own destroy closes the
  bell. `hypha_bell_ring(bell)` is safe from any thread, claims no `WaitSet` and never blocks;
  after the cycle or node is gone it returns `Disconnected`. `HyphaCycleTime.at_bell` is nonzero
  in a step that a ring runs. `silence_ms` is 0 or 1 to 3600000.
- A cycle input reads a large message in place. On host time, outside a replay, a
  source keeps a message of 64 KiB or more in the subscriber's slot: the step's
  `HyphaCycleSampleView::payload` points there. A slot goes back once every queued binding
  took its sample and no `Latest` binding holds it as the newest; to receive while all of
  the subscriber's borrowed slots are held, the oldest is copied out (logged, counted).
  Under simulated time, in a replay, and for a smaller message, the source copies.
- A callback context moves only on success. A successful attach or cycle
  creation takes the `context` and its `release`, and calls `release` exactly once,
  after no callback can run again. A refused call leaves the context to the caller.
- Counters wrap: every counter the ABI reports, in a subscriber's counters, a run report, a
  cycle's health and a timer's missed count, is 64 bits wide and wraps to zero after
  its maximum value. It never stops at the maximum and never makes a call fail. A
  reader computes the difference of two readings modulo 2^64. Every `_nanos` field is
  a signed or unsigned 64-bit count of nanoseconds, and every `uint8_t` flag is zero
  or nonzero.
- Defaults come from the header. An SDK passes the `HYPHA_DEFAULT_*` constants
  instead of keeping values of its own.
- There are no event channels and no application RPC. A wake-up or a request is
  a small message on a topic; a reply is a message on a second topic that carries the
  request's identifier.

## Process and node

The library creates no thread. Nothing is delivered and no timer fires until the
application runs a `WaitSet` on a thread it owns. The `WaitSet` of a node is the one
execution mechanism; its limits and dispatch order are in
[execution-model.md](../execution-model.md), sections 3 and 5.

Simulated time, the logging configuration and the stop request belong to the
process, not to one node:

- Simulated time: the environment variable `HYPHA_USE_SIM_TIME` alone puts a node
  on simulated time; the parameter file has no switch for it. `1` or `true` is
  simulated time; `0`, `false` or unset is host time, in any letter case, and any other
  value fails node creation.
  `HYPHA_OPEN_LOOP` takes the same values and is off when unset. Off is the replay
  lockstep. On, for the whole launch, is the open loop: a node on simulated time reports no progress on `/clock_progress`, so no
  player or node waits for it, it waits for no other node's report, and its plain
  callbacks run as their samples arrive while its timers follow `/clock`; `hypha play`
  waits for no node (replay-flow-control.md §4.6). Any other value fails node
  creation, also on host time. The first node of a
  process that starts on simulated time writes one `WARN` line, target `hypha`, after
  its `[log]` table is applied:
  `simulated time is on (HYPHA_USE_SIM_TIME): this node follows /clock`. The first
  sim node starts the clock (at a placeholder zero until `/clock` arrives), a later sim
  node keeps its reading, and destroying a node never turns simulated time off.
  A library built without `hypha_ffi`'s default-on `replay` feature (the vehicle build,
  `--no-default-features`) has no simulated time. There, `HYPHA_USE_SIM_TIME=1` fails
  node creation with `NotAvailable` before the node opens the bus, and `hypha_last_error`
  says why. The library does not export `hypha_cycle_set_clock_driver` or `hypha_cycle_expect_participant`,
  and the header does not declare them under `-DHYPHA_VEHICLE`. Its bridge has no
  `clock_{enable,disable,set,advance}_sim_time`.
- Stop signals. SIGINT and SIGTERM ask every node of the process to stop
  (`hypha_node_ok`). The first `hypha_node_create` of a process installs the handler
  for both signals (`crates/hypha_sys/src/signal.rs`), so every SDK and tool on
  the library shares one handler. It does one atomic store and nothing else, so it is
  async-signal-safe. A handler the process installed before still runs after hypha's,
  and without one a second signal ends the process with status 128 plus the signal
  number. A signal the process ignores stays ignored.
- Domain: the environment variable `HYPHA_DOMAIN` selects the domain once per
  process, before the first transport call. Every topic, service and node of the process
  lives in it, processes in another domain do not see them, and topic names do not
  change: two domains can each carry `/odom_speed`. The value is `[a-z][a-z0-9_]`, at
  most 32 characters. An invalid value, also one that is not UTF-8, refuses the first
  call that needs the transport and names the variable; it never falls back to no
  domain. `hypha clean --domain <prefix>` removes the domains named `<prefix>*` that
  no live node uses, `hypha clean` the domain of `HYPHA_DOMAIN`; `./clean-shm.sh` in
  the repository wipes every domain of the host.
- Topic names: a public topic name begins with `/`. `/hypha` and every name under
  `/hypha/` belong to the framework and are refused with `InvalidTopic`
  (`hypha_topic_validate_public_name` too), except `/hypha/intercept/`, where `hypha
  intercept` publishes its state. The transport keeps its own services under that
  prefix (`hypha/hk/` for housekeeping), and a topic's bus name only drops the leading
  `/`: a topic `/hypha/hk/x` would otherwise collide with them.
- Restart when time goes back. A timer or cycle of a `WaitSet` that sees simulated
  time go back, and a `WaitSet` of a node on simulated time (lockstep or follow, not a CLI
  tool) that reads a `/clock` lower than the node's last one, end the run with `ClockRewound`. The process then builds its node again; C++ `runNode`
  does, with a new application object, and the process does not exit. In the lockstep the
  next node the process creates on simulated time waits for a `/clock` sample sent after
  the one that went back, for at most 30 s (`Timeout`), and fails with `InvalidState` when
  the process is asked to stop first.
  [replay-flow-control.md](../replay-flow-control.md) section 4.4 gives the protocol.

- Exit classes. `hypha_lifecycle_end(phase, failure, status, what, what_len, out_exit,
  out_restart)` says how a process ends after `failure` (a `HyphaLifecycleFailure`) ended
  `phase` (a `HyphaLifecyclePhase`). `*out_exit` is one of `HYPHA_EXIT_CLEAN` (0),
  `HYPHA_EXIT_USAGE` (2), `HYPHA_EXIT_RUNTIME` (70) and `HYPHA_EXIT_CONFIGURATION` (78), and
  `*out_restart` is 1 when simulated time went back (`status` is `ClockRewound` and the failure
  is `RUN_ENDED`): the caller builds the node again, and `*out_exit` is then 70, for a caller
  that cannot. A configuration error ends with 78 in every phase but the run, and any other
  error with 78 only while the configuration loads or is checked. `what` is the text of an
  error that escaped a phase (`CONFIG_ERROR`, `EXCEPTION`): the call logs it as
  `node failed in <phase>: <what>` at level error, module `hypha`. An unknown phase, failure
  or status, or a null output, is `InvalidArgument`. C++ `runNode` and the Rust
  `hypha_sdk::lifecycle` use it, so one failure gives one exit code in both.

- Unread-key check. `hypha_config_check_unread(config)` is `Ok` when every key of `config` was
  read or ignored (`hypha_config_ignore`, a top-level `unused` list; `node.name` is never
  unread). Otherwise it is `InvalidArgument`, and `hypha_last_error` holds
  `unread parameter(s): a, b`, the unread keys sorted. The call records that reason and logs
  nothing; the caller ends start-up with it, as `runNode` does in the `CONFIGURATION_CHECK`
  phase (exit 78). A null `config` is `InvalidArgument`. Nothing is marked as read.

## Transforms

The C ABI has no TF symbol (#332). TF is application code on the public SDK (#550):
ordinary subscribers, queued cycle inputs and publishers of `tf2_msgs/TFMessage`
([cpp-api/tf.md](../cpp-api/tf.md), [execution-model.md](../execution-model.md) section 6.7).

## Functions of the test endpoints

Five functions serve only `hypha::testing::Bus` and the endpoints beside it, so the header declares
them only under `HYPHA_FEATURE_TESTING` (`abi.revision` 50): `hypha_waitset_attach_subscription`,
`hypha_publisher_reserve_frame`, `hypha_loan_shrink`, `hypha_subscriber_state` and
`hypha_subscriber_topic`. The default library exports them as before; the vehicle library does not.

The state report of every node, which `runNode` starts, still needs `hypha_publish`,
`hypha_publisher_loan_frame`, `hypha_loan_send`, `hypha_loan_drop`, `hypha_waitset_attach_timer` and
`hypha_waitset_detach`, so they stay in the vehicle ABI. Open follow-up: removing them needs the report to
move into Rust.

## Headless step cycle

The `hypha_step_cycle_*` functions drive a cycle that was not started
(`testing::StepHarness`). `hypha_ffi`'s default-on `testing` feature holds them. A
library built without it (`--no-default-features`) has none of them, and the header does not
declare them under `-DHYPHA_VEHICLE`. A headless cycle runs `hypha_cycle::CycleRuntime` on fed inputs and in-memory
outputs, with no node and no bus. `hypha_step_cycle_begin` opens a step and returns its token, which the
same image and emission calls take as a live cycle's, until `hypha_step_cycle_end`.

| Function | What it does |
|---|---|
| `hypha_step_cycle_create(config, triggered, out)` | Creates a headless cycle; `config` (null for none) holds the ports' tables |
| `hypha_step_cycle_destroy(cycle)` | Releases the headless cycle and all fed inputs and outputs; null does nothing; returns `void` |
| `hypha_step_cycle_bind_input(cycle, spec, out_index, out_enabled)` | Binds a fed input port; resolves `optionalTopic` from `config` by the start's rule |
| `hypha_step_cycle_bind_output(cycle, spec, out_index, out_enabled)` | Binds an in-memory output port with `perStep` bound; resolves `optionalTopic` from `config` |
| `hypha_step_cycle_input_silence(cycle, binding, out_silence_nanos)` | Resolves `silence_ms` from `config` in nanoseconds (0 for untimed) |
| `hypha_step_cycle_deliver_input(cycle, binding, payloads, count, sent_nanos, out_silence_nanos)` | Pushes encoded payloads sent at `sent_nanos`, judged on the next step by `silence_ms` |
| `hypha_step_cycle_set_input(cycle, binding, action, payloads, count, out_state)` | Applies `HYPHA_STEP_SET_USABLE`, `_STALE`, `_NEVER_ARRIVED`, `_STAGNANT` or `_NOT_STAGNANT` and writes the binding's `HyphaInputState` (when `out_state` is not null; its `size` is checked first) |
| `hypha_step_cycle_begin(cycle, now_nanos, out_step, out_at_deadline)` | Opens one headless step at `now_nanos` and writes its token and the `at_deadline` flag; one step is open at a time |
| `hypha_step_cycle_end(cycle, step, status)` | Ends the step. `Ok` keeps what the step sent on the enabled outputs; any other `status` sends nothing. Returns a latched emission error, else a `status` that is not `Ok`, and `InvalidArgument` for a `status` that is no status value (which also sends nothing) |
| `hypha_step_cycle_sent_count(cycle, output, out)` | Writes how many payloads `output` sent in the last step |
| `hypha_step_cycle_sent_message(cycle, output, index, out)` | Writes payload `index` of `output`, in send order, as a `HyphaStepPayload` that stays valid until the next `begin` or the destroy |
| `hypha_step_cycle_deadline(cycle, out_armed, out_nanos)` | Reads the armed triggered-cycle deadline set via `hypha_cycle_emission_set_deadline` |

hypha has no request/response call. An application sends the two halves of a `.srv`
(`Srv::Request`, `Srv::Response`) on a request topic and a reply topic (#552).
