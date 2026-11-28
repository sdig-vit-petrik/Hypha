# C ABI specification: calls, nodes and services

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
| 6 | `Backend` | The transport failed for a reason of its own: a send that fails inside the transport, or an internal loan failure. Each cause has its own backend code in `crates/hypha_iceoryx2/src/lib.rs`. |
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
| 17 | `QosMismatch` | iceoryx2 refused to open the service for this endpoint: its payload or header type or its overflow behaviour does not fit the existing service, its declared `HyphaQos` policy (name, `max_publishers`, `max_subscribers` or `max_depth`) differs from the service's stamp, or its `hypha.qos` attribute is missing or names no policy of this build (another hypha build or a stale segment made it). An endpoint that declares no policy adopts the service's policy and is never refused for it. |
| 18 | `Timeout` | A wait did not finish within its caller-supplied timeout. |
| 19 | — | Retired (`ServerUnavailable`, unused since application RPC was removed). No function returns it. |
| 20 | `InvalidState` | The call is not valid in the current state: a configuration call during a run, a nested run, a cycle call after its commit, an emission reservation left open. |
| 21 | — | Retired (`Stale`; the verdict `HYPHA_CYCLE_VERDICT_STALE` names a stale input). No function returns it. |
| 22 | `ClockRewound` | Simulated time went back under a timer or cycle of a `WaitSet`, or a node on simulated time read a `/clock` lower than its last one: a backward seek. Nothing rewinds in place; `runNode` exits 75 and `hypha launch` restarts the process. |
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
| `InvalidState` | An attachment conflict, a topology change during a run, a destroy during a run. An emission reservation left open or committed with none open. |
| `ResourceLimit` | A fixed resource limit, an allocation failure for an emission, or a publisher whose loan count is below an output's messages per step at bind. |
| `TooLarge` | An emission above the maximum payload of its publisher. |
| `InvalidFrame` | A TF input could not decode a transform (an input port's undecodable sample is reported with `hypha_cycle_image_reject_sample` instead and fails nothing; a plain node's transform buffer counts and logs one and fails nothing). |
| `Panic` | A foreign callback threw. |

## Rules that apply to every call

- Pointers may be null. Each function checks and returns
  `InvalidArgument`, or does nothing when it returns no status; it does not
  dereference blindly. Only `Ok` means an output parameter was filled.
- Strings are pointer plus length, UTF-8, not NUL-terminated, and borrowed for
  the duration of the call only. A null pointer or text that is not UTF-8 is
  `InvalidArgument`. The header names the few calls that take NUL-terminated text,
  and the null pointers that mean "none".
- Text and byte outputs use one size-query protocol. `out_len` receives the
  length. A `capacity` that is too small returns `TooLarge` and writes no byte, so the
  caller retries with `out_len` bytes; `out` may be null only with `capacity` 0. The
  output carries no terminating NUL. The caller owns the buffer.
- Handles are opaque and owned by the caller. Every `_create`/`hypha_publish_with_qos`
  /`hypha_subscribe_typed` has exactly one matching `_destroy`. Destroying twice, or
  using a handle afterwards, is a caller fault the library cannot detect. The node's
  `WaitSet` and a cycle are borrowed handles that their owner destroys.
- A loan must be released. `hypha_publisher_loan_frame` hands
  out a buffer that is returned by either `hypha_loan_send` or
  `hypha_loan_drop`. Losing the pointer holds a transport buffer until the
  publisher is destroyed. `hypha_loan_shrink` shortens an unsent loan to its first bytes
  (never longer): the slot keeps its size, the frame's `payload_len` says the shorter
  length, and subscribers see only those bytes.
  `hypha_publisher_reserve_frame` lends as `hypha_publisher_loan_frame` does, but a refusal
  takes no sequence number: it is for a caller that holds the loan to fill it and may ask
  again, and subscribers count no lost frame.
- A kept delivery must be released. In a subscription callback,
  `hypha_delivery_retain(delivery, &sample)` keeps the delivered sample past the call,
  without a copy: `delivery->payload` stays valid until `hypha_received_sample_release`,
  which any thread may call. A subscriber's callbacks keep at most its loan budget of
  samples (`loan_budget`, 1 for a `WaitSet` subscriber: one slot stays free for the next
  delivery); past it `BorrowLimit`, counted in `loan_refused`, and the sample is released
  at the return as usual. `HyphaDelivery::holder` is null for a delivery that cannot be
  kept; a second keep of one sample is `InvalidState`.
- A cycle loan lives one step. `hypha_cycle_emission_lend` lends a slot of an output
  for a message the step fills in place, named by a token; `hypha_cycle_emission_send`
  stages it with its first `len` bytes, in the order of the step's sends and commits, and
  `hypha_cycle_emission_return` gives it back unsent. A step may hold several beside a
  reserve; the end of the step returns those it still holds. It counts against the
  output's per-step count from the lend, and a refused lend (`PoolExhausted`, `LoanLimit`)
  counts nothing and latches nothing.
- A cycle input reads a large message in place. On host time, outside a replay, a
  source keeps a message of 64 KiB or more in the subscriber's slot: the step's
  `HyphaCycleSampleView::payload` points there. A slot goes back once every queued binding
  took its sample and no `Latest` binding holds it as the newest; to receive while all of
  the subscriber's borrowed slots are held, the oldest is copied out (logged, counted).
  Under simulated time, in a replay, and for a smaller message, the source copies.
- A callback context moves only on success. A successful attach or cycle
  creation takes the `context` and its `release`, and calls `release` exactly once,
  after no callback can run again. A refused call leaves the context to the caller.
- Counters wrap: every counter the ABI reports, in the metrics, a run report, a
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
  simulated time; `0`, `false` or unset is host time, and any other value fails node
  creation. `follow` is refused with a line that names `HYPHA_REPLAY_LOCKSTEP=0`.
  `HYPHA_REPLAY_LOCKSTEP=0` (or `false`) turns the replay lockstep off for the whole
  launch: a node on simulated time reports no progress on `/clock_progress`, so no
  player or node waits for it, it waits for no other node's report, and its plain
  callbacks run as their samples arrive while its timers follow `/clock`; `hypha play`
  waits for no node (replay-flow-control.md §4.6). `1`, `true` or unset keep the
  lockstep, and any other value fails node creation, also on host time. The first node of a
  process that starts on simulated time writes one `WARN` line, target `hypha`, after
  its `[log]` table is applied:
  `simulated time is on (HYPHA_USE_SIM_TIME): this node follows /clock`. The first
  sim node starts the clock (at a placeholder zero until `/clock` arrives), a later sim
  node keeps its reading, and destroying a node never turns simulated time off.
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
  prefix (`hypha/srv/` for request-response services, `hypha/hk/` for housekeeping), and
  a topic's bus name only drops the leading `/`: a topic `/hypha/srv/x` would otherwise
  be the server lock of service `/x`.
- Restart when time goes back. A timer or cycle of a `WaitSet` that sees simulated
  time go back, and a `WaitSet` of a node on simulated time (lockstep or follow, not a CLI
  tool) that reads a `/clock` lower than the node's last one, end the run with `ClockRewound`; the process exits 75 (C++ `runNode`)
  and its supervisor starts it again, `hypha launch` with `HYPHA_REJOIN_AFTER_NANOS`
  set. In the new process the first node created on simulated time waits for a `/clock`
  sample sent after that time, for at most 30 s (`Timeout`), and fails with
  `InvalidState` when the process is asked to stop first.
  [replay-flow-control.md](../replay-flow-control.md) section 4.4 gives the protocol.

## Transform buffer of a plain node

A node without a cycle looks transforms up through a `HyphaTransformBuffer`
(`hypha_transform_buffer_create`, `_lookup`, `_destroy`). The buffer, its lookup
semantics and its `HYPHA_TF_*` results are those of a cycle's TF input
([execution-model.md](../execution-model.md), section 6.7); only the ingestion differs.

- Create: `hypha_transform_buffer_create(node, tf, tf_len, tf_static,
  tf_static_len, qos, cache_nanos, out)` subscribes both topics as `tf2_msgs/TFMessage`
  with the policy `qos` (the C++ SDK passes `QosOf<tf2_msgs::TFMessage>`), at the
  deepest queue it allows and without a no-publisher warning, and attaches both to the
  node's default `WaitSet`. `InvalidArgument`: a null pointer, an empty topic, the same
  topic twice, `cache_nanos` 0. `QosMismatch`: a topic of another policy.
  `InvalidState`: the default `WaitSet` runs. A refused create writes null and leaves
  nothing attached and nothing subscribed.
- Ingestion: the run of the default `WaitSet` ingests each received message on its
  thread, whatever the clock: no step, no cut. A latched `/tf_static` sample published
  before the create arrives once the node runs. A message that does not decode, or a
  transform the buffer refuses, is counted and logged at most once a second; a loss on
  either topic is the subscriber's missing-sequence count. Neither fails the run.
- Lookup: `hypha_transform_buffer_lookup` takes the arguments of
  `hypha_cycle_image_lookup_transform` after the handle. Any thread may call it at any
  time, concurrently with the run and with other lookups: one lock guards the buffer
  for one message's ingestion or one lookup, and no lookup waits on the transport.
- A buffer with no node (#248). `hypha_transform_buffer_create_fed(cache_nanos,
  out)` makes a buffer that subscribes nothing; `hypha_transform_buffer_feed(buffer,
  payload, payload_len, is_static)` ingests one encoded `tf2_msgs/TFMessage` into it as a
  cycle's TF input ingests a captured sample: a refused transform is counted and logged,
  a payload that does not decode is `InvalidFrame` and inserts nothing. A subscribed
  buffer refuses a feed with `InvalidState`. Lookup and destroy are those of any buffer;
  the destroy only frees the handle. `testing::StepHarness` feeds a `Transforms` port
  through it.
- Destroy: `hypha_transform_buffer_destroy` detaches both registrations, which
  releases both subscribers; null does nothing. Create and destroy follow the attach
  rules: on the configuring thread, not during a run from another thread
  (`InvalidState`, the handle stays live); a destroy from a callback of the run defers
  the detach to the end of the run. A destroy after `hypha_node_destroy` only frees the
  handle, which names its node weakly.
- Refusals and the sender's check (#123). Every refused transform counts in the
  node metric `tf.refused` and keeps its frame's refusal until a transform of that frame
  is kept again; a lookup that would answer `HYPHA_TF_UNKNOWN_FRAME`,
  `HYPHA_TF_NOT_CONNECTED` or `HYPHA_TF_AFTER_BUFFER` answers `HYPHA_TF_REFUSED` while a
  frame on its chain holds one. `hypha_transform_check(parent, parent_len, child,
  child_len, transform, is_static)` applies the same check to one `HyphaSentTransform`
  before a send, needs no node, and records the reason for `hypha_last_error` on a
  refusal (`InvalidArgument`); the C++ broadcasters call it.

## Services

A service is a request and its answer between nodes, typed by a `.srv`
([design/native-services.md](../design/native-services.md)). The C ABI is coarse on
purpose: sixteen functions, ten for plain nodes and six for the ports of a cycle, and
every rule of a call decided below them, once.

| Function | What it does |
|---|---|
| `hypha_service_server_create(node, desc, serve, context, release, out)` | Creates the server of `desc` and attaches it to the node's default `WaitSet`; the run calls `serve` for each request |
| `hypha_service_server_destroy(server)` | Ends every request the server holds (their clients read `ServerLost`) and detaches it |
| `hypha_request_answer(request, kind, bytes, len)` | Replies (`HYPHA_ANSWER_REPLY`, the encoded response) or refuses (`HYPHA_ANSWER_REFUSE`, the reason) |
| `hypha_request_defer(request, out)` | Takes the handler's request over, to answer later from any thread |
| `hypha_request_destroy(request)` | Releases a deferred request; one still unanswered is refused |
| `hypha_service_client_create(node, desc, out)` | Creates a client: attached to the default `WaitSet`, or blocking (`desc.blocking`) |
| `hypha_service_client_destroy(client)` | Detaches it; the outcomes of its calls in flight are dropped uncalled |
| `hypha_client_call(client, request, len, done, context, release, status)` | Calls; `done` gets the one outcome, later on the run's thread or, for a blocking client, before the call returns |
| `hypha_client_status(client, out)` | Whether a live server exists now, and the calls pending |
| `hypha_client_wait_for_server(client, timeout_nanos, ready)` | Waits for a server; a blocking client only |
| `hypha_cycle_bind_server(cycle, desc, out_index)` | Gives an uncommitted cycle a server, a `Requests` port; the cycle owns it |
| `hypha_cycle_bind_client(cycle, desc, out_index)` | Gives an uncommitted cycle a client, a `Calls` port; the cycle owns it |
| `hypha_cycle_requests(emission, server, each, context)` | In a step: calls `each` with each request the step reads |
| `hypha_cycle_next_result(emission, client, done, context, found)` | In a step: calls `done` with the next outcome the step holds |
| `hypha_cycle_call(emission, client, request, len, status)` | In a step: stages a call, sent after the step |
| `hypha_cycle_unread_results(emission, client, out)` | In a step: the outcomes successful steps did not read and dropped |
| `hypha_step_services_create(config, cycle_name, len, out)` | Makes the services of a cycle under a step test: no node, no bus; `config` (null for none) holds the ports' tables |
| `hypha_step_services_destroy(services)` | Ends every request they hold; null does nothing |
| `hypha_step_services_bind(services, desc, client, out_index)` | Binds a server (`client` 0) or a client (1), as `hypha_cycle_bind_server`/`_client` do |
| `hypha_step_services_deliver(services, server, request, len, client_node, len, sent_nanos, stamped, out_id)` | Delivers a test's request, sent at `sent_nanos` or (`stamped` 0) just before the next step |
| `hypha_step_services_feed(services, client, outcome, bytes, len, sent_nanos, stamped)` | Ends the oldest call in flight with an outcome (`bytes`: the response, else the reason) |
| `hypha_step_services_step(services, now_nanos, step, context)` | Runs one step at `now_nanos`: `step` gets the emission the four step functions above take, and returns 1 when it succeeded |
| `hypha_step_services_request(services, server, id, done, context)` | What became of a delivered request: `HYPHA_STEP_REQUEST_QUEUED`, `_DEFERRED`, `_REPLIED`, `_REFUSED`, `_FAILED`, with its bytes and stamp |
| `hypha_step_services_calls(services, client, each, context)` | The calls the client sent after the last step, in call order |

- Declaration: `HyphaServiceDesc` names a port (`literal` 0: the `service` key of
  `[ports.servers.<port>]` or `[ports.clients.<port>]`) or the service (`literal` 1:
  absolute, relative or `~/`), the `.srv` type and MD5, a `HyphaServicePolicy`
  (`name_len` 0 and every field 0 for `defaultService`), a client's timeout
  (`timeout_nanos`, 0 for the policy's; the table's `timeout_ms` wins), for a client,
  `blocking`, and, for a server, the definitions of the `.srv`'s two halves
  (`request_definition`, `response_definition` with their lengths; null with length 0
  for none; a half of no fields is an empty text, and two empty texts register only under the MD5 of the empty service, `d41d8cd98f00b204e9800998ecf8427e`). A server registers those definitions in the schema store while it stands,
  so a tool encodes a request of a type it was not built with; a server without them
  serves. A client's definitions are unused. Its texts are borrowed for the call. A port without a table is
  `InvalidArgument`, and `hypha_last_error` gives the stanza to add; an invalid name is
  `InvalidTopic`; a name a live node serves is `ResourceLimit` and the reason names the
  holder and its type; another policy on the stream is `QosMismatch`; a create during a
  run is `InvalidState`. A create writes null to `out` first.
- Contexts: `context` and `release` pass to the library at the call, and `release`
  runs exactly once: when the server is destroyed, after `done` ran, or at once when the
  call is refused or no outcome follows (`Busy`, `TooLarge`, a destroyed client).
- Requests: `serve` receives a `HyphaRequestView`, borrowed for the call: the
  request handle, the payload and the client's node name. The handler answers the
  request, defers it, or leaves it: a request left open when `serve` returns is refused
  (`the server's handler did not answer the request`), counted and logged once per
  server. A failing `HyphaCallbackResult` answers an open request as failed (the client
  reads `ServerLost`) and fails the run as any callback's failure does. A request is
  answered once; a second answer, or a defer of an answered one, is `InvalidState`. A
  deferred request may be answered and destroyed on any thread; once its server or its
  client is gone, its answer is `Disconnected`. A response above the bound is `TooLarge`,
  and the client reads `Refused` with the sizes.
- Calls: `hypha_client_call` writes `HYPHA_CALL_SENT`, `HYPHA_CALL_BUSY` (the
  client's limit of calls in flight, calls the server still holds after they timed out
  included) or `HYPHA_CALL_TOO_LARGE` to `status`. After `SENT`, `done` runs exactly once
  with a `HyphaCallResult`, borrowed for the call: the outcome (`HYPHA_CALL_ANSWERED`,
  `_REFUSED`, `_NO_SERVER`, `_NOT_SENT`, `_SERVER_LOST`, `_TIMEOUT`), `may_have_run`,
  `safe_to_retry`, the response of an answered call, a description of one line, and the
  framework times of the call and of its outcome. A call made while the stream has no
  server is held in one of the client's slots and sent when a server appears (the graph
  event wakes the run); it ends `NO_SERVER` at its deadline. A call still connected at its
  deadline probes the server's node, at most once a second per service: a dead node ends
  it `SERVER_LOST`, a live one `TIMEOUT`. Deadlines are on the scheduling clock: simulated
  time when the process is on it, else the host monotonic clock.
- Blocking clients (FSR-43): a blocking client's `hypha_client_call` waits on the
  calling thread, on the client's own response event, and calls `done` before it
  returns; `hypha_client_wait_for_server` polls the stream for a live server. Both are
  `InvalidState` on a thread that runs a `WaitSet` dispatch, with a reason that names
  what to use instead, and `hypha_client_wait_for_server` is `InvalidState` for a client
  of a `WaitSet`. A blocking client makes one call at a time; concurrent calls queue.
- Ports of a cycle. A cycle's server and clients are created at bind, with the
  declaration rules above (`desc.blocking` 0), and attached to nothing: the cycle's steps
  drive them. A server's table may set `per_step` (default 8, at most its slots); a
  client's `outstanding` defaults to 1. In a step, `hypha_cycle_requests` gives the step
  its requests on its first call (on simulated time those stamped before the step's time,
  ordered by stamp, client node name, client port name and sequence; at most `per_step`)
  and the same ones on a later call; a step that never calls it reads none, and they stay
  queued. Each `view->request` is valid for the step and answered or deferred as a
  handler's; the answer leaves after the step, stamped with its time, and so does the
  answer to a deferred request given during a cycle step on the run's thread. After the
  step a request it read and left open is refused (`the server's step read the request
  and did not answer it`). A step that sends nothing (it failed, stopped, or continued
  with a status) answers every request it read, and every deferred request it answered,
  as failed (`server step failed`: the client reads `ServerLost`). `hypha_cycle_call`
  writes `SENT`, `BUSY` (the calls in flight with those staged in this step at the limit)
  or `TOO_LARGE`; a staged call leaves after the step, stamped with its time, and a step
  that sends nothing ends it `NOT_SENT`, held for the next step. `hypha_cycle_next_result`
  gives the outcomes a step holds, in call order, writing `found` 0 after the last: those
  that came before the step (on simulated time, stamped before its time) and the calls
  whose deadline is at or before the step's time; an outcome a successful step does not
  take is dropped after it and counted (`hypha_cycle_unread_results`), and one a step that
  sends nothing did not take goes to the next step. The cut binds the requests and answers
  of peers that report progress only; those of a tool or a plain node are read at the first
  step after they came. Deadlines are counted from the step that staged the call, on its
  scheduling clock. The three take the step's emission handle; a null one is
  `InvalidArgument`.
- A step test's services. `hypha_step_services_*` hold the servers and clients of a
  cycle that was not started, with the test as their peer (`testing::StepHarness`). The
  step's emission comes from `hypha_step_services_step`, and the step reads, answers and
  calls through the functions above, by the same rules, as a step on simulated time: the
  test is a peer that reports progress, so a step at T reads the requests and outcomes
  stamped before T. The tables are read by the start's reader and refused alike; a port
  without one keeps the defaults. A fed outcome ends the oldest call in flight
  (`InvalidState` when none is); a call left open past its deadline ends `TIMEOUT` and
  frees its slot. Texts and bytes are borrowed for the call; the views a callback gets
  are borrowed for the callback.
