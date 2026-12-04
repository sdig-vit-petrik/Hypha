# Failure analysis

The failure modes of hypha as a software element, what hypha does about each, and
what the integrator must do about the rest. One author wrote it; nobody else has
reviewed it. Section 6 is what an integrator needs to use hypha in a safety function:
the claim, the certification scope (§6.6) and the C functions a safety function may
call (§6.7).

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
  requirement and a test. Each failure mode of class C, R or F has a safety requirement
  (class SR); [traceability.md](traceability.md) lists them. A row marked *not analysed* is an open item of section 5.
- Systematic faults of hypha itself, of the compiler and of the dependencies are
  not failure modes of a function and are not analysed here. What hypha requires of
  its dependencies is in [dependency-assessment.md](dependency-assessment.md).
- The Linux kernel is pre-existing software with no safety certificate. IEC 61508-3
  7.4.2.12 allows an item to rely on it when its failures are detected or cannot cause
  harm. Section 3.7 analyses each kernel service the item calls on Linux.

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
| FM-12 | Wrong message definition | Publisher and subscriber built from different definitions | Each definition is its own stream of the topic: no frame of another definition is delivered. `hypha topic list -v` and `hypha top` name the definitions published on the topic from their own listing of the bus. A log line comes only while the subscriber's own stream has no publisher port, after its no-publisher delay (5 s in C++), and at most once in 10 s: none with a delay of 0, none while a port that a crashed publisher of the own stream left is not yet reclaimed. The verdict says what the data says: `NeverArrived` before a first frame, `Stale` after the silence limit, `Usable` on the last old value for an input without a limit. A frame that names another definition than its stream is refused and counted (`schema_mismatch`). | FSR-05; `cxx:test_typed_schema_identity`, `cxx:test_topic_overloading`, `hypha_ffi/subscriber_no_publisher_warning` | C | |
| FM-13 | Repetition | Transport fault | A sequence equal to the last accepted one of that publisher is refused and counted. | FSR-10; `hypha_wire/sequence_validator` | C | |
| FM-14 | Wrong order | Transport fault | A sequence older than the last accepted one is refused and counted. | FSR-10; `hypha_wire/sequence_validator` | C | |
| FM-15 | Loss | The reader's queue overflowed; a refused send | The next frame is accepted and the skipped sequence numbers are counted (`missingSequences()`). The lost data is not recovered. | FSR-10; `hypha_sdk/subscriber_missing_sequences` | R | AoU-04, AoU-07 |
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

### 3.4 Processes and resources

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-40 | A process dies | Crash, kill, abort (FM-35), SIGBUS (FM-50) | No surviving node fails, loses data or has a publish refused. The dead node keeps its ports until a node of the same name starts. A frame it had on loan and not sent never arrives and is not counted as lost. Killed between two sends of one step, it has sent the first output of that step and not the second; both inputs of a consumer then go `Stale` after their silence limit. | FSR-27; `hypha_node/peer_kill_isolation`, `hypha_iceoryx2/stale_resource_reclaim` | F | AoU-01, AoU-16 |
| FM-41 | A process restarts for ever | A fault that returns at every start | Outside the item. hypha's own launcher gives up after repeated restarts, and it is a tool. | — | U | AoU-16 |
| FM-42 | Two nodes take one name | Deployment error | The second node is refused while the first is alive. | `hypha_sdk/node_identity` | C | |
| FM-43 | Nodes start in another order | Deployment, restart | No effect on what connects. | FSR-25; `hypha_iceoryx2/start_order_matrix` | C | |
| FM-50 | The shared-memory volume is full | Volume too small; FM-03 | The writer is killed by SIGBUS, with a line that names the cause. It can be any node of the domain, the safety-related one included. | `hypha_sys/bus_error_line`; `containerized-deployment.md` §3 | F | AoU-06 |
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
| FM-70 | A parameter is missing, malformed or unknown | Configuration error | Node creation fails with an explicit error. | FSR-18; `hypha_core/parameters` | C at start | |
| FM-71 | Application and library have different ABI revisions | Deployment of mixed builds | Refused before any other call. | `cxx:abi_revision_mismatch_is_refused` | C at start | |
| FM-72 | Two hypha versions in one domain | Rolling update | A frame of another format is refused (FM-11). Other effects are *not analysed*. | — | U | AoU-19, open item O-3 |
| FM-73 | A node is in the wrong domain, or uses a wrong topic name | Configuration error | An invalid domain name is an error. A valid wrong name connects to nothing: the input stays `NeverArrived`, and a subscriber without a publisher is logged. | FSR-40; `hypha_ffi/subscriber_no_publisher_warning` | R | AoU-02 |
| FM-74 | A tool acts in the domain of a safety function | `hypha play`, the bridge, a publishing tool started by mistake | It can publish on any topic (FM-20) and uses CPU and shared memory of the host. | — | U | AoU-13 |
| FM-80 | Logging delays a thread | A slow or full disk; logging is synchronous | The thread that logs waits for the write. Repeated lines are throttled. | FSR-36 | U | AoU-20 |

### 3.7 Kernel services (Linux)

The services below are those the item calls on Linux, through `hypha_sys`, `hypha_shm`,
`hypha_time` and `hypha_log`. The calls `getrlimit`, `setrlimit` and `timerfd` serve
only the iceoryx2 backend, which the item does not use on Linux. Process scheduling
(`setpriority`, `sched_setscheduler`, `sched_setaffinity`), the parent-death signal and
the read-only map of a recording serve the tools, which are outside the item.

| Service | Calls | Use | When |
|---|---|---|---|
| Domain files | `mkdir`, `open`, `ftruncate`, `unlink`, `readdir`, `stat` | The domain directory (mode 0700); segments, node files, schema records (mode 0600); the owner check of the directory | Start-up, graph change |
| Reservation | `posix_fallocate` | The control part of a segment at creation; a payload slot at its first loan, or every slot at creation with `HYPHA_BOUNDED_MEMORY=1` | Start-up, first loan of a slot |
| Shared mappings | `mmap` (`MAP_SHARED`), `munmap` | The control part, read-write in every port; the payload, read-write in the publisher and `PROT_READ` in subscribers | Start-up; each data access is a memory access |
| File locks | `flock` | `registry.lock` for every change of a domain's tables, waited for at most 2 s; `nodes/<id>.node`, held for a node's life, is its liveness | Start-up, graph change, discovery |
| Wake-ups | `AF_UNIX` datagram socket: `bind`, `sendto`, `recv` | One socket for each `WaitSet`; one byte for each wake-up | Each send to an event-driven subscriber |
| Timed wait | `ppoll` | The wait of a `WaitSet` until its earliest deadline, its next tick or the 1 s backstop | Each turn |
| Monotonic clock | `clock_gettime(CLOCK_MONOTONIC)` | Send times, ages, deadlines, periods | Each send, receive and turn |
| Free space | `statvfs` | A warning at open when a full pool does not fit in `/dev/shm` | Start-up |
| Signals | `sigaction` | SIGINT and SIGTERM stop the nodes; SIGBUS writes a line that names a full `/dev/shm` | Start-up; delivery at any time |
| Console | `fstat`, `send` (`MSG_DONTWAIT`), `open` (`O_NONBLOCK`), `write` | Log lines to standard error without waiting | Each log line |
| Scheduling and memory | No call: the scheduler, page faults and the heap | The CPU time of each thread; the memory of the process | Always |

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-90 | A file operation fails | `/dev/shm` missing, full or not writable; too many open files | The node, port or `WaitSet` is not created, and the cause is logged. | — | C at start | |
| FM-91 | The domain directory belongs to another user | Two users or a container with another UID share `/dev/shm` | Refused at open; the log names the directory's owner and the process's UID. | — | C at start | AoU-12 |
| FM-92 | A file of a running domain is removed or truncated | An operator or another process of the UID | A removed file stays mapped by its users, but a new port cannot find it: its inputs stay `NeverArrived` (FM-73). A reader of a truncated segment ends with SIGBUS. | — | U | AoU-12, AoU-13 |
| FM-93 | No space for a reservation | `/dev/shm` full; FM-03 | The creation, or the first loan of the slot, returns `ResourceLimit` and the log names the topic and the size. No write can raise SIGBUS (SHM-D1). With `HYPHA_BOUNDED_MEMORY=1` each slot is reserved at creation. FM-50 describes the iceoryx2 backend. | `hypha_shm/shm_capacity`, `hypha_shm/bounded_memory` | R (C at start when bounded) | AoU-05, AoU-06 |
| FM-94 | A reservation succeeds without its pages | `/dev/shm` is not a tmpfs; kernel defect | A later write raises SIGBUS. The handler writes one line and the writer ends. | `hypha_sys/bus_error_line` | F | AoU-23 |
| FM-95 | An access to a mapping waits for a page | A swapped-out page; the first touch of a slot | The thread waits for the kernel. The delay shows as FM-16, FM-32 or FM-33. | — | R (cycle input, period), U (plain subscriber) | AoU-24 |
| FM-96 | A mapping shows wrong bytes | Memory fault; kernel defect; a stray write | In a frame, the CRC refuses it (FM-10). In the slot masks, rings and tables, nothing detects it (FM-23). | `hypha_core/frame_validation` | C (frame), U (control part) | AoU-09, O-1 |
| FM-97 | A subscriber writes into a payload | A defect in the subscriber's process | The payload is mapped `PROT_READ` in a subscriber (SHM-D2): the write faults and ends that subscriber (FM-40). The publisher and the other subscribers keep working. A process that maps the file writable on its own is not stopped. | — | F (subscriber) | AoU-12 |
| FM-98 | The registry lock is not granted | Its holder is stopped, hangs or is traced | The waiter gives up after 2 s. The open or graph change fails with backend code 20 and a log line. The data path takes no lock. | — | R | AoU-16 |
| FM-99 | A node's file lock outlives it, or is lost while it lives | Kernel defect; `/dev/shm` is not local | A dead node seen alive keeps its ports and slots until a node of its name starts (FM-40, FM-01). A live node seen dead can be reclaimed by a second node of its name, and FM-42 fails. | `hypha_shm` unit test `an_unlocked_node_file_is_a_dead_node` | U | AoU-23 |
| FM-100 | A wake-up fails | The `WaitSet`'s socket is gone; the send fails | Counted (`transport.failed_notifications`). The sample stays in the ring. The reader takes it at its next wake-up, at the latest at the 1 s backstop of its wait. | `hypha_shm/waitset_wake_cadence` | R | AoU-21 |
| FM-101 | A wake-up is lost silently or arrives late | Kernel defect; load | The reader takes the sample at its next wake-up, at the latest at the 1 s backstop. A cycle input is `Stale` past its `silence_ms`. | — | R (cycle input), U (callback, up to 1 s late) | AoU-21 |
| FM-102 | The `WaitSet`'s socket cannot be bound | `/dev/shm` full or not writable | The `WaitSet` is not created (backend code 32). | — | C at start | |
| FM-103 | The wait fails | `ppoll` returns an error other than `EINTR` | The run ends with backend code 34 and a log line, and returns the failure. A signal (`EINTR`) only starts the next turn. | — | R | AoU-04 |
| FM-104 | The wait ends late | Scheduling; interrupts; timer slack, 50 µs by default for a thread that is not real-time | A missed tick is counted (FM-33). A late input is judged by its age (FM-16). | `hypha_shm/waitset_timed_wake` | R | AoU-25 |
| FM-105 | The wait never ends | Kernel defect; the thread is stopped | As FM-31. | — | U | AoU-01 |
| FM-106 | The monotonic clock jumps forward or runs fast | Clock-source defect; NTP slew (at most 0.05 %) | Ages grow early: inputs turn `Stale`, and periods are counted as missed. | — | R | AoU-26 |
| FM-107 | The monotonic clock stops or runs slow | Clock-source defect; the host suspends (`CLOCK_MONOTONIC` stops in suspend) | Ages do not grow: an old input stays `Usable`. Timers run late without a count. | — | U | AoU-01, AoU-26 |
| FM-108 | SIGINT or SIGTERM does not stop a node | The application blocks the signal or replaces the handler | The node runs on until a supervisor ends it (FM-40). | — | U | AoU-16 |
| FM-109 | Another process signals or traces a node | A process of the domain's UID, or root | SIGSTOP or a tracer acts as FM-31; SIGKILL as FM-40. | — | U | AoU-12 |
| FM-110 | Standard error is not read | A full pipe or socket | The line is dropped and counted. The next line written says how many were lost. The thread does not wait. | `hypha_log/console_nonblocking` | R | |
| FM-111 | A thread gets no CPU in time | Priority; other work on the CPU; real-time throttling; interrupts | As FM-32 and FM-33: counted, no deadline guaranteed. | — | R | AoU-01, AoU-25 |
| FM-112 | The kernel ends a process for want of memory | The host runs out of memory; the OOM killer | As FM-40. The process it ends can be the safety-related one. | — | F | AoU-27, O-2 |

### 3.8 Freedom from interference between processes

- Process isolation: the kernel keeps each process's private memory out of reach of
  other processes. A fault of one node reaches another only through the domain's files,
  a signal, a tracer, or the CPU and memory they share.
- The domain's files: each file is mode 0600 in a directory of mode 0700, and a domain
  directory owned by another UID or GID is refused (FM-91). Every process of the
  dedicated UID (§2.2), and root, can still write any file of the domain, signal its
  processes and trace them (FM-92, FM-109). AoU-12 covers this.
- Payloads: a subscriber maps each payload `PROT_READ` (SHM-D2), so a stray write in a
  subscriber ends that subscriber and cannot change what other readers see (FM-97).
  The control part is writable by every port of the stream (FM-96, O-1).
- Time: hypha creates no thread and sets no priority (§2.4). The scheduler shares the
  CPU between processes; AoU-25 makes the safety-related threads win. A late thread is
  counted (FM-104, FM-111), not prevented.
- Resources: `/dev/shm` and memory are shared by every process of the host (FM-93,
  FM-112). AoU-06 and AoU-27 bound them.
- What the kernel fails to do and hypha cannot detect rests on AoU-23: the watchdog and
  safe state of AoU-01 outside hypha remain the last measure.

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
| AoU-12 | Only hypha processes of one system run under the domain's UID, and nothing else can open its shared memory. No process outside the system runs as root. |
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
| AoU-23 | The integrator accepts the Linux kernel as pre-existing software (IEC 61508-3 7.4.2.12) for the failures of section 3.7 classed U. Operation uses the kernel build the system was validated on. `/dev/shm` is a local tmpfs. The kernel has `CONFIG_SHMEM`, `CONFIG_TMPFS`, `CONFIG_FILE_LOCKING`, `CONFIG_UNIX` and `CONFIG_HIGH_RES_TIMERS`. |
| AoU-24 | The host has no swap, or each safety-related process calls `mlockall(MCL_CURRENT \| MCL_FUTURE)` before it creates a node. A system that must not wait for a page in operation also sets `HYPHA_BOUNDED_MEMORY=1`. |
| AoU-25 | On the aarch64 target the kernel is built with `PREEMPT_RT`. The safety-related threads run under `SCHED_FIFO` or `SCHED_RR`, above all work of lower integrity, on CPUs the integrator chooses. The integrator sets the real-time throttling (`kernel.sched_rt_runtime_us`) by analysis. |
| AoU-26 | The host does not suspend in operation. Its clock source keeps `CLOCK_MONOTONIC` within the rate tolerance of the safety function. |
| AoU-27 | The host cannot run out of memory in operation, or the safety-related processes are exempt from the OOM killer (`oom_score_adj` of -1000) and memory cgroups limit the other processes. |

## 5. Open items

| ID | Item | From |
|---|---|---|
| O-1 | The effect of damage to the transport's shared control state on a surviving node: can it block, crash or deliver wrong data past the frame checks? On Linux this is the control part of `hypha_shm` (slot masks, rings, tables; FM-96). It is argued, not tested (§6.6): no test injects the damage, and none is planned, since #12 was closed as not planned on 2026-11-29. The connection and discovery segments of iceoryx2 (FM-23) are not on the Linux target. The item stays open for a system that must keep running through a transport fault. | FM-23, FM-96 |
| O-2 | Behaviour when allocation fails, in the library and in the C++ SDK. | FM-53 |
| O-3 | Behaviour of two hypha versions in one domain beyond the frame format: service creation, discovery, limits. | FM-72 |
| O-4 | Closed 2026-11-25. The two kill cases, a publisher with an unsent loan and a kill between two sends of one step, are tested (`hypha_node/peer_kill_isolation`). The second is a peer that reproduces a cycle's emission on the bus: a cycle itself offers no point to kill it between two sends. | FM-40 |
| O-5 | The repository has no test that corrupts shared memory from another process. The frame checks of FM-10 to FM-14 and FM-18 were exercised that way by hand only (`traceability.md`, FSR-10). | 3.2 |
| O-6 | Failure modes of the C++ SDK layer on its own (decoding, the parameter views) are not broken down here. | 1 |
| O-8 | Closed 2026-11-20. Destroying a started cycle node from a callback of the running `WaitSet` leaked about 84 kB: the handle of an input source was refused during a run although its cycle still owned the source, and the C++ SDK then dropped it. The handle of a bound source is now released at any time (`hypha_ffi/waitset_cross_thread_refusals`). | Sanitizer run |
| O-9 | Closed 2026-11-20 as false reports. ThreadSanitizer reported two data races on memory allocated inside the library; both blocks are guarded by a mutex in safe Rust, which the sanitizer cannot see because the library is not instrumented. `scripts/tsan-suppressions.txt` ignores calls made from inside the library. Open: no ThreadSanitizer run with an instrumented Rust build exists. | Sanitizer run |
| O-7 | This analysis has one author. It needs a review by a second person and by an integrator with a real hazard list. | 1 |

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
| Platform | Linux on amd64 or arm64, one host ([release-policy.md](release-policy.md) §3), with a kernel set up as AoU-23 to AoU-27 state |
| Function | Publish-subscribe communication between processes of one host over shared memory, with a checked frame around each message; periodic and triggered cycles with supervised inputs; timers; node parameters |
| Not in the item | The tools (`hypha topic`, `record`, `play`, `launch` and the others), the ROS 1 bridge, the Foxglove adapter, simulated time and replay, the Rust SDK of the tools, the examples |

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

What an assessment of hypha for a claim above SIL 0 would cover, on the Linux target.
No such assessment exists.

| | |
|---|---|
| In scope | Every crate of hypha linked into `libhypha_ffi` on Linux. The checks are in `hypha_wire` (the frame and its CRC-32C, computed in-tree), `hypha_time`, `hypha_core` and `hypha_cycle` (capture, verdict, supervision). The rest carries them: `hypha_node`, `hypha_shm`, `hypha_sys`, `hypha_ffi`, `hypha_log`, `hypha_msgdef`, `hypha_msgs`, and `hypha_replay` outside the vehicle build. The parameter-file parser (`toml` and the crates it pulls in) while it is linked. The C++ SDK of §6.1 |
| Not linked on Linux | iceoryx2 and the crates it pulls in: `hypha_node` uses it on macOS and Windows only ([dependency-assessment.md](dependency-assessment.md) §2) |
| Pre-existing, not assessed by this project | The Linux kernel (§3.7, AoU-23); the Rust `std` and the compiler; the `libc` crate; the C++ runtime ([dependency-assessment.md](dependency-assessment.md) §4) |

The argument is fail-stop:

- A fault in the item or the kernel that the checks do not catch is treated as a failure
  of the node: it may hang, crash or stop.
- The system then reaches its safe state by the watchdog outside the hypha processes
  (AoU-01). No message from hypha is needed for that.

Memory isolation (TR-11 for `hypha_shm`, [dependency-assessment.md](dependency-assessment.md)
§3). This is the decision on TR-11: it is argued, and no fault-injection test is planned.

- `hypha_shm` forbids `unsafe`. It reaches shared memory only through `hypha_sys`, which
  hands out 64-bit atomics and initialized bytes, each view checked against its mapping
  (`docs/design/shm-transport.md` §8).
- Any value in a shared mapping is therefore a valid value to the code that reads it. A
  damaged control part can give a wrong slot, a lost sample or a fault that ends the
  process (NFR-09). It cannot write outside the mapping into the memory of the process.
- A wrong frame that this delivers is refused by the frame checks (FM-96). A lost one
  shows as a gap, a `Stale` input or silence.
- Not covered: the `unsafe` code of `hypha_sys` and `hypha_ffi` itself, which no second
  person has reviewed; and TR-12, a bounded time for every call, for which the argument
  rests on AoU-01 alone.

The limit: the checks run in the same process and address space as the transport, the
log engine and the rest of the item. The argument holds only where stopping is safe. A
system that must keep running through a transport fault needs more (O-1).

### 6.7 The safety subset

The C functions a safety function may call. Every function of `hypha/hypha_ffi.h` has one
mark: `subset`, or `not needed`. `scripts/check-features.sh` (run by `./check.sh`) fails
when a function has no mark or two, or when a marked function no longer exists.

| Area | Mark | Functions |
|---|---|---|
| ABI revision and status text | subset | `hypha_abi_revision` `hypha_last_error` |
| Time | subset | `hypha_clock_now_nanos` `hypha_clock_steady_now_nanos` `hypha_clock_is_sim_time` |
| Node | subset | `hypha_node_create` `hypha_node_destroy` `hypha_node_name` `hypha_node_ok` `hypha_node_shutdown` `hypha_node_state` `hypha_topic_validate_public_name` |
| Publisher and loans | subset | `hypha_publish_with_qos` `hypha_publisher_destroy` `hypha_publisher_subscriber_count` `hypha_publisher_loan_frame` `hypha_publisher_reserve_frame` `hypha_loan_shrink` `hypha_loan_send` `hypha_loan_drop` |
| Subscriber | subset | `hypha_subscribe_typed` `hypha_subscriber_counters` `hypha_subscriber_missing_sequences` `hypha_subscriber_topic` `hypha_subscriber_destroy` |
| WaitSet | subset | `hypha_node_default_waitset` `hypha_waitset_attach` `hypha_waitset_detach` `hypha_waitset_run` `hypha_waitset_request_stop` `hypha_waitset_request_failure` |
| Cycle registration | subset | `hypha_cycle_create` `hypha_cycle_bind_input` `hypha_cycle_bind_input_supervision` `hypha_cycle_bind_output` `hypha_cycle_set_trigger` `hypha_cycle_commit` `hypha_cycle_destroy` `hypha_input_source_create` `hypha_input_source_destroy` |
| Cycle step: inputs | subset | `hypha_cycle_image_sample` `hypha_cycle_image_held` `hypha_cycle_image_alive` `hypha_cycle_image_binding` `hypha_cycle_image_reject_sample` |
| Cycle step: outputs | subset | `hypha_cycle_emission_reserve` `hypha_cycle_emission_commit` `hypha_cycle_emission_set_deadline` `hypha_cycle_emission_lend` `hypha_cycle_emission_send` `hypha_cycle_emission_return` |
| Cycle health | subset | `hypha_cycle_health` `hypha_cycle_binding` |
| Simulated clock and replay | not needed | `hypha_clock_enable_sim_time` `hypha_clock_disable_sim_time` `hypha_clock_set_sim_time` `hypha_clock_advance_sim_time` `hypha_cycle_set_clock_driver` `hypha_cycle_expect_participant` |
| Parameter file | not needed | `hypha_config_create` `hypha_config_destroy` `hypha_node_config` `hypha_config_unread_keys` `hypha_config_key_hint` `hypha_config_ignore` `hypha_config_resolve_key` `hypha_config_value` `hypha_config_list_len` `hypha_config_list_value` `hypha_param_topic` `hypha_param_validate_number` `hypha_param_validate_nonempty` `hypha_cycle_set_class_based` |
| Discovery and reported checks | not needed | `hypha_list_nodes` `hypha_list_topics` `hypha_node_set_checks` |
| Log engine | not needed | `hypha_log_module_register` `hypha_log_enabled` `hypha_log_write` |
| Headless step cycle (test harness) | not needed | `hypha_step_cycle_create` `hypha_step_cycle_destroy` `hypha_step_cycle_bind_input` `hypha_step_cycle_bind_output` `hypha_step_cycle_step` `hypha_step_cycle_sent_outputs` `hypha_step_cycle_deadline` `hypha_step_cycle_input_silence` `hypha_step_cycle_deliver_input` `hypha_step_cycle_set_input` |

Notes on the marks:

- `hypha_clock_is_sim_time` is in the subset so that an application can check AoU-17 at
  start.
- `hypha_node_state` is in the subset because AoU-04 needs the state of the node.
- A safety function calls `hypha_node_create` with a null `config` and no parameter file.
  It sets the limits of a supervised input in code, with
  `hypha_cycle_bind_input_supervision`.

What the subset does not show:

- It limits what the application calls, not what the library runs. A subset call still
  runs code of the areas marked `not needed`: `hypha_node_create` installs the log
  engine and reads the simulated-time setting. That code stays in scope (§6.6).
- It is a list of C functions. The C++ SDK is not inside it: `libhypha.a` calls
  `hypha_config_create` at start, and its logging headers call the `hypha_log_*`
  functions.
- `not needed` says a safety function can do without a function, not that applications
  do not use it ([usage-evidence.md](usage-evidence.md)).
