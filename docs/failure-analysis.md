# Failure analysis

The failure modes of hypha as a software element, what hypha does about each, and
what the integrator must do about the rest. One author wrote it; nobody else has
reviewed it. What an integrator needs to use hypha in a safety function is in
[safety-manual.md](safety-manual.md).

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
| U | Undetected by hypha. An assumption of use ([safety-manual.md](safety-manual.md) §7) must cover it. |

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
| FM-01 | No free sample for a publish | The publisher's callers hold all its loans. Readers cannot cause it: a port owns a slot for each sample a subscriber may queue or borrow, and a subscriber that holds more is expelled (FM-126) | The call returns `PoolExhausted` at once and never blocks; full rings evict (`SHM-R5`). In a cycle the run fails. | FSR-06, SHM-R5; `hypha_ffi/publisher_payload_capacity`, `hypha_ffi/cycle_emission`, `hypha_shm` `fault_tests` (`corruption`, `kill`) | R | AoU-05 |
| FM-02 | Message larger than the topic's limit | Wrong sizing | The publish is refused. In a cycle the iteration fails and sends nothing. | FSR-06, NFR-12; `hypha_shm/payload_capacity` | R | AoU-05 |
| FM-03 | Memory of a topic grows | A publisher of a variable-size message without a payload limit | The slots grow in powers of two, a chunk a class. Nothing compares it with the volume. Ends as FM-50. | NFR-05 holds for bounded topics only | U | AoU-06 |
| FM-04 | Wrong content is sent with a valid checksum | The application filled the loan wrongly, or a second thread of the publisher changed it before the send | The checksum is computed at the send over what the loan holds. | `architecture.md` §3.4 | U | AoU-10 |
| FM-05 | Part of the outputs of one step is sent | The transport fails between two sends of a cycle step | The run fails. The outputs already sent are not withdrawn. | `execution-model.md` §6.3 | R | AoU-11 |
| FM-06 | A step produces no valid output | The step throws, or an output fails validation | No output of that step is sent: every staged message is checked before the first send. The iteration fails. | FSR-38; `cxx:test_cycle_step_faults` | C | AoU-01 |

### 3.2 The channel

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-10 | Corruption | Memory fault, a stray write into shared memory | The CRC-32C over header and payload fails; the frame is refused and counted (`corrupt_payload`). A corruption passes with a probability of about 2^-32. | FSR-09, FSR-10; `hypha_core/frame_validation`, `hypha_shm` `fault_tests` (`kill`, `churn`); `hypha_shm` `fault_tests::corruption_process` (`frames_damaged_from_another_process_are_refused_and_counted`), from another process | C | AoU-09 |
| FM-11 | Truncated or unknown frame | A peer of another version; a damaged header | Refused and counted (`invalid_frame`). | FSR-10; `hypha_core/frame_validation`; `hypha_shm` `fault_tests::corruption_process` (`frames_damaged_from_another_process_are_refused_and_counted`), from another process | C | |
| FM-12 | Wrong message definition | Publisher and subscriber built from different definitions | Each definition is its own stream of the topic: no frame of another definition is delivered. `hypha topic list -v` and `hypha top` name the definitions published on the topic from their own listing of the bus. A log line comes only while the subscriber's own stream has no publisher port, after its no-publisher delay (5 s in C++), and at most once in 10 s: none with a delay of 0, none while a port that a crashed publisher of the own stream left is not yet reclaimed. The verdict says what the data says: `NeverArrived` before a first frame, `Stale` after the silence limit, `Usable` on the last old value for an input without a limit. A frame that names another definition than its stream is refused and counted (`schema_mismatch`). | FSR-05; `cxx:test_typed_schema_identity`, `cxx:test_topic_overloading`, `hypha_ffi/subscriber_no_publisher_warning` | C | |
| FM-13 | Repetition | Transport fault | A sequence equal to the last accepted one of that publisher is refused and counted. A ring entry is taken once (`SHM-R1`). | FSR-10, SHM-R1; `hypha_wire/sequence_validator`, `scripts/loom.sh`, `hypha_shm` `fault_tests::corruption`, `fault_tests::corruption_process` (a repetition written by another process) | C | |
| FM-14 | Wrong order | Transport fault | A sequence older than the last accepted one is refused and counted. One FIFO ring serves each (publisher, subscriber) pair for the port's whole life; growth adds chunks and moves no ring. | FSR-10; `hypha_wire/sequence_validator`, `scripts/loom.sh`, `hypha_shm` `fault_tests::churn`, `fault_tests::chunks_process` (T1, T5) | C | |
| FM-15 | Loss | The reader's queue overflowed; a refused send | The next frame is accepted and the skipped sequence numbers are counted (`loss.sequence`, `missingSequences()`). The ring drop counter (`SHM-R4`) counts evictions; a publisher that leaves, or dies and is reclaimed by a probe (`SHM-K7`, within about 5 s of its death), before a subscriber mapped the chunk of a queued frame takes that frame with it, uncounted (#616); the no-publisher warning and the input's silence limit report it; a subscriber that cannot map a chunk loses what its ring evicts meanwhile (FM-115). The lost data is not recovered. | FSR-10, SHM-R4; `hypha_sdk/subscriber_missing_sequences`, `hypha_shm` `fault_tests::churn` | R | AoU-04, AoU-07 |
| FM-16 | Delay | Load, scheduling | A cycle input older than its `silence_ms` is `Stale` and not usable; the age rejection is counted. A plain subscriber has no age limit. | FSR-10, FSR-11; `hypha_cycle/input_verdict`, `hypha_cycle/input_supervision` | R (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-17 | The sender is silent | The sender crashed, hangs or was never started | A cycle input turns `Stale` after `silence_ms`, or stays `NeverArrived`. A plain subscriber sees nothing. | FSR-11, FSR-39; `hypha_cycle/input_supervision` | R (cycle input), U (plain subscriber) | AoU-01, AoU-02 |
| FM-18 | Send time in the future | Corrupted time field | The transport no longer judges send time and accepts the frame. A cycle input that reads a stamp later than its capture clock treats it as not usable (`Stale`) and does not deliver it (`value_usable_within`). A plain subscriber has no age limit and reads such a frame with an age of 0. | FSR-10; `hypha_cycle/input_verdict` | R (cycle input), U (plain subscriber) | AoU-02 |
| FM-19 | A relay sends, its source is dead | A driver, bridge or gateway repeats its last value | Not visible in the frame. With a life sign declared (`setAlive`, `stagnation_ms`) the input turns stagnant. | FSR-39; `cxx:test_input_supervision` | R when declared, else U | AoU-08 |
| FM-20a | Wrong address: a frame reaches a subscriber of another topic | Transport fault, damaged connection state | Refused and counted (`corrupt_payload`): the CRC starts from the code of the topic. Two topic names share a code with a probability of 2^-32. | FSR-10; `hypha_wire/frame`, `hypha_core/frame_validation` | C | |
| FM-20 | Insertion, masquerade | Another process of the domain publishes the same message type on the topic; a tool; a misconfigured topic name | Accepted. Nothing binds a frame to its sender. | `communication-integrity.md` §5 | U | AoU-12, AoU-13 |
| FM-21 | Change after the check | A write into the publisher's segment while the reader uses the sample (delivery is zero-copy) | Not detected. A cycle input copies the payload right after the check. | `architecture.md` §3.4 | U | AoU-12, AoU-10 |
| FM-22 | Loss or error before the first frame of a publisher | Start-up, restart of a publisher | The first frame of a publisher is accepted as it is. A restarted publisher is a new publisher with a new sequence. Unlatched samples sent before a subscriber was created are dropped by `FLAG_LATCHED` and send time (`is_unlatched_history` in `hypha_core::port::stream`; `hypha_shm/latch_history`). | `communication-integrity.md` §3 | U | AoU-14 |
| FM-23 | Damage to the transport's own shared state | A stray write into the control part of a segment, which every participant can write | `hypha_shm` forbids `unsafe`, `hypha_sys` views are bounds-checked, shared memory is never handed out as Rust-owned memory, and every data-path loop is bounded by the ring depth or pool size (`SHM-R5`). A stray write into the rings, masks or tables cannot corrupt the node's own memory, panic or hang ([safety-manual.md](safety-manual.md) §2), but can lose samples or refuse sends or subscribes (FM-96, O-1). A write into a subscriber's own region costs that subscriber alone (FM-126). | SHM-R5; `hypha_shm` `fault_tests::corruption`; `fault_tests::corruption_process` (`control_words_written_from_another_process_cost_samples_never_the_survivor`), the same rows written by another process | U | AoU-28, open item O-1 |
| FM-24 | A sample's wake notification is lost or fails | `notify()` fails after the send; a transport fault | The sample is in the reader's queue, but nothing polls the queue: it is read at the next notification of its topic. A failed `notify()` is logged and counted (`hypha_shm::failed_notifications`); a notification lost silently is not. A cycle input reports the silent topic as `Stale` after its `silence_ms`. | FSR-13; `hypha_shm/waitset_wake_cadence` | R (cycle input, failed `notify()`), U (callback subscription, silent loss) | AoU-21 |

### 3.3 Receiving and execution

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-30 | A callback throws | Application defect | The C++ SDK catches it, logs it and fails the run with `Panic` (7). A caller of the pull ABI chooses with the status it gives `hypha_waitset_done` whether the run goes on or fails. A cycle step's failure counts in `Cycle::health()`. | NFR-09; `hypha_node/runtime` (`waitset_runs`), `cxx:test_callback_failure` | R | AoU-04 |
| FM-31 | A callback never returns | Application defect, a blocking call | Every callback, timer and cycle of that `WaitSet` stops, and so does the node's `~/state`. Nothing inside the process notices: hypha creates no thread. Other nodes see FM-17. | FSR-14; `execution-model.md` §6.3 | U in the process | AoU-01 |
| FM-32 | A callback is late | Another callback of the same `WaitSet` runs long; a burst on another topic | Dispatch is bounded per turn, so one busy topic cannot starve the rest; a slow callback is counted and logged. No deadline is guaranteed. | `hypha_core/dispatch_batch_turn`; `execution-model.md` §5, §6.2 | R | AoU-01, AoU-15 |
| FM-33 | A timer or cycle period is missed | Overload, scheduling | The miss is counted (`Timer::missedCount()`, `CycleTime::missed`). The period is not made up. | FSR-15; `hypha_time/cadence_policies` | R | AoU-01, AoU-04 |
| FM-34 | More input than a step takes | A publisher faster than the cycle | The oldest pending samples are discarded and counted; the newest are examined. | NFR-05; `hypha_cycle/cycle_history`; the measurement `overload` counts every loss of slow readers on the bus (not yet evidence: no run on Linux) | R | AoU-07 |
| FM-35 | Internal fault of the library | A defect in hypha or a dependency | The process aborts. No status is returned; destructors and log flushes do not run. Other nodes see FM-17. | NFR-09; `architecture.md` §3.3 | F | AoU-01 |
| FM-36 | A stale or absent value is used as current | Application reads the value without the verdict | A read of a stale or absent cycle input reports "unavailable"; the last value is reachable only through `lastKnown()`. A plain subscriber gives no verdict. | FSR-11; `hypha_cycle/input_verdict`, `cxx:test_input_supervision` | C (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-37 | Two threads use one `WaitSet` at once | The application starts a run, or a call, while another of its threads is inside a call or a run on that `WaitSet` | Each call and each run claims the `WaitSet` with one compare-and-swap of its owner and releases it when it returns (#83). Whichever comes second, a call during a run or a run during a call, is refused with `InvalidState` and changes nothing. | `interface-specification.md` (Threading), `HyphaWaitSet` (C header); `hypha_node/runtime` (`waitset_refusals`), `hypha_ffi/waitset_claim` | R | AoU-22 |

### 3.4 Processes and resources

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-40 | A process dies | Crash, kill, abort (FM-35), SIGBUS (FM-50) | No surviving node fails, loses data or has a publish refused. The dead node keeps its ports until a node of the same name starts, another node adds a port to the same stream, or an endpoint of the stream probes it (`SHM-K7`, within about 5 s while it runs a `WaitSet`, sends or receives); a full table never refuses a live node for a dead one. When a subscriber's probe reclaims a dead publisher, the frames still queued from it in chunks the subscriber had not mapped are dropped, uncounted (another subscriber's reclaim can unlink such a chunk too); the no-publisher warning and the input's silence limit report the source's loss. `SHM-P2` and `SHM-P4` free every slot of a dead subscriber, and a held sample outlives its unlinked segment without raising SIGBUS (`SHM-D1`). A frame it had on loan and not sent never arrives and is not counted as lost. Killed between two sends of one step, it has sent the first output of that step and not the second; both inputs of a consumer then go `Stale` after their silence limit. | FSR-27, SHM-P2, SHM-P4, SHM-D1; `hypha_sdk/peer_kill_isolation`, `hypha_shm` `fault_tests` (`kill`, `churn`), `scripts/loom.sh` | F | AoU-01, AoU-16 |
| FM-41 | A process restarts for ever | A fault that returns at every start | Outside the item. hypha's own launcher gives up after repeated restarts, and it is a tool. | — | U | AoU-16 |
| FM-42 | Two nodes take one name | Deployment error | The second node is refused while the first is alive. | `hypha_sdk/node_identity` | C | |
| FM-127 | A node's process forks and does not `exec` | An application forks a worker, or turns into a daemon, after it created a node | The copy holds the lock of the node's file and every mapping of the domain. While a copy lives, the node counts as alive after its process died. Its ports and slots stay (FM-40). A new node of its name is refused with `InvalidState` and an error line (FM-42), so a restart fails until the copy ends. Its subscribers see the silence as of any dead sender (FM-17). A stray write of the copy reaches the domain (FM-23). A copy that uses the node's endpoints works on a copy of the node's private state, and both processes then write the same slots and rings (FM-23). hypha installs no fork handler: one that gave up the lock in the copy would turn a daemon, which lives on in the copy, into a live node seen dead (FM-99). A fork followed by `exec` has no effect: the descriptors are close-on-exec, and `exec` drops the mappings. | shm-transport §5.1 | U | AoU-31 |
| FM-43 | Nodes start in another order | Deployment, restart | No effect on what connects. | FSR-25; `hypha_shm/start_order_matrix` | C | |
| FM-50 | The shared-memory volume is full | Volume too small; FM-03 | The writer is killed by SIGBUS, with a line that names the cause. It can be any node of the domain, the safety-related one included. | `hypha_sys/bus_error_line`; `containerized-deployment.md` §3 | F | AoU-06 |
| FM-51 | Too many publishers or subscribers on a topic | Deployment error; tools attached | The 65th publisher or subscriber is refused at its open (`ResourceLimit`), with a log line that names the topic and the limit of 64. Tools and bridges are ordinary subscribers and count against it. A subscriber that joins makes the publisher add a chunk of its queue and its region (FM-113, FM-114). | `hypha_shm/resource_qos` | C at start | AoU-13 |
| FM-52 | Two nodes need different limits for one topic | Build or configuration mismatch | Cannot occur since #650: every topic has one shape, whatever the start order. A queue above 256 is refused at creation (`InvalidArgument`). | `hypha_shm/stream_shape` | C at start | |
| FM-53 | The process runs out of heap | Leak, growth | `hypha_shm` allocates nothing on the heap on a loan, a send or a receive of an open port; a growth, a graph change, the first mapping of a chunk and the housekeeping a loan or a receive runs (at most once a second, only with a release or a probe due) do (`SHM-D3`). An allocation that fails inside the library aborts the process: the Rust default handler runs and nothing unwinds (`hypha_ffi/allocation_failure`). In the C++ SDK a step's `std::bad_alloc` fails the iteration with `ResourceLimit` (`cxx:test_cycle_step_faults`). | SHM-D3; `hypha_ffi/cycle_emission`, `hypha_ffi/allocation_failure` | U | AoU-29 |
| FM-113 | A publisher cannot grow its port | `/dev/shm` full, a mapping refused (`ENOMEM`, `EAGAIN` under `RLIMIT_MEMLOCK`), `EMFILE`, no free index range, a full chunk table | No send to an admitted subscriber is refused and none of its frames is lost: existing chunks keep serving it. The new subscriber waits (`waiting_publishers`), and the publisher's log names the cause. A unit or a class is placed whole or leaves no file. The publisher warns at the first failure, then once a minute with the count held back, and tries each waiting subscriber again after 1, 2, 4, 8, 16, then every 32 s of steady time, a second after a leave; one info line when it admits again. A class growth that fails fails that loan (`ResourceLimit`). A container's memory limit is not checked: a reservation past it ends a process of the container by the OOM killer (shm-transport §6.5 Sizing a container). | FSR-11; `hypha_shm` `fault_tests::chunks` (T3, T12), `chunks_units`, `chunks_process::t3_tmpfs` (qualification) | R (cycle input), U (plain subscriber) | AoU-24, AoU-27 |
| FM-114 | A subscriber waits for a publisher's admission | FM-113 at its join | The subscriber gets nothing from that publisher and counts no gap before its admission; after 2 s of steady time it warns once, naming the topic and the publisher's node, and logs one line once admitted. An idle publisher in a node with no `WaitSet` has not tried yet; a refused try is in that node's log. `hypha topic list -v` shows `(n waiting)`. | FSR-11; `hypha_shm` `fault_tests::chunks` (T3) | R | AoU-24 |
| FM-115 | A subscriber cannot map a chunk | `RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`, a 32-bit address space | The subscriber does not pop the entry: its receive fails with `ResourceLimit`, one error line, and it tries the mapping again after 1 s of steady time; its ring evicts meanwhile, counted, so the loss shows in `loss.sequence`. Other subscribers are untouched. | FSR-10; `hypha_shm` `subscriber::tests` | R | AoU-24 |
| FM-116 | A subscriber holds its samples forever | An application bug | It pins 2 slots; it alone stops (`BorrowLimit`); the publisher and other subscribers go on. | SHM-P2; `hypha_shm` `fault_tests::chunks` | U | AoU-04 |
| FM-126 | A subscriber's hold bits say more than it was handed | A stray write into its own region; a defect that takes ring entries and never lets go of them | A hold bit counts only for a slot of the publisher's own record: a bit for another slot holds nothing. A subscriber that holds more than its queue and 2 samples after a send is expelled: its ring is reset, its unit is released and one error is logged. It gets no frame of that publisher until it is created again; a cycle input turns `Stale` (FM-17). No loan is refused, and every other subscriber keeps every frame. | SHM-P5; `hypha_shm` `fault_tests::corruption` (the row "every hold bit set", `a_subscriber_that_never_lets_go_is_expelled_and_costs_nobody_else`), `masks` unit test `a_hold_bit_counts_only_for_a_slot_the_publisher_handed_out` | R | AoU-28 |
| FM-118 | An endpoint dies and no endpoint joins after it | SIGKILL, a crash | Each session probes the nodes of the streams it publishes or reads every 5 s of steady time, from its `WaitSet` tick, its loans (at most once a second) or its receives. A dead one's entries and files are freed under a registry lock tried without waiting: a subscriber's region and chunk go at the publisher's next housekeeping; a publisher's port goes, and its readers let go of their mappings once they read it out. A node whose file is gone is not reclaimed: it may be alive. | SHM-K7; `hypha_shm` `fault_tests::chunks_process::k7_*`, `chunks::a_publisher_with_no_waitset_*`, `hypha_node` `waitset_runs::an_idle_publisher_*` | U | AoU-01, AoU-16 |
| FM-117 | A domain of a previous revision | An upgrade without `hypha clean` | A control segment or a chunk of another magic is refused with status 6 and a line naming the file and `hypha clean`. | SHM-C2; `hypha_shm` `control::tests`, `fault_tests::corruption` | C | |

### 3.5 Time

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-60 | The wall clock steps | NTP, operator | No effect on timers, ages or timeouts: they use the host monotonic clock. | FSR-16, FSR-37; `hypha_time/clock` | C | |
| FM-61 | A node runs on simulated time in the field | The simulated-time setting left on | In the vehicle build (the item), node creation is refused with `NotAvailable` and a reason that names simulated time, so the node does not start (`scripts/check-vehicle.sh`). In a build with the replay crate, which is outside the item, the node waits for `/clock`: without a clock driver its timers and cycles never run, and it reports no fault. | FSR-17; `scripts/check-vehicle.sh`; `hypha_node/runtime` (`sim_time`, default build) | U (default build) | AoU-17 |
| FM-62 | Send time and receive time are on different clocks | Processes on different hosts or kernels | Outside the assumed system. On one host the monotonic clock is one. | `hypha_time/cross_process_monotonic` | C by assumption | AoU-18 |

### 3.6 Configuration and build

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-70 | A parameter is missing, malformed or unknown | Configuration error | Node creation fails with an explicit error. | FSR-18; `hypha_core/parameters` | C at start | |
| FM-71 | Application and library have different ABI revisions | Deployment of mixed builds | Refused before any other call. | `cxx:abi_revision_mismatch_is_refused` | C at start | |
| FM-72 | Two hypha versions in one domain | Rolling update | Every shared file names its layout with a magic word: the registry (`HYREG001`), the bell table (`HYBEL001`), a stream's control segment (`HYCTL006`) and a slot chunk (`HYSLT001`). Service creation: an opener refuses a control segment whose magic, port tables or deepest queue differ from its own build's, and a subscriber refuses a slot chunk of another magic or shape, with status 6 and a line that names the file and `hypha clean` (FM-117). Discovery: a registry or bell table of another magic refuses the node with the same line; a listing leaves out a stream of another build and warns once a process. Limits: the port limits and the queue bound are part of the checked tables, so a build with other limits is refused as above. A frame of another format is refused (FM-11). | SHM-C2; `hypha_shm` `control::tests`, `registry` and `wake` tests, `discovery::tests`, `fault_tests::chunks_units` | C | AoU-19 |
| FM-73 | A node is in the wrong domain, or uses a wrong topic name | Configuration error | An invalid domain name is an error. A valid wrong name connects to nothing: the input stays `NeverArrived`, and a subscriber without a publisher is logged. | FSR-40; `hypha_ffi/subscriber_no_publisher_warning` | R | AoU-02 |
| FM-74 | A tool acts in the domain of a safety function | `hypha play`, the bridge, a publishing tool started by mistake | It can publish on any topic (FM-20) and uses CPU and shared memory of the host. | — | U | AoU-13 |
| FM-80 | Logging delays a thread | A slow or full disk; logging is synchronous | The thread that logs waits for the write. Repeated lines are throttled. | FSR-36 | U | AoU-20 |

### 3.7 Kernel services (Linux)

The services below are those the item calls on Linux, through `hypha_sys`, `hypha_shm`,
`hypha_time` and `hypha_log`. Process scheduling
(`setpriority`, `sched_setscheduler`, `sched_setaffinity`), the parent-death signal and
the read-only map of a recording serve the tools, which are outside the item.

| Service | Calls | Use | When |
|---|---|---|---|
| Domain files | `mkdir`, `open`, `ftruncate`, `unlink`, `readdir`, `stat` | The domain directory (mode 0700); segments, node files, schema records (mode 0600); the owner check of the directory | Start-up, graph change |
| Reservation | `posix_fallocate` | The control part of a segment at creation; a payload slot at its first loan | Start-up, first loan of a slot |
| Shared mappings | `mmap` (`MAP_SHARED`), `munmap` | Publisher maps `[0..payload_offset)` and payload read-write; each subscriber maps only its own page-aligned control region read-write and payload `PROT_READ` | Start-up; each data access is a memory access |
| File locks | `flock` | `registry.lock` for every change of a domain's tables, waited for at most 2 s on its release word; `nodes/<id>.node`, held for a node's life, is its liveness | Start-up, graph change |
| Wake-ups | `futex` (`FUTEX_WAKE`, shared) | One wait word in the bell file of each `WaitSet`; one call for each wake-up of an idle subscriber, none for one that has a wake-up pending | Each send to an idle event-driven subscriber |
| Timed wait | `futex` (`FUTEX_WAIT`, shared, relative timeout) | The wait of a `WaitSet` until its earliest deadline or its next tick; with none due, until a ring | Each turn |
| Monotonic clock | `clock_gettime(CLOCK_MONOTONIC)` | Send times, ages, deadlines, periods | Each send, receive and turn |
| Free space | `statvfs` | A warning at open when a full pool does not fit in `/dev/shm` | Start-up |
| Signals | `sigaction` | SIGINT and SIGTERM stop the nodes; SIGBUS writes a line that names a full `/dev/shm` | Start-up; delivery at any time |
| Console | `fstat`, `send` (`MSG_DONTWAIT`), `open` (`O_NONBLOCK`), `write` | Log lines to standard error without waiting | Each log line |
| Memory locking | `mlockall(MCL_CURRENT \| MCL_FUTURE \| MCL_ONFAULT)` (`hypha_sys::lock_memory`) | With `HYPHA_MLOCK=1`, `hypha_node_create` locks the pages of the process, so that none is paged out (AoU-24). A refusal (`EPERM`, `ENOMEM`) fails node creation with `InvalidArgument`, a log line and the system's error. The kernel counts each pool in full against `RLIMIT_MEMLOCK`; a subscriber that cannot map a pool fails its receive with `ResourceLimit` | Start-up |
| Scheduling and memory | No other call: the scheduler, page faults and the heap | The CPU time of each thread; the memory of the process | Always |

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-90 | A file operation fails | `/dev/shm` missing, full or not writable; too many open files | The node, port or `WaitSet` is not created, and the cause is logged. | `unit:hypha_shm::fault_tests::exhaust::a_node_short_of_descriptors_is_refused_cleanly_and_recovers` | C at start | |
| FM-91 | The domain directory belongs to another user | Two users or a container with another UID share `/dev/shm` | Refused at open; the log names the directory's owner and the process's UID. | `unit:hypha_shm::domain::tests::a_domain_directory_that_cannot_be_used_is_refused_with_its_name`, `unit:hypha_shm::domain::tests::a_domain_directory_open_to_a_group_or_others_is_refused` | C at start | AoU-12 |
| FM-92 | A file of a running domain is removed or truncated | An operator or another process of the UID | A removed file stays mapped by its users, but a new port cannot find it: its inputs stay `NeverArrived` (FM-73). A reader of a truncated segment ends with SIGBUS. | — | U | AoU-12, AoU-13 |
| FM-93 | No space for a reservation | `/dev/shm` full; FM-03 | A publisher whose base chunk finds no room is refused with `ResourceLimit`, and the log names the stream and the size; a subscriber whose queue finds none waits (FM-113, FM-114). No write can raise SIGBUS (SHM-D1). | `hypha_shm/shm_capacity` | R | AoU-05, AoU-06 |
| FM-94 | A reservation succeeds without its pages | `/dev/shm` is not a tmpfs; kernel defect | A later write raises SIGBUS. The handler writes one line and the writer ends. | `hypha_sys/bus_error_line` | F | AoU-23 |
| FM-95 | An access to a mapping waits for a page | A swapped-out page; the first touch of a slot | The thread waits for the kernel. The delay shows as FM-16, FM-32 or FM-33. | — | R (cycle input, period), U (plain subscriber) | AoU-24 |
| FM-96 | A mapping shows wrong bytes | Memory fault; kernel defect; a stray write | In a frame, the CRC refuses it (FM-10). In the slot masks, rings and tables, nothing detects it (FM-23). | `hypha_core/frame_validation` | C (frame), U (control part) | AoU-09, AoU-28, O-1 |
| FM-97 | A subscriber writes into a payload or another subscriber's control page | A defect in the subscriber's process | The payload is mapped `PROT_READ` and only the subscriber's own page-aligned control region is mapped writable (SHM-D2): a stray write to payload, segment header, publisher loan/latch bits, or another subscriber's ring/hold page faults and ends that subscriber (FM-40). The publisher and other subscribers keep working. A process that maps the file writable on its own is not stopped. | SHM-D2; `hypha_shm` `fault_tests::corruption` (`a_subscriber_maps_only_its_own_control_page_writable_and_slots_read_only` checks mappings on Linux); `hypha_ffi/payload_write_isolation` (a subscriber's process writes into a received message and ends on SIGSEGV or SIGBUS, and another subscriber reads the frame whole) | F (subscriber) | AoU-12 |
| FM-98 | The registry lock is not granted | Its holder is stopped, hangs or is traced | The waiter gives up after 2 s. The open or graph change fails with backend code 20 and a log line. The data path takes no lock. | `unit:hypha_shm::registry::tests::a_lock_that_stays_held_is_refused_after_the_timeout` | R | AoU-16 |
| FM-99 | A node's file lock outlives it, or is lost while it lives | Kernel defect; `/dev/shm` is not local | A dead node seen alive keeps its ports and slots until a node of its name starts (FM-40, FM-01). A live node seen dead can be reclaimed by a second node of its name, or on Linux by any node that adds a port to one of its streams, and FM-42 fails. | `hypha_shm` unit test `an_unlocked_node_file_is_a_dead_node` | U | AoU-23 |
| FM-100 | A wake-up fails | The `WaitSet`'s bell file cannot be opened or mapped, or the wake call fails | Logged and counted (`hypha_shm::failed_notifications`). The pending flag is lowered and the sample stays in the ring. The reader takes it at the next wake-up of its `WaitSet`: the next send to its subscriber, a timer or a tick. | `unit:hypha_shm::wake::tests::a_wake_that_finds_no_bell_is_counted_as_failed`, `unit:hypha_shm::wake::tests::a_bell_table_that_cannot_be_opened_or_sized_is_refused` | R | AoU-21 |
| FM-101 | A wake-up is lost silently or arrives late | Kernel defect; load | The reader takes the sample at its next wake-up. A cycle input is `Stale` past its `silence_ms`. | — | R (cycle input), U (callback, until the next wake-up) | AoU-21 |
| FM-102 | The `WaitSet`'s bell cannot be created | `/dev/shm` full or not writable | The `WaitSet` is not created (backend code 32). | `unit:hypha_shm::wake::tests::a_waitset_is_refused_when_the_bell_table_is_full_and_leaves_no_slot` | C at start | |
| FM-103 | The wait fails | `FUTEX_WAIT` returns an error other than `EINTR`, `EAGAIN` or `ETIMEDOUT` | The run ends with backend code 34 and a log line, and returns the failure. A signal (`EINTR`) only starts the next turn. | — | R | AoU-04 |
| FM-104 | The wait ends late | Scheduling; interrupts; timer slack, 50 µs by default for a thread that is not real-time | A missed tick is counted (FM-33). A late input is judged by its age (FM-16). | `hypha_shm/waitset_timed_wake` | R | AoU-25 |
| FM-105 | The wait never ends | Kernel defect; the thread is stopped | As FM-31. | — | U | AoU-01 |
| FM-106 | The monotonic clock jumps forward or runs fast | Clock-source defect; NTP slew (at most 0.05 %) | Ages grow early: inputs turn `Stale`, and periods are counted as missed. | — | R | AoU-26 |
| FM-107 | The monotonic clock stops or runs slow | Clock-source defect; the host suspends (`CLOCK_MONOTONIC` stops in suspend) | Ages do not grow: an old input stays `Usable`. Timers run late without a count. | — | U | AoU-01, AoU-26 |
| FM-108 | SIGINT or SIGTERM does not stop a node | The application blocks the signal or replaces the handler | The node runs on until a supervisor ends it (FM-40). | — | U | AoU-16 |
| FM-109 | Another process signals or traces a node | A process of the domain's UID, or root | SIGSTOP or a tracer acts as FM-31; SIGKILL as FM-40. | — | U | AoU-12 |
| FM-110 | Standard error is not read | A full pipe or socket | The line is dropped and counted. The next line written says how many were lost. The thread does not wait. | `hypha_log/console_nonblocking` | R | |
| FM-111 | A thread gets no CPU in time | Priority; other work on the CPU; real-time throttling; interrupts | As FM-32 and FM-33: counted, no deadline guaranteed. | — | R | AoU-01, AoU-25 |
| FM-112 | The kernel ends a process for want of memory | The host runs out of memory; the OOM killer | As FM-40. The process it ends can be the safety-related one. | — | F | AoU-27, AoU-29 |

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
  The control part is writable by every port of the stream (FM-96, O-1). A subscriber's own
  region is writable by that subscriber; what it writes there refuses no loan and costs no
  other subscriber a frame (FM-126).
- Time: hypha creates no thread and sets no priority (§2.4). The scheduler shares the
  CPU between processes; AoU-25 makes the safety-related threads win. A late thread is
  counted (FM-104, FM-111), not prevented.
- Resources: `/dev/shm` and memory are shared by every process of the host (FM-93,
  FM-112). AoU-06 and AoU-27 bound them.
- What the kernel fails to do and hypha cannot detect rests on AoU-23: the watchdog and
  safe state of AoU-01 outside hypha remain the last measure.

### 3.9 The C++ SDK

The C++ SDK is part of the item ([safety-manual.md](safety-manual.md) §1). These are its
own failure modes, beside the rows above that it shares with the library: a callback or
step that throws (FM-06, FM-30), an allocation that fails (FM-53) and a library of another
ABI revision (FM-71).

| ID | Failure mode | Cause | Behaviour | Requirement; evidence | Class | AoU |
|---|---|---|---|---|---|---|
| FM-119 | A payload does not decode as its typed message | A publisher of another definition with the same MD5; a damaged payload that passed the CRC | The ROS 1 decoder checks every length against the bytes left before it allocates, and refuses trailing bytes. A cycle input refuses the sample, counts it in `NodeState.inputs[].undecodable` and keeps the value before. A plain subscriber drops the sample and logs it at a bounded rate; no counter tells the application. | FSR-10, FSR-11; `cxx:test_ros_serialization_bounds`, `cxx:test_cycle_step_faults` | C | |
| FM-120 | An encoded message exceeds its loan or the topic's limit | Wrong sizing | `publish` returns false with `TooLarge`, and a loan is refused with `TooLarge`. A cycle output fails the run with `TooLarge` and a line that names the output, the topic and the bound. A typed encoder refuses a buffer that is not the encoded length. Nothing is sent. | FSR-06; `cxx:test_publish_receive_status`, `cxx:test_typed_loan`, `cxx:test_ros1_codec_encode` | R | AoU-05 |
| FM-121 | A typed loan is misused before its send | Application defect: a moved-from loan published, a loan of another publisher, a third loan held, a loan that outlives its node | The publish is refused: `InvalidArgument` for a moved-from or foreign loan or a changed size, `LoanLimit` for a third loan, `InvalidState` once the node is gone. A refused publish takes no sequence number. | FSR-06; `cxx:test_typed_loan_contract` | R | |
| FM-122 | A loan's bytes are written after its publish | Application defect: a span kept past `publish` | The frame's CRC was computed at the send, so a subscriber refuses the changed frame and counts it (`corrupt_payload`). The sender is not told. | FSR-10; `cxx:test_typed_loan_contract` | C | AoU-10 |
| FM-123 | A parameter read finds no value, another type, a value out of range or a list element of another kind | Configuration error | `required` and `optional` throw `ParameterError`, naming the key, the index of a list element and what was found; a malformed value is refused, not replaced by the default. The node stops before it uses the value. | FSR-18; `cxx:test_parameters`, `cxx:test_config_views`, `cxx:test_parameter_lists` | C at start | |
| FM-124 | A view of a `ConfigFile` is used after the file is destroyed | Application defect | Undefined behaviour: a `ConfigView` or `ConfigList` borrows the file. Values are returned by copy, so a value read before stays valid. | — | U | AoU-30 |
| FM-125 | A publisher or loan is used after its session ends | Application defect | The publish is refused with `InvalidState` and nothing is sent. A stale timer or subscriber handle does not detach a registration of a later node. | FSR-45; `cxx:test_node_session_ownership`, `cxx:test_handle_lifetime` | R | |

## 4. Assumptions of use

The assumptions of use (AoU-01 to AoU-31) are in [safety-manual.md](safety-manual.md) §7.

## 5. Open items

| ID | Item | From |
|---|---|---|
| O-1 | The effect of damage to the transport's shared control state on a surviving node: can it keep running without losing data or refusing calls? This is the control part of `hypha_shm` (slot masks, rings, tables; FM-23, FM-96). Memory isolation and bounded loops (`SHM-R5`) are argued and tested by `hypha_shm` `fault_tests::corruption` ([safety-manual.md](safety-manual.md) §2), `fault_tests::corruption_process` writes the same words from another process, and the survivor behaves the same way. No test injects control-state recovery beyond fail-stop (#12 was closed as not planned on 2026-11-29). A write into a subscriber's own region is contained since #949 (FM-126). The item stays open for a system that must keep running through a transport fault. | FM-23, FM-96 |
| O-2 | Closed 2026-12-14. An allocation that fails aborts the process in the library and fails the iteration in a C++ step (FM-53). AoU-29 is the recorded limit: the system sizes memory so that no allocation fails in operation, and treats the abort as the failure of a node. | FM-53 |
| O-3 | Closed 2026-12-14. Service creation, discovery and limits of two hypha versions in one domain are refused through the magic of each shared file and the checked tables (FM-72). Mixing versions stays forbidden in operation (AoU-19). | FM-72 |
| O-4 | Closed 2026-11-25. The two kill cases, a publisher with an unsent loan and a kill between two sends of one step, are tested (`hypha_sdk/peer_kill_isolation`). The second is a peer that reproduces a cycle's emission on the bus: a cycle itself offers no point to kill it between two sends. | FM-40 |
| O-5 | Closed 2026-12-14. Another process rewrites queued frames and the control words of a stream through the domain's files, and a subscriber's process writes into a received message (`hypha_shm` `fault_tests::corruption_process`, `hypha_ffi/payload_write_isolation`). The frame checks of FM-10, FM-11 and FM-13 count what it writes. FM-12, FM-14 and FM-18 judge the fields of a well-formed frame, which a byte-writer cannot change without a CRC failure (FM-10); they stay tested in one process (`hypha_core/frame_validation`, `hypha_wire/sequence_validator`). | 3.2 |
| O-6 | Closed 2026-12-14. The C++ SDK's own failure modes are broken down in §3.9 (FM-119 to FM-125). | 1 |
| O-8 | Closed 2026-11-20. Destroying a started cycle node from a callback of the running `WaitSet` leaked about 84 kB: the handle of an input source was refused during a run although its cycle still owned the source, and the C++ SDK then dropped it. The handle of a bound source is now released at any time (`hypha_node/runtime`, `waitset_refusals`). | Sanitizer run |
| O-9 | Closed 2026-11-20 as false reports. ThreadSanitizer reported two data races on memory allocated inside the library; both blocks are guarded by a mutex in safe Rust, which the sanitizer could not see because the library was not instrumented. Since 2026-12-19 the Linux run instruments the library and its standard library and uses no suppression; it reports no race (#946). `scripts/tsan-suppressions.txt` remains for the macOS run, which instruments the C++ code only. | Sanitizer run |
| O-7 | This analysis has one author. It needs a review by a second person and by an integrator with a real hazard list. | 1 |
