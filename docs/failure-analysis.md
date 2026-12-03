# Failure analysis

The failure modes of hypha as a software element, what hypha does about each, and
what the integrator must do about the rest. One author wrote it; nobody else has
reviewed it. Section 6 is what an integrator needs to use hypha in a safety function: the claim, the
certification scope with the memory isolation argument (§6.6) and the C functions a safety function may call (§6.7).

Readers: an integrator who writes the safety case of a system that uses hypha.

## 1. Method and limits

- Item: `libhypha_ffi`, the C ABI and the C++ SDK, on one Linux host. The tools,
  the ROS 1 bridge, simulated time and replay are outside the item; they appear below
  only as causes.
- Method: a failure mode and effects analysis by function. The failure modes of
  communication are the errors of IEC 61784-3; the others come from the guide words
  no action, wrong action, too early, too late, wrong value, applied to each function
  of the item.
- No severity. hypha has no hazard: the severity of "the receiver sees no data"
  depends on what the receiver controls. The analysis therefore classes each failure
  mode by what hypha does, and leaves severity and risk to the integrator's hazard
  analysis.
- Sources: each measure is taken from the specification documents and names its
  requirement and a test. A row marked *not analysed* is an open item of section 5.
- Systematic faults of hypha itself, of the compiler and of the dependencies are
  not failure modes of a function and are not analysed here. What hypha requires of
  its dependencies is in [dependency-assessment.md](dependency-assessment.md).

Classes:

| Class | Meaning |
|---|---|
| C | Contained: hypha detects it and the wrong data or state never reaches the application. Counted. |
| R | Reported: hypha detects it and reports it. The application or the system must react. |
| F | Fail-stop: the process ends. Other nodes see silence. |
| U | Undetected by hypha. An assumption of use (section 4) must cover it. |

## 2. Assumed system

1. One host, one Linux kernel, one monotonic clock.
2. Every process of a domain runs under one dedicated UID; no other process can open
   the domain's shared memory (a closed system).
3. A safety function has a safe state that is reached when its inputs go silent, and
   a watchdog outside the hypha processes.
4. The safety-related processes run with the scheduling setup the integrator chose.
   hypha creates no thread and sets no priority itself; `hypha launch` sets a unit's nice
   value, policy and CPU set only where its units file names them (#369).

## 3. Failure modes

### 3.1 Sending

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-01 | No free sample for a publish | Readers hold samples; the publisher outruns its pool | The call returns `PoolExhausted` at once and never blocks. In a cycle the run fails. | FSR-06; `hypha_ffi/publisher_payload_capacity`, `hypha_ffi/cycle_emission` | R | AoU-05 |
| FM-02 | Message larger than the topic's limit | Wrong sizing | The publish is refused. In a cycle the iteration fails and sends nothing. | FSR-06, NFR-12; `hypha_iceoryx2/payload_capacity` | R | AoU-05 |
| FM-03 | Memory of a topic grows | A publisher of a variable-size message without a payload limit | The segment grows in powers of two. Nothing compares it with the volume. Ends as FM-50. | NFR-05 holds for bounded topics only | U | AoU-06 |
| FM-04 | Wrong content is sent with a valid checksum | The application filled the loan wrongly, or a second thread of the publisher changed it before the send | The checksum is computed at the send over what the loan holds. | `architecture.md` §3.4 | U | AoU-10 |
| FM-05 | Part of the outputs of one step is sent | The transport fails between two sends of a cycle step | The run fails. The outputs already sent are not withdrawn. | `execution-model.md` §6.3 | R | AoU-11 |
| FM-06 | A step produces no valid output | The step throws, or an output fails validation | No output of that step is sent: every staged message is checked before the first send. The iteration fails. | FSR-38; `cxx:test_cycle_step_faults` | C | AoU-01 |

### 3.2 The channel

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-10 | Corruption | Memory fault, a stray write into shared memory | The CRC-32C over header and payload fails; the frame is refused and counted (`corrupt_payload`). A corruption passes with a probability of about 2^-32. | FSR-09, FSR-10; `hypha_core/frame_validation` | C | AoU-09 |
| FM-11 | Truncated or unknown frame | A peer of another version; a damaged header | Refused and counted (`invalid_frame`). | FSR-10; `hypha_core/frame_validation` | C | |
| FM-12 | Wrong message definition | Publisher and subscriber built from different definitions | Each definition is its own stream of the topic: no frame of another definition is delivered. The node's housekeeping, after the turns of its default `WaitSet` and never in a step, refreshes the topics it subscribes to after a graph event, and at least once a second the topics whose subscribed stream has no publisher port or has delivered no sample for the no-publisher delay (a topic whose streams deliver is read only after a graph event), and records the other definitions of the topic with a publisher whose process is alive: `topic.other_schemas` in the subscriber counters. `hypha top` names them by type and MD5 from its own listing of the bus. Until the first refresh, and in a node whose default `WaitSet` does not run, the fact reads "not checked" (`HYPHA_NOT_CHECKED`). A log line comes only while the subscriber's own stream has no publisher, after its no-publisher delay (5 s in C++), and at most once in 10 s: none while another publisher of the own stream is alive, none with a delay of 0, none before the first refresh after an own publisher crashed (a refresh judges its port dead). The verdict says what the data says: `NeverArrived` before a first frame, `Stale` after the silence limit, `Usable` on the last old value for an input without a limit. A refresh that cannot read a stream keeps the topic's last result. A frame that names another definition than its stream is refused and counted (`schema_mismatch`). | FSR-05; `cxx:test_typed_schema_identity`, `cxx:test_topic_overloading`, `hypha_ffi/other_schemas` | C | |
| FM-13 | Repetition | Transport fault | A sequence equal to the last accepted one of that publisher is refused and counted. | FSR-10; `hypha_wire/sequence_validator` | C | |
| FM-14 | Wrong order | Transport fault | A sequence older than the last accepted one is refused and counted. | FSR-10; `hypha_wire/sequence_validator` | C | |
| FM-15 | Loss | The reader's queue overflowed; a refused send | The next frame is accepted and the skipped sequence numbers are counted (`missingSequences()`). The lost data is not recovered. | FSR-10; `hypha_ffi/subscriber_missing_sequences` | R | AoU-04, AoU-07 |
| FM-16 | Delay | Load, scheduling | A cycle input older than its `silence_ms` is `Stale` and not usable; the age rejection is counted. A plain subscriber has no age limit. | FSR-10, FSR-11; `hypha_cycle/input_judgement` | R (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-17 | The sender is silent | The sender crashed, hangs or was never started | A cycle input turns `Stale` after `silence_ms`, or stays `NeverArrived`. A plain subscriber sees nothing. | FSR-11, FSR-39; `hypha_cycle/input_supervision` | R (cycle input), U (plain subscriber) | AoU-01, AoU-02 |
| FM-18 | Send time in the future | Corrupted time field | Refused and counted (`invalid_timestamp`). | FSR-10; `hypha_core/frame_validation` | C | |
| FM-19 | A relay sends, its source is dead | A driver, bridge or gateway repeats its last value | Not visible in the frame. With a life sign declared (`setAlive`, `stagnation_ms`) the input turns stagnant. | FSR-39; `cxx:test_input_supervision` | R when declared, else U | AoU-08 |
| FM-20a | Wrong address: a frame reaches a subscriber of another topic | Transport fault, damaged connection state | Refused and counted (`corrupt_payload`): the CRC starts from the code of the topic. Two topic names share a code with a probability of 2^-32. | FSR-10; `hypha_wire/frame`, `hypha_core/frame_validation` | C | |
| FM-20 | Insertion, masquerade | Another process of the domain publishes the same message type on the topic; a tool; a misconfigured topic name | Accepted. Nothing binds a frame to its sender. | `communication-integrity.md` §5 | U | AoU-12, AoU-13 |
| FM-21 | Change after the check | A write into the publisher's segment while the reader uses the sample (delivery is zero-copy) | Not detected. A cycle input copies the payload right after the check. | `architecture.md` §3.4 | U | AoU-12, AoU-10 |
| FM-22 | Loss or error before the first frame of a publisher | Start-up, restart of a publisher | The first frame of a publisher is accepted as it is. A restarted publisher is a new publisher with a new sequence. | `communication-integrity.md` §3 | U | AoU-14 |
| FM-23 | Damage to the transport's own shared state | A stray write into a connection segment, which every participant can write | *Not analysed.* The frame checks cover the data, not the queue and discovery structures of iceoryx2. | — | U | Open item O-1 |
| FM-24 | A sample's wake notification is lost or fails | `notify()` fails after the send; a transport fault | The sample is in the reader's queue, but nothing polls the queue: it is read at the next notification of its topic. A failed `notify()` is logged and counted (`transport.failed_notifications`); a notification lost silently is not. A cycle input reports the silent topic as `Stale` after its `silence_ms`. | FSR-13; `hypha_iceoryx2/waitset_wake_cadence`, `hypha_iceoryx2` (`notification` unit test) | R (cycle input, failed `notify()`), U (callback subscription, silent loss) | AoU-21 |

### 3.3 Receiving and execution

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-30 | A callback throws | Application defect | Caught at the C ABI and counted (`node.callback_failures`); the run continues. | NFR-09; `hypha_node/runtime` (`waitset_runs`), `cxx:test_callback_failure` | R | AoU-04 |
| FM-31 | A callback never returns | Application defect, a blocking call | Every callback, timer and cycle of that `WaitSet` stops, and so does the node's `~/state`. Nothing inside the process notices: hypha creates no thread. Other nodes see FM-17. | FSR-14; `execution-model.md` §6.3 | U in the process | AoU-01 |
| FM-32 | A callback is late | Another callback of the same `WaitSet` runs long; a burst on another topic | Dispatch is bounded per turn, so one busy topic cannot starve the rest; a slow callback is counted and logged. No deadline is guaranteed. | `hypha_core/dispatch_batch_turn`; `execution-model.md` §5, §6.2 | R | AoU-01, AoU-15 |
| FM-33 | A timer or cycle period is missed | Overload, scheduling | The miss is counted (`Timer::missedCount()`, `CycleTime::missed`). The period is not made up. | FSR-15; `hypha_core/timer_missed_count` | R | AoU-01, AoU-04 |
| FM-34 | More input than a step takes | A publisher faster than the cycle | The oldest pending samples are discarded and counted; the newest are examined. | NFR-05; `hypha_cycle/cycle_history`; the measurement `overload` counts every loss of slow readers on the bus (not yet evidence: no run on Linux) | R | AoU-07 |
| FM-35 | Internal fault of the library | A defect in hypha or a dependency | The process aborts. No status is returned; destructors and log flushes do not run. Other nodes see FM-17. | NFR-09; `architecture.md` §3.3 | F | AoU-01 |
| FM-36 | A stale or absent value is used as current | Application reads the value without the verdict | A read of a stale or absent cycle input reports "unavailable"; the last value is reachable only through `lastKnown()`. A plain subscriber gives no verdict. | FSR-11; `hypha_cycle/input_judgement` | C (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-37 | Two threads use one `WaitSet` at once | The application starts a run, or a call, while another of its threads is inside a call or a run on that `WaitSet` | Each call and each run claims the `WaitSet` with one compare-and-swap of its owner and releases it when it returns (#83). Whichever comes second, a call during a run or a run during a call, is refused with `InvalidState` and changes nothing. | `interface-specification.md` (Threading), `HyphaWaitSet` (C header); `hypha_ffi/waitset_cross_thread_refusals`, `hypha_ffi/waitset_claim` | R | AoU-22 |
| AoU-23 | The application code in the process of a safety function is developed to the integrity of that function. It shares the address space with the checks, and nothing in hypha protects them from it. |

### 3.4 Processes and resources

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-40 | A process dies | Crash, kill, abort (FM-35), SIGBUS (FM-50) | No surviving node fails, loses data or has a publish refused. The dead node keeps its ports until a node of the same name starts. A frame it had on loan and not sent never arrives and is not counted as lost. Killed between two sends of one step, it has sent the first output of that step and not the second; both inputs of a consumer then go `Stale` after their silence limit. | FSR-27; `hypha_node/peer_kill_isolation`, `hypha_iceoryx2/stale_resource_reclaim` | F | AoU-01, AoU-16 |
| FM-41 | A process restarts for ever | A fault that returns at every start | Outside the item. hypha's own launcher gives up after repeated restarts, and it is a tool. | — | U | AoU-16 |
| FM-42 | Two nodes take one name | Deployment error | The second node is refused while the first is alive. | `hypha_node/node_identity` | C | |
| FM-43 | Nodes start in another order | Deployment, restart | No effect on what connects. | FSR-25; `hypha_iceoryx2/start_order_matrix` | C | |
| FM-50 | The shared-memory volume is full | Volume too small; FM-03 | The writer is killed by SIGBUS, with a line that names the cause. It can be any node of the domain, the safety-related one included. | `hypha_ffi/bus_error_line`; `containerized-deployment.md` §3 | F | AoU-06 |
| FM-51 | Too many publishers or subscribers on a topic | Deployment error; tools attached | The open is refused at start (`ResourceLimit`). Three subscriber slots of each topic are reserved for tools. | `hypha_iceoryx2/resource_qos` | C at start | AoU-13 |
| FM-52 | Two nodes declare different limits for one topic | Build or configuration mismatch | The second is refused (`QosMismatch`), whatever the start order. | `hypha_iceoryx2/resource_qos` | C at start | |
| FM-53 | The process runs out of heap | Leak, growth | *Not analysed.* | — | U | Open item O-2 |

### 3.5 Time

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-60 | The wall clock steps | NTP, operator | No effect on timers, ages or timeouts: they use the host monotonic clock. | FSR-16, FSR-37; `hypha_time/clock` | C | |
| FM-61 | A node runs on simulated time in the field | The simulated-time setting left on | The node waits for `/clock`. Without a clock driver its timers and cycles never run, and it reports no fault. | FSR-17; `hypha_node/runtime` (`sim_time`) | U | AoU-17 |
| FM-62 | Send time and receive time are on different clocks | Processes on different hosts or kernels | Outside the assumed system. On one host the monotonic clock is one. | `hypha_time/cross_process_monotonic` | C by assumption | AoU-18 |

### 3.6 Configuration and build

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-70 | A parameter is missing, malformed or unknown | Configuration error | Node creation fails with an explicit error. | FSR-18; `hypha_support/parameters` | C at start | |
| FM-71 | Application and library have different ABI revisions | Deployment of mixed builds | Refused before any other call. | `cxx:abi_revision_mismatch_is_refused` | C at start | |
| FM-72 | Two hypha versions in one domain | Rolling update | A frame of another format is refused (FM-11). Other effects are *not analysed*. | — | U | AoU-19, open item O-3 |
| FM-73 | A node is in the wrong domain, or uses a wrong topic name | Configuration error | An invalid domain name is an error. A valid wrong name connects to nothing: the input stays `NeverArrived`, and a subscriber without a publisher is logged. | FSR-40; `hypha_ffi/subscriber_no_publisher_warning` | R | AoU-02 |
| FM-74 | A tool acts in the domain of a safety function | `hypha play`, the bridge, a publishing tool started by mistake | It can publish on any topic (FM-20) and uses CPU and shared memory of the host. | — | U | AoU-13 |
| FM-80 | Logging delays a thread | A slow or full disk; logging is synchronous | The thread that logs waits for the write. Repeated lines are throttled. | FSR-36 | U | AoU-20 |

## 4. Assumptions of use

What the integrator must ensure. Each is a condition of any claim made for hypha;
together with section 6 they are what an integrator needs from hypha.

| ID | Assumption |
|---|---|
| AoU-01 | The system has a watchdog outside the hypha processes and a safe state that is reached without any message from hypha. It covers a process that hangs, dies, or is late. hypha gives no deadline guarantee. |
| AoU-02 | Every input of a safety function is a supervised cycle input with a `silence_ms`. The step reads the verdict before the value and treats `Stale` and `NeverArrived` as defined cases. |
| AoU-03 | A plain `hypha::Node` subscriber is not used for an input of a safety function, or the application judges age and loss itself from the sample's send time and `missingSequences()`. |
| AoU-04 | The system reads the counters and `~/state` of every safety-related node in operation and treats a growing fault counter as a finding. |
| AoU-05 | A refused publish is a defined case of the application. |
| AoU-06 | Every topic of the domain has a payload limit, and the shared-memory volume holds the sum of all segments at their limits. |
| AoU-07 | Queue depth and step budget are sized for the worst-case rate. A counted loss on an input of a safety function is a fault of the system. |
| AoU-08 | Data that reaches hypha through a relay carries a life sign in its payload, declared with `setAlive()` and `stagnation_ms`. |
| AoU-09 | The residual error probability of the 32-bit checksum for the frame sizes in use fits the budget of the safety function, or the payload carries its own check (AoU-10). |
| AoU-10 | A safety function that needs protection from the data source to the data sink puts its own checksum, sequence and source identity in the payload and checks them on receipt. |
| AoU-11 | Values that must be consistent are sent in one message. |
| AoU-12 | Only hypha processes of one system run under the domain's UID, and nothing else can open its shared memory. |
| AoU-13 | No tool, bridge or replay runs in the domain of a safety function in operation, or a system-level argument shows it cannot affect the function. |
| AoU-14 | A restart of a producer is a defined event for its consumers. `Usable` means a fresh sample arrived, not that the producer has converged. |
| AoU-15 | The work of a safety function runs in its own process, with no callback of lower integrity beside it: a node has one `WaitSet` and one thread, so every callback of the process shares them. |
| AoU-16 | A supervisor outside the item restarts or stops failed processes and limits restarts. |
| AoU-17 | Simulated time is not enabled in operation. |
| AoU-18 | All processes of a domain run on one host and one kernel. |
| AoU-19 | One domain runs one hypha version. A version change stops every process and resets the shared memory. |
| AoU-20 | A thread of a safety function does not log to a sink that can block, or its log level keeps the hot path silent. |
| AoU-21 | A callback subscription whose data a safety function needs has a check of its own that the data keeps arriving (a cycle input with `silence_ms`, or a watchdog): hypha does not detect a sample left unread by a lost notification. |
| AoU-22 | A `WaitSet` is used by one thread at a time: between runs by any thread, during a run by the thread that runs it and, from other threads, only by the calls the C header allows during a run. A call or a run that breaks this is refused with `InvalidState` and changes nothing (FM-37, #83); the application treats that status from a `WaitSet` call as a fault of its own threading. |

## 5. Open items

| ID | Item | From |
|---|---|---|
| O-1 | The effect of damage to iceoryx2's connection and discovery segments on a surviving node: can it block, crash or deliver wrong data past the frame checks? No test injects it; #12 asked for one and was closed as not planned on 2026-11-29. The memory part of the question is the review of #548 (§6.6, layer 3). Blocking and crashing are covered by fail-stop (§6.6). The item stays open for an integrator whose system must keep running through a transport fault. | FM-23 |
| O-2 | Behaviour when allocation fails, in the library and in the C++ SDK. | FM-53 |
| O-3 | Behaviour of two hypha versions in one domain beyond the frame format: service creation, discovery, limits. | FM-72 |
| O-4 | Closed 2026-11-25. The two kill cases, a publisher with an unsent loan and a kill between two sends of one step, are tested (`hypha_node/peer_kill_isolation`). The second is a peer that reproduces a cycle's emission on the bus: a cycle itself offers no point to kill it between two sends. | FM-40 |
| O-5 | The repository has no test that corrupts shared memory from another process. The frame checks of FM-10 to FM-14 and FM-18 were exercised that way by hand only (`traceability.md`, FSR-10). | 3.2 |
| O-6 | Failure modes of the C++ SDK layer on its own (decoding, the parameter views) and of the tier-2 companions, the TF buffer among them, are not broken down here. | 1 |
| O-8 | Closed 2026-11-20. Destroying a started cycle node from a callback of the running `WaitSet` leaked about 84 kB: the handle of an input source was refused during a run although its cycle still owned the source, and the C++ SDK then dropped it. The handle of a bound source is now released at any time (`hypha_ffi/waitset_cross_thread_refusals`). | Sanitizer run |
| O-9 | Closed 2026-11-20 as false reports. ThreadSanitizer reported two data races on memory allocated inside the library; both blocks are guarded by a mutex in safe Rust, which the sanitizer cannot see because the library is not instrumented. `scripts/tsan-suppressions.txt` ignores calls made from inside the library. Open: no ThreadSanitizer run with an instrumented Rust build exists. | Sanitizer run |
| O-7 | This analysis has one author. It needs a review by a second person and by an integrator with a real hazard list. | 1 |
| O-10 | No `unsafe` site of hypha has an independent review: every row of `docs/unsafe-review.tsv` reads `not reviewed`. Each site has a `// SAFETY:` comment by its author ([rust-style.md](rust-style.md)). | §6.6 |
| O-11 | The claim on the safety layer alone rests on two duties of the carrier (§6.6). Open: a way for the application to tell that a value passed the checks which the carrier cannot skip. | §6.6 |

## 6. Using hypha in a safety function

### 6.1 The claim

hypha is SIL 0 software. Nobody has assessed it, and it claims compliance with no
standard. An integrator who uses it in a safety function carries the whole argument:
in that system hypha is software of unknown pedigree, and this document is engineering
information. hypha has no safety function of its own. It detects communication and
execution faults and reports them; what a fault means, and the safe state, belong to the
application.

| | |
|---|---|
| Item | The library `libhypha_ffi`, its C interface (`hypha/hypha_ffi.h`) and the C++ SDK headers (`hypha/`, `ros/` and the directories of the standard message packages, such as `std_msgs/` and `hypha_msgs/`) |
| Version | The release tag; the C ABI revision of `abi.revision` is part of the library file name |
| Platform | Linux on amd64 or arm64, one host ([release-policy.md](release-policy.md) §3) |
| Function | Publish-subscribe communication between processes of one host over shared memory, with a checked frame around each message; periodic and triggered cycles with supervised inputs; services; timers; node parameters |
| Not in the item | The tools (`hypha topic`, `record`, `play`, `launch` and the others), the ROS 1 bridge, the Foxglove adapter, simulated time and replay, the Rust SDK of the tools, the companions of `crates/hypha-cxx/companions/`, the examples |

### 6.2 What hypha does not detect

A process or callback that hangs (FM-31); wrong content sent with a valid checksum
(FM-04); a message from the wrong sender on the right topic (FM-20); a change of the data
after the check (FM-21); and anything about a plain subscriber's data age (FM-16).

The transport (iceoryx2 and the shared memory) is the plain channel, and hypha's frame
checks are the measures against corruption, repetition, wrong order, loss, delay and a
wrong address (a frame is bound to its topic). Two parts are missing: nothing binds a
frame to its sender, and no residual error rate has been calculated (#13). A safety
function whose integrity depends on the message content therefore applies AoU-09 and
AoU-10.

### 6.3 Configuration

- Build the application and the library from one release. A different C ABI revision is
  refused at start.
- Declare the limits of a topic (payload limit, queue depth, publishers and subscribers)
  in one header every node of the system includes. Two nodes that declare different
  limits for one topic do not connect; the second is refused.
- A node refuses to start on a missing, malformed or unknown parameter. Treat that as a
  deployment fault, not a case to retry.
- Give each system on a host its own domain and its own UID.

### 6.4 What to verify in the system

On the target, the integrator's validation should show that:

1. Each safety-related input turns `Stale` within its limit when its producer is killed,
   stopped (SIGSTOP) and restarted.
2. The watchdog reaches the safe state when a safety-related process hangs.
3. Under the worst-case load, no loss counter of a safety-related input grows, and the
   cycle misses no period beyond the system's tolerance.
4. The shared-memory volume is not exhausted with every topic at its payload limit.
5. No tool or bridge process is present in the domain in operation.

No latency, load or endurance figure has been measured on a reference platform
([requirements-specification.md](requirements-specification.md), NFR-03, NFR-04, NFR-06).

### 6.5 Reporting a defect

A defect that lets an application use wrong, old or missing data without a fault
indication is reported privately ([SECURITY.md](../SECURITY.md)). State the release, the
ABI revision, the platform and the counters of the affected node.

### 6.6 Certification scope

This section states what an assessment of hypha for a claim above SIL 0 would cover.
No such assessment exists.
The first intended use is a railway application at SIL 1 under EN 50716:2023, which replaces EN 50128:2011.
The clause numbers below are those of EN 50128:2011; this project has not checked them against the text of either standard.

#### The parts and their roles

| Part | Content | Role |
|---|---|---|
| Safety layer | The frame and its CRC-32C, the sequence and send-time checks (`hypha_wire`, `hypha_core::frame_validation`); the clocks and durations (`hypha_time`); the capture, the verdict and the supervision of a cycle input (`hypha_cycle`). `crc-fast`, because it computes the CRC-32C. | The target of the assessment |
| Carrier | The node runtime (`hypha_node`), the adapter `hypha_iceoryx2` with its one unsafe function `loan_slice_unwritten`, the C boundary (`hypha_ffi`) and the operating-system calls (`hypha_sys`) | hypha's own code that brings a frame to the safety layer and the verdict to the application. In scope while the two duties below rest on it. |
| Extension | The services, the simulated clock and replay, the parameter file with its parser (`toml`, `serde`, `winnow`), introspection, the log engine | Not needed by a safety function (§6.7). In scope while a safety node links it. |
| Transport | iceoryx2 and the crates it pulls in | Pre-existing software (EN 50128:2011 7.3.4.7): [dependency-assessment.md](dependency-assessment.md) §3 records what hypha requires of it. A black channel for the data ([communication-integrity.md](communication-integrity.md)). |
| Not assessed by this project | The Rust `std`, the compiler, the operating-system crates and the C++ runtime ([dependency-assessment.md](dependency-assessment.md) §4) | |

The safety layer is four crates: `hypha_wire`, `hypha_time`, `hypha_core` and `hypha_cycle`.

- They hold about 5,000 code lines, without tests, comments and blank lines.
- The service ports are not among them: they are in `hypha_iceoryx2`, under its `services` feature, so the minimal build holds none of them.
- About 190 of those lines are the schema record in `hypha_wire`: a codec with a CRC that the safety function does not use. FSR-04 rests on the schema hash in the frame; the record lets a tool find the definition of that hash.
- The schema record stays in `hypha_wire`, which owns codecs and CRCs. The transport's schema store writes and reads it and the schema cache of `hypha_support` parses it, and `hypha_wire` is the lowest crate both can see. It is fuzzed and property-tested there. Moving it would put a codec in the transport or make the transport depend on `hypha_support`.
- From outside the workspace they use `crc-fast` (`hypha_wire`), `rustix` for the clock call (`hypha_time`) and the `log` facade (`hypha_cycle`). `hypha_core` uses none.
- None of them depends on iceoryx2, on a crate of the carrier or on `hypha_support`, which holds the pure rules outside the safety layer: the parameter file with its parser, the replay rules, the clock barrier, the schema cache and the introspection registry.
- `scripts/check-deps.sh` (run by `./check.sh`) fails when one of the four gains a dependency, inside the workspace or outside it.
- Capture and the schedules still have a replay case: a capture on replay time (`CaptureClock::Replay`) and the deadlines of a replay window (`replay_steps`). That code is in the safety layer and runs only on simulated time (AoU-17).

The claim on the safety layer alone rests on two duties of the carrier:

- The carrier gives every received frame to the checks before the application can read it.
- The carrier gives the verdict of the safety layer to the application unchanged.

A defect of the carrier in either duty passes wrong data without a fault indication, so the carrier stays in scope until the design makes the duties checkable from the safety layer (O-11).

#### Memory isolation

The transport, the carrier and the application run in the process that holds the checks.
The argument that they do not damage the checks has three layers:

1. No `unsafe` in hypha's logic. The workspace forbids `unsafe_code`, and the compiler enforces it in `hypha_wire`, `hypha_time`, `hypha_core`, `hypha_cycle`, `hypha_support`, `hypha_msgs`, `hypha_msgdef`, `hypha_log` and `hypha_node`. Code of these crates cannot write outside its own data. This holds as far as the compiler, the `std` and every `unsafe` site of the process are sound.
2. hypha's `unsafe` is a closed list. `docs/unsafe-review.tsv` has one row for each `unsafe` block, function, implementation and attribute: 621 sites, of which 562 are in the library (`hypha_ffi` 534, `hypha_sys` 27, `hypha_iceoryx2` 1), 16 in `hypha_ext` and 43 in test-only code. `scripts/check-unsafe.sh` (run by `./check.sh`) fails on a site without a row, on a site whose code changed since its row was written, and on a site outside the files that may hold `unsafe` ([rust-style.md](rust-style.md)). Each row has a review status. No site is reviewed yet (O-10).
3. The `unsafe` of iceoryx2 is reviewed where another process can reach it. The compiler proves nothing about a value that another process wrote into a shared segment. Such a value, used in an `unsafe` operation without a check, lets a fault of one process corrupt another. A review of the publish-subscribe and event paths for these values is planned (#548) and not done. It is the evidence for TR-11 ([dependency-assessment.md](dependency-assessment.md) §3).

What the three layers do not cover:

- A defect of the compiler or of the `std`.
- The application's own code. C++ in the process of a safety function can write anywhere (AoU-23).
- Liveness. A call that hangs, a panic and an abort are not memory faults (TR-12).

#### Fail-stop for the rest

- A fault that neither the frame checks nor the memory isolation argument covers is treated as a failure of the node: it may hang, crash or stop.
- The system then reaches its safe state by the watchdog outside the hypha processes (AoU-01). No message from hypha is needed for that.
- TR-12 therefore stays unshown. The safety case rests on AoU-01 for it, not on evidence about iceoryx2.

The limit of the whole argument: until layers 2 and 3 are reviewed, a transport or boundary fault that corrupts the memory of the checks is unlikely by construction and not excluded by evidence.
The argument holds only where stopping is safe.
It does not cover a system that must keep running through a transport fault; such a system needs an assessment of iceoryx2 ([dependency-assessment.md](dependency-assessment.md) §6).

The decision of 2026-12-03 to leave TR-11 unshown is replaced by layers 1 to 3.

### 6.7 The safety subset

The safety subset is the list of C functions a safety function may call.
Every function of `hypha/hypha_ffi.h` has one mark below: `subset`, or `not needed`.
`scripts/check-features.sh` (run by `./check.sh`) fails when a function has no mark, two marks, or a mark for a function that no longer exists.
It also fails when the minimal build (below) lacks a function marked `subset`.

| Area | Mark | Functions |
|---|---|---|
| ABI revision and status text | subset | `hypha_abi_revision` `hypha_last_error` |
| Time | subset | `hypha_clock_now_nanos` `hypha_clock_steady_now_nanos` `hypha_clock_is_sim_time` |
| Node | subset | `hypha_node_create` `hypha_node_destroy` `hypha_node_name` `hypha_node_ok` `hypha_node_shutdown` `hypha_topic_validate_public_name` |
| Publisher and loans | subset | `hypha_publish_with_qos` `hypha_publisher_destroy` `hypha_publisher_subscriber_count` `hypha_publisher_loan_frame` `hypha_publisher_reserve_frame` `hypha_loan_shrink` `hypha_loan_send` `hypha_loan_drop` |
| Subscriber | subset | `hypha_subscribe_typed` `hypha_subscriber_counters` `hypha_subscriber_missing_sequences` `hypha_subscriber_topic` `hypha_subscriber_destroy` |
| WaitSet | subset | `hypha_node_default_waitset` `hypha_waitset_attach` `hypha_waitset_detach` `hypha_waitset_run` `hypha_waitset_request_stop` `hypha_waitset_request_failure` |
| Cycle registration | subset | `hypha_cycle_create` `hypha_cycle_bind_input` `hypha_cycle_bind_input_supervision` `hypha_cycle_bind_output` `hypha_cycle_set_trigger` `hypha_cycle_commit` `hypha_cycle_destroy` `hypha_input_source_create` `hypha_input_source_destroy` |
| Cycle step: inputs and supervision | subset | `hypha_cycle_image_sample` `hypha_cycle_image_held` `hypha_cycle_image_alive` `hypha_cycle_image_set_ignored` `hypha_cycle_image_binding` `hypha_cycle_image_reject_sample` |
| Cycle step: outputs | subset | `hypha_cycle_emission_reserve` `hypha_cycle_emission_commit` `hypha_cycle_emission_set_deadline` `hypha_cycle_emission_lend` `hypha_cycle_emission_send` `hypha_cycle_emission_return` |
| Cycle health and node state | subset | `hypha_cycle_health` `hypha_cycle_binding` `hypha_node_state` |
| Services | not needed | `hypha_service_client_create` `hypha_service_client_destroy` `hypha_client_call` `hypha_client_status` `hypha_service_server_create` `hypha_service_server_destroy` `hypha_request_answer` `hypha_request_defer` `hypha_request_destroy` `hypha_cycle_bind_server` `hypha_cycle_bind_client` `hypha_cycle_requests` `hypha_cycle_next_result` `hypha_cycle_call` `hypha_cycle_unread_results` |
| Simulated clock and replay | not needed | `hypha_clock_enable_sim_time` `hypha_clock_disable_sim_time` `hypha_clock_set_sim_time` `hypha_clock_advance_sim_time` `hypha_cycle_set_clock_driver` `hypha_cycle_expect_participant` |
| Parameter file | not needed | `hypha_config_create` `hypha_config_destroy` `hypha_node_config` `hypha_config_unread_keys` `hypha_config_key_hint` `hypha_config_ignore` `hypha_config_resolve_key` `hypha_config_value` `hypha_config_list_len` `hypha_config_list_value` `hypha_param_topic` `hypha_param_validate_number` `hypha_param_validate_nonempty` `hypha_cycle_set_class_based` |
| Introspection, discovery, reported checks | not needed | `hypha_node_introspect` `hypha_node_set_checks` `hypha_list_nodes` |
| Log engine | not needed | `hypha_log_module_register` `hypha_log_enabled` `hypha_log_write` |
| Headless step cycle (test harness) | not needed | `hypha_step_cycle_create` `hypha_step_cycle_destroy` `hypha_step_cycle_bind_input` `hypha_step_cycle_bind_output` `hypha_step_cycle_bind_service` `hypha_step_cycle_step` `hypha_step_cycle_sent_outputs` `hypha_step_cycle_sent_calls` `hypha_step_cycle_deadline` `hypha_step_cycle_input_silence` `hypha_step_cycle_deliver_input` `hypha_step_cycle_deliver_request` `hypha_step_cycle_set_input` `hypha_step_cycle_feed_call` `hypha_step_cycle_request_state` |

Notes on the marks:

- `hypha_clock_is_sim_time` is in the subset so that an application can check AoU-17 at start.
- `hypha_node_state` is in the subset because AoU-04 needs the state of the node; the application publishes or reads it.
- `hypha_node_create` is called with a null `config` and no parameter file. The limits of a supervised input are then set in code with `hypha_cycle_bind_input_supervision`.

The minimal build:

- `cargo build -p hypha_ffi --no-default-features` builds the library without the areas that a Cargo feature compiles out. Today these are the services (feature `services` of `hypha_ffi`, `hypha_node` and `hypha_iceoryx2`), the headless step cycle (feature `testing`, which needs `services`) and the log engine (feature `log-engine` of `hypha_ffi` and `hypha_node`, `engine` of `hypha_log`).
- It exports 77 of the 110 functions: the same names, signatures and `abi.revision` as the library that ships. `crates/hypha_ffi/exported-symbols-minimal.txt` records them, and `scripts/check-exported-symbols.sh` (run by `./test.sh`) fails when the build exports another set.
- It still holds 23 functions marked `not needed`: the simulated clock and replay, the parameter file and introspection. Each area gets its feature in a later change (#531, step 2).
- Without the log engine a parameter file with a `[log]` table is refused. A line at `warn` or above goes to standard error; the others are dropped.

The two-library layout (prototype):

- The target of #531 is a full node that loads two libraries: the minimal `libhypha_ffi`, and a second library that holds what the minimal one compiles out. A safety node loads the first alone. The first library is then the same file in both.
- The log engine is the first area built that way. The minimal library exports one function that is not in `hypha_ffi.h` yet: `hypha_log_set_sink(sink, threshold)`. It gives every later log line at `threshold` or above to `sink`. One process has one sink, set once; a second call returns `InvalidState`.
- `libhypha_ext` (crate `hypha_ext`) holds the engine. It exports the sink `hypha_ext_log_sink` and the three `hypha_log_*` functions of `hypha_ffi.h`. It calls no function of `libhypha_ffi` and holds no copy of the runtime.
- `scripts/test-two-libraries.sh` (run by `./test.sh`) loads both in one process and checks where the lines go.
- A node on the minimal library and a node on the full library share one bus: the frame and its checks are the same code. The same script shows it for one topic, in both directions. AoU-12 and AoU-13 still apply to what else runs in the domain of a safety function.
- Not done: the `[log]` table reaches no engine in this layout, the engine's lines carry no simulated time (it has its own copy of `hypha_time`), `libhypha_ext` is not installed, and the C++ SDK does not use it.
- It is not installed and no C++ target links it. The tests of `hypha_node` and `hypha_iceoryx2` run against it with `--no-default-features`; the tests of `hypha_ffi` and the C++ tests do not.

What the subset does not show:

- It limits what the application calls, not what the library runs. A subset call still runs code of the areas marked `not needed`: `hypha_node_create` installs the log engine, creates the introspection registry and reads the simulated-time setting, and publishers and subscribers register in that registry. That code is in scope (§6.6) until a build compiles it out. The minimal build compiles out the services and the log engine.
- It is a C-level list. The C++ SDK is not inside it: its library `libhypha.a` calls `hypha_config_create` at start and the log functions from its headers, and one object file of it (`session.cpp`) references subset and other functions together.
- The usage census ([usage-evidence.md](usage-evidence.md)) shows that applications use most of the functions marked `not needed`. The mark says a safety function can do without them, not that they are unused.
