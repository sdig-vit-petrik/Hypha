# Software requirements specification

These requirements define tested framework behavior. The requirements of class SR are the
software safety requirements of hypha (IEC 61508-3 7.2). hypha claims no Safety Integrity
Level ([safety-manual.md](safety-manual.md) §1).

## 1. Scope and engineering context

This specification defines the functional and non-functional requirements for `hypha`.

`hypha` has these goals:
- Carry ROS 1 messages over shared memory.
- Give node developers a simple interface in C++ and Rust.
- Supply command-line tools and introspection of a running system.
- Support simulated time.
- Support both event-driven and polling execution.
- Provide caller-owned periodic processing cycles with managed inputs and outputs.
- Report input silence and stagnation for supervised cycle inputs.
- Isolate independent systems that share one host.
- Bridge topics between `hypha` and a live ROS 1 graph.
- Expose live topics to Foxglove clients.
- Launch and supervise a configured set of node processes.
- Provide configurable, synchronous logging with rotating file sinks.

A feature that does not serve one of these goals is not in scope.

`hypha` targets safety, not security. It detects faults and contains a faulty
or crashed process; it does not defend against a deliberate attacker. Every
process that can reach a system's shared memory is trusted. The deployment's access control
keeps all other processes out (a closed system). A protection against a hostile process inside
that boundary is not in scope when it costs complexity or data-path performance.

The following standards are background references only. They do not define project compliance:
- IEC 61508-3:2010 § 7.2 (Software Safety Requirements Specification: the form of the class SR requirements)
- IEC 61784-3 (Functional Safety Fieldbuses: communication errors and the black channel, background reference)

The class column says whether an integrator's safety argument may rely on the
requirement. It does not assign a Safety Integrity Level.
- SR (safety requirement): a guarantee against failure modes of
  [failure-analysis.md](failure-analysis.md) that hypha contains, reports or ends in a
  fail-stop (classes C, R and F). The requirement states the detection or the reaction.
  [traceability.md](traceability.md) names its failure modes, and every failure mode of
  class C, R or F has at least one SR. `scripts/traceability.py` checks both.
- S (safety-related): behaviour of the library, its C interface or the C++ SDK that
  detects a fault, contains it, or defines what happens after it.
- N (not safety-related): a development or diagnosis function (the tools, the ROS 1
  bridge, simulated time and replay), a performance target, or a convenience. No N
  function takes part in a safety function, and a deployment does not enable simulated
  time ([safety-manual.md](safety-manual.md) §7, AoU-17).

A requirement with more than one condition has a short row in its table and numbered clauses
below the table. The row and its clauses are one requirement. A clause is cited as, for
example, FSR-05 clause 2.

Requirements in this specification are stated as observable behavior and measurable
outcomes, not as a description of a particular implementation. No requirement below
names an internal data structure, a function signature, or an error-code identifier.
A requirement names a language, a library, a format or a protocol only where the user
of hypha depends on that choice itself: the C++ SDK, the one library, the ROS 1
serialization, MCAP, the Foxglove protocol.

### Verification methods (V-Model)
- T (Test): an automated test that `./test.sh` runs.
- A (Analysis): a calculation or a static analysis.
- I (Inspection): reading the code, a schema or a generated file.
- D (Demonstration): a run of a real system by hand, such as the bridge against a live ROS 1 graph.

---

## 2. Functional requirements (FSR)

### 2.1 Communication

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-01** | The software **shall** provide inter-process publish-subscribe communication across processes on a single host. | S | T |
| **FSR-02** | The time complexity of publishing a message **shall** be $O(s)$ in the number $s$ of active subscribers, with no copy of the payload per subscriber. | N | T, A |
| **FSR-03** | Transmission of a message between a publisher and a subscriber on one host **shall not** copy it to an intermediate buffer, beyond what filling the message itself needs. The framing **shall** add a fixed number of bytes to each message, at most 128. | S | T, A |
| **FSR-04** | The software **shall** carry message payloads in the ROS 1 serialization format, byte for byte. Each message **shall** carry a compact identifier of its data definition. With it a receiver detects a mismatched definition, without the full definition in every message. | S | T, I |
| **FSR-05** | The software **shall** verify at run time that a message and its subscriber have the same data definition (clauses below). | SR | T |
| **FSR-06** | When a publisher has no capacity for a new message, the publish call **shall** return an explicit, distinct failure at once, without blocking the caller. A message larger than the topic's payload limit, or with no room in the host's shared memory, **shall** be refused the same way. | SR | T |
| **FSR-07** | A publisher **shall** optionally retain its last message, so that a subscriber which connects later receives that message (latched topic). | S | T |

#### FSR-02: notes

1. The transport hands each subscriber connection one offset into the one shared sample.
2. The work to fill the message and to calculate its checksum may be $O(n)$ in the payload
   length $n$.

#### FSR-05: clauses

1. A message whose data definition differs from the one a subscriber expects **shall not** be
   delivered to it.
2. For a topic its node subscribes to, the subscriber **shall** report which other data
   definitions of the topic have a publisher whose process is alive. It **shall** report them
   in its counters and in its node's input state, at most one second after a change while the
   node runs.
3. The subscriber **shall** report "not checked" until it has checked.
4. A received frame that names another data definition than the one it was sent under **shall**
   be rejected and recorded in an error count.

### 2.2 Frame integrity and data validity

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-09** | Every transmitted message **shall** carry a sender identity, a sequence number that increases per sender, the host monotonic send time, and an error-detecting checksum over the whole frame. No configuration **shall** remove these fields or skip their verification. | SR | T |
| **FSR-10** | A subscriber **shall** verify every received frame before the application can read it (clauses below). | SR | T, A |
| **FSR-11** | For each managed cycle input, the software **shall** report whether its most recent captured data is usable, stale, or has never arrived. A read of a stale or absent value **shall** report an explicit unavailable condition rather than return it as current. | SR | T |

#### FSR-10: clauses

1. A frame that is corrupted, truncated, of an unknown format or sealed for another topic
   **shall** be rejected and counted.
2. A frame with a duplicate or reordered sequence number **shall** be rejected and counted.
3. A gap in a sender's sequence **shall** be counted as lost messages, and the next frame
   **shall** be accepted.
4. A managed cycle input **shall** mark data as stale when it is older than the configured
   maximum transport age, or was sent later than the input's capture clock. It **shall**
   exclude stale data from usable input and count the age rejection.
5. A low-level subscriber without an age limit does not reject data by age.

### 2.3 Execution

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-12** | The software **shall** let the application receive messages by deterministic, non-blocking polling at a time of its choosing, with no dependency on operating-system signals or interrupts on the cyclic delivery path. | S | T, I |
| **FSR-13** | The software **shall** let the application wait for messages and dispatch them event-driven, on a thread the application owns (clauses below). | SR | T |
| **FSR-14** | The middleware core and default SDK operation **shall not** create execution or housekeeping threads. A node **shall** run completely on the threads that call it. Every middleware callback **shall** run on a thread the application created. A standalone tool, adapter, or explicitly requested optional facility **may** own worker threads. | S | T, I |
| **FSR-15** | The software **shall** provide periodic timers with fixed cadence and report an overrun whenever a cycle deadline expires without the associated work having executed. | SR | T |
| **FSR-38** | The software **shall** let an application define periodic processing cycles with application state, input ports and output ports (clauses below). | SR | T, I |
| **FSR-39** | A cycle input **shall** optionally report silence after its configured limit and stagnation when its configured alive value does not change. | SR | T |
| **FSR-46** | The software **shall** let one thread at a time use a `WaitSet`. A call or a run that another thread starts while a call or a run holds the `WaitSet` **shall** be refused with an explicit status and **shall** change nothing. | SR | T |

#### FSR-13: clauses

1. The application **shall** select polling or event-driven delivery per endpoint.
2. Every publisher **shall** wake the event-driven subscribers of its topic on each send, so a
   subscriber never has to fall back to polling. A subscriber that has not yet taken an earlier
   wake-up needs no second one.
3. A wake-up that cannot be sent **shall** be counted.
4. A dispatch turn **shall** take a bounded number of samples from each subscription, so that
   one busy topic cannot hold back the others.
5. A wait that the operating system fails **shall** end the run with a failure.

#### FSR-38: clauses

1. Each iteration **shall** capture its inputs at one instant and invoke the application step
   on an application-owned thread.
2. An iteration **shall** publish no output when the step or the output validation fails.
3. When a send fails after another output of the same iteration was sent, the run **shall** end
   with a failure.
4. When more samples arrive at an input than an iteration takes, the oldest **shall** be
   discarded and counted.

### 2.4 Time

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-16** | The software **shall** provide a monotonic time source for process-internal use and permit an externally controlled time source to be substituted during verification and replay. | SR | T |
| **FSR-17** | A node **shall** optionally take its time from the `/clock` topic (clauses below). | N | T |
| **FSR-37** | A node **shall not** rewind in place when its framework time goes back (clauses below). | N | T |

#### FSR-17: clauses

1. The timers and cycles of the node **shall** then follow that time, including a pause or a
   jump. They **shall** run faster than real time when the clock does, with no change to the
   node's code.
2. Transport timeouts **shall** stay on the host monotonic clock: a wait for a message, a
   bounded run and the transport age of a message. A paused `/clock` therefore never suspends
   them.
3. A worker thread's sleeps and rates stay on the host clock.
4. A node on `/clock` waits for its clock. When the clock driver dies, its participants wait
   without a fault, and the process that supervises the driver detects its end.
5. Clauses 1 to 4 **shall** be the same in the C++ SDK and the Rust SDK.

#### FSR-37: clauses

1. A backward jump of `/clock` **shall** end the run of the timer or cycle that sees it. It
   **shall** also end the run of the `WaitSet` of any node on simulated time that reads it,
   whatever that `WaitSet` holds. A recording that is replayed again and a replay that seeks
   back make such a jump.
2. After such a jump the node **shall** be built again.
3. After a backward seek the new node **shall** rejoin the replay before it opens a port.
4. These rules hold outside the replay lockstep too (`HYPHA_OPEN_LOOP=1`). There the node is
   built again but does not wait to rejoin.
5. No timer or cycle **shall** stay blocked until the time again reaches its value before the
   jump.
6. A step back of the host wall clock is not a rewind. It **shall not** restart the process,
   and host timers continue on the monotonic clock.

### 2.5 Configuration

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-18** | The software **shall** manage node parameters through an immutable, human-readable configuration description, and **shall** abort node initialization with an explicit, actionable error if a mandatory parameter is absent or malformed, or if an unknown parameter is present. | SR | T |
| **FSR-45** | The creation of a node, an endpoint or a `WaitSet` **shall** be refused with an explicit error in each case listed below, and **shall** then leave no node, endpoint or `WaitSet`. A creation **shall not** wait without bound for another process of the domain. | SR | T |

#### FSR-45: cases

A creation is refused when:

1. a live node of the domain has the same name;
2. a subscriber asks for a queue deeper than the one stream shape admits;
3. the topic already has the 64 publishers or the 64 subscribers that shape admits;
4. the application was built for another revision of the C interface;
5. the domain's shared memory belongs to another user;
6. the operating system refuses a resource that the creation needs.

### 2.6 Developer interface

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-19** | The software **shall** expose one interface through which every supported host-language binding operates, so that no binding re-implements core communication, integrity, validity, or timing logic on its own. | S | T, I |
| **FSR-20** | The software **shall** provide a C++ SDK for applications and a Rust SDK for the hypha tools only. | S | T |
| **FSR-21** | The software **shall** generate the message and service types from ROS 1 `.msg` and `.srv` definition files for the C++ and Rust bindings. | S | T |

### 2.7 Tools and introspection

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-22** | The software **shall** provide introspection tools that inspect live nodes, active topics, message rates, bandwidth and payload contents. They **shall** need no rebuild, restart or reconfiguration of what they inspect. Attaching a tool **shall not** add work to a publish beyond that of one more subscriber (FSR-02). | N | T, D |
| **FSR-41** | A node **shall** provide its application and the tools with the state of its required inputs and checks, and with the streams of the domain and their publishers and subscribers. | N | T |
| **FSR-23** | A tool **shall** be able to obtain the full data definition of a live topic at runtime, from the publishing node, without compiled-in knowledge of the message type. | N | T |
| **FSR-24** | The software **shall** record live topics to a self-describing file. It **shall** support MCAP chunk compression. It **shall** replay a recording in timestamp order while it publishes the recorded time on `/clock`. | N | T, D |

### 2.8 Robustness

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-25** | The order in which nodes are started **shall not** affect whether communication is established or whether the system behaves correctly once all nodes are running. | SR | T, D |
| **FSR-26** | Normal termination of a node **shall** release every resource it holds, so that no trace of the node limits the resources available to the rest of the system (clauses below). | S | T |
| **FSR-27** | Abnormal termination of one node **shall not** corrupt the communication path shared with other nodes, and **shall not** cause a surviving node to fail (freedom from interference, clauses below). | SR | T, D |
| **FSR-40** | A process **shall** be able to select a host-local communication domain. Nodes in different domains **shall not** discover or communicate with each other, and an invalid domain name **shall** be reported as an error. | SR | T |

#### FSR-26: clauses

1. The resources are message buffers, communication endpoints, operating-system handles and the
   registry entries that describe the node.
2. A node that did not end normally (a crash, a kill) stays registered as dead until a node of
   the same name starts and reclaims it, or `hypha clean` removes the stopped domain.
3. On Linux a dead node holds its ports only until another node adds a port to the same stream,
   or an endpoint of that stream finds the node dead. A running endpoint checks about every 5
   s.

#### FSR-27: clauses

1. This holds however closely the resources of the terminated node were associated with those
   of the surviving nodes.
2. A fault of a subscriber's process **shall not** change a message that another subscriber
   receives.
3. What a subscriber writes into its own shared memory **shall not** refuse a publisher's loan
   or cost another subscriber a message.

### 2.9 External integration

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-28** | The software **shall** bridge message traffic in both directions between `hypha` topics and a live ROS 1 graph. The bridge **shall** preserve each ROS 1 serialized payload byte for byte. | N | T, D |
| **FSR-29** | The ROS 1 bridge **shall** discover its routes automatically from the ROS 1 and `hypha` graphs. It **shall** route a topic only when its message identity is valid and consistent, and **shall** report each failure explicitly. | N | T |
| **FSR-30** | The ROS 1 bridge **shall** preserve message identity and latched-topic behavior. It **shall** prevent a message that it forwarded from returning through the opposite direction as a duplicate. | N | T, D |
| **FSR-31** | The software **shall** expose live topics through the Foxglove WebSocket protocol. It **shall** advertise each topic with its ROS 1 type and full data definition, and **shall** stream the original ROS 1 serialized payload and its source timestamp. | N | T, D |
| **FSR-32** | The Foxglove adapter **shall** obtain message definitions at runtime without compiled-in message types. It **shall** withhold a topic whose definition is not available and report the condition explicitly. A client that subscribes after a latched value arrives **shall** receive that value. | N | T |

### 2.10 Retained developer utilities

| ID | Functional Requirement | Class | Verify |
|---|---|---|---|
| **FSR-35** | The software **shall** launch and supervise a configured set of node processes. | N | T |
| **FSR-36** | The software **shall** provide configurable, synchronous logging (clauses below). | SR | T |

#### FSR-36: clauses

1. Logging **shall** create no thread, and a write **shall** run on the thread that logs.
2. File sinks **shall** rotate by size.
3. The software **shall** refuse an invalid logging configuration at node creation and
   **shall** report the file, the table and the key.
4. A line that standard error cannot take at once **shall** be dropped and counted. The thread
   that logs **shall not** wait for standard error.

---

## 3. Non-functional requirements (NFR)

| ID | Quality Requirement | Category | Class | Verify |
|---|---|---|---|---|
| **NFR-01** | The framework core **shall** be delivered as one library, `libhypha_ffi`, against which the C++ SDK and its applications link. The Rust tools link the same core statically. No framework state or control logic **shall** exist outside that library: every consumer **shall** run the same logic through it. | Architecture | S | I |
| **NFR-02** | The core **shall** be written in safe Rust. `unsafe` code **shall** be confined to named modules (the C boundary and the operating-system calls) and forbidden by lint everywhere else, so that memory safety (no buffer overflow, use-after-free or data race) follows from the language outside those modules. | Language Safety | S | T, I |
| **NFR-03** | Dispatch latency from a publisher's send call to the corresponding subscriber's callback entry **shall** be less than 500 microseconds at the 99th percentile under rated load. | Performance | N | T, A |
| **NFR-04** | The software **shall** sustain rated load — 46 topics, 72.5 MB/s aggregate bandwidth, and 9,960 messages/s — without message loss for any consumer that keeps pace with its subscribed topics. | Performance | N | T, A |
| **NFR-05** | Every internal transport buffer and subscriber queue **shall** have a fixed, bounded capacity. Memory utilization **shall not** grow without bound during sustained overload. The memory of a topic is bounded when the topic declares a payload limit; a topic without one grows with its largest message. | Resource | S | T, A |
| **NFR-06** | The system **shall** execute continuously for at least 168 hours under rated load with zero crashes, zero memory leaks, and stable 99th-percentile latency. | Dependability | N | T, A |
| **NFR-07** | The middleware **shall** distribute a published message to every one of its subscribers directly, without requiring a central broker, routing daemon, or discovery server process to relay or mediate the message. | Architecture | S | D |
| **NFR-08** | No input, configuration value or checked condition **shall** abort a shipped build. No code path of a shipped build **shall** assume without a check that a value is present, access a collection outside its bounds, or let arithmetic overflow or underflow silently. NFR-09 covers an internal fault. | Safety Coding | S | T |
| **NFR-09** | No fault **shall** unwind across the interface boundary described in NFR-01. An internal fault of the library **shall** end the process (fail-stop, abort), and an exception thrown by a foreign callback **shall** be converted into an explicit, reportable error status before it reaches the library. | Robustness | SR | T |
| **NFR-10** | The tests **shall** cover at least 80 % of the lines of each core crate, as `scripts/coverage.sh` measures. | Verification | S | T |
| **NFR-11** | A newly initialized executable **shall** be capable of successfully publishing its first valid message within $100\text{ ms}$ of process launch, independent of external discovery handshakes, dynamic schema compilation, or registry synchronization phases. | Performance | N | T, A |
| **NFR-12** | The transport layer **shall** support payloads from tens of bytes to tens of megabytes through the same configured transport interface, without per-payload reconfiguration or application-managed chunking. | Transport | S | T, A |
| **NFR-13** | Every counter that the software reports, and every sequence number that it sends, **shall** wrap to zero after its maximum value and **shall** continue to count (clauses below). | Robustness | S | T |

#### NFR-13: clauses

1. A wrap **shall not** cause a fault, a refused operation or a restart.
2. A receiver **shall** accept the sequence number after a wrap as the next in order, and
   **shall not** reject it as a duplicate or a reordered message.
3. Every consumer that compares two values of one counter **shall** calculate the difference
   modulo the counter range, so that a wrap does not show as a decrease or as a large jump.

NFR-03, NFR-04, NFR-06 and NFR-11 are targets. They state a speed or a duration of a
host, which no test asserts (#64). They become verifiable when a reference platform
(hardware, kernel, scheduling setup) is defined, and none is yet. hypha gives no deadline
guarantee ([execution-model/cycles.md](execution-model/cycles.md) §6.2).
The rated load of NFR-04 with the limits of NFR-03 and NFR-04 is the workload
`examples/load/rated.toml` of `hypha load`; its per-topic split is constructed from the
three totals, and a run of it counts only on the reference platform.

---

## 4. Withdrawn requirements

An ID is not used again.

| ID | Reason |
|---|---|
| FSR-08 | Withdrawn before the first release. The reason was not recorded. |
| FSR-33, FSR-34 | Requirements of a network boundary component that was removed from the project. |
| FSR-42, FSR-43, FSR-44 | Request/response services were removed: an application sends a `.srv`'s request and reply on topics (#552). |

## 5. Change log

| Date | Change |
|---|---|
| 2026-11-15 | FSR-02: the publish complexity is $O(s)$ in the number of subscribers; it read $O(1)$. |
| 2026-11-15 | FSR-20: the Rust SDK carries no application nodes. |
| 2026-11-15 | FSR-26: the sentence on a node that did not end normally was added. |
| 2026-11-15 | NFR-01: the Rust tools link the core statically. |
| 2026-11-19 | The priority column became the class column (S, N). |
| 2026-11-19 | §1: a requirement may name a language, a library, a format or a protocol the user depends on. |
| 2026-11-19 | FSR-03: the framing overhead has a limit, 128 bytes (104 today: the transport header and the frame header). |
| 2026-11-19 | FSR-14: a node runs on the threads that call it; it read "the caller's main thread". |
| 2026-11-19 | FSR-22: aligned with FSR-02; it named an $O(1)$ guarantee. |
| 2026-11-19 | NFR-05: the condition of a bounded topic is stated. |
| 2026-11-19 | NFR-08: no abort from input or a checked condition; it forbade every abort, against NFR-09. |
| 2026-11-19 | NFR-13: the sentence "operate continuously for years" was removed; the counter rules stay. |
| 2026-11-19 | NFR-03, NFR-04, NFR-06 are marked as targets. Withdrawn IDs are listed. |
| 2026-11-20 | FSR-10: a frame sealed for another topic is rejected. |
| 2026-11-21 | The owner confirmed the classes. |
| 2026-11-25 | The note on NFR-03, NFR-04 and NFR-06 names the rated-load workload; no requirement changed. |
| 2026-11-27 | FSR-05: each data definition of a topic is a stream of its own (#209), so a message of another definition is not delivered. |
| 2026-11-27 | FSR-05: the subscriber reports the other definitions that have a live publisher. A frame that names another definition than its stream is rejected. |
| 2026-11-28 | FSR-42, FSR-43 and FSR-44 were added for request/response services (#132). |
| 2026-11-28 | FSR-17 and FSR-37 name timers and cycles. They promised sleeps, loop rates and waits that follow `/clock`, which no SDK has. |
| 2026-11-28 | NFR-02 states the Rust core and its `unsafe` modules. It named a C++ alternative and an audit that do not exist. |
| 2026-11-28 | NFR-10 names the crate and the script. The verification methods name what runs. |
| 2026-11-28 | NFR-11 is a target like NFR-03. Its test no longer asserts the speed of a host (#64). |
| 2026-12-04 | FSR-42, FSR-43 and FSR-44 were withdrawn with the services (#552). |
| 2026-12-04 | The class SR marks the software safety requirements, each traced to its failure modes (#599). The title no longer says SIL0 only. |
| 2026-12-04 | FSR-06: a message over the payload limit, or with no room in shared memory, is refused. |
| 2026-12-04 | FSR-10: a sequence gap is counted. |
| 2026-12-04 | FSR-13: a failed wake-up is counted, a dispatch turn is bounded, and a failed wait ends the run. |
| 2026-12-04 | FSR-27: a faulty subscriber cannot change another subscriber's message. |
| 2026-12-04 | FSR-36 moved from class N to SR: logging does not wait for standard error. |
| 2026-12-04 | FSR-38: a send that fails after an earlier output ends the run. Surplus samples are discarded and counted. |
| 2026-12-04 | FSR-45 (refusals at creation) and FSR-46 (one thread per `WaitSet`) were added. The failure analysis relied on both with no requirement. |
| 2026-12-07 | FSR-10: the transport no longer refuses a frame for its send time (#651). A cycle input marks a send time later than its capture clock as stale. |
| 2026-12-12 | #650: one stream shape; no QoS policies. FSR-45: an endpoint declares no limits; the refusals name the queue above 256 and the 65th publisher or subscriber. |
| 2026-12-19 | FSR-27: what a subscriber writes into its own shared memory refuses no loan of its publisher and costs no other subscriber a message (#949). |
| 2026-12-22 | The long requirements were split into a row and numbered clauses, and FSR-02, 03, 04, 06, 22, NFR-01 and NFR-08 were worded again (#981). Their meaning did not change. |
| 2026-12-22 | FSR-26 clause 3: an endpoint of the same stream also frees a dead node's ports, within about 5 s (#981). The software has done this since the probe of `SHM-K7`. |
| 2026-12-22 | FSR-13 clause 2: a subscriber with a wake-up pending needs no second one (#981). The software has always done this. |
