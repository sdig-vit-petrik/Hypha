# Failure analysis

The failure modes of hypha as a software element, what hypha does about each, and what
the integrator must do about the rest. One author wrote it; nobody else has reviewed it
(O-7). [safety-manual.md](safety-manual.md) says how to use hypha in a safety function.

Readers: an integrator who writes the safety case of a system that uses hypha, and an
assessor.

## 1. Method and limits

- Item: `libhypha_ffi`, its C interface and the C++ SDK, on one Linux host
  ([safety-manual.md](safety-manual.md) §1). The tools, the ROS 1 bridge, simulated time
  and replay are outside the item. They appear below only as causes.
- Method: a failure mode and effects analysis by function. The failure modes of
  communication are the errors of IEC 61784-3. The others come from guide words applied to
  each function: no action, wrong action, too early, too late, wrong value.
- Severity: none is given. The severity of "the receiver sees no data" depends on what the
  receiver controls. The integrator's hazard analysis sets severity and risk.
- Sources: each measure is taken from the specification documents. The Evidence column
  names its requirement and its tests. [traceability.md](traceability.md) maps each failure
  mode of class C, R or F to a safety requirement (class SR).
- Test references have the form of [traceability.toml](traceability.toml), and
  `scripts/traceability.py` checks that each one exists. Section 3.10 lists the unit tests. A
  dash means that no test shows the row.
- Not analysed here: systematic faults of hypha, of the compiler and of the dependencies.
  [dependency-assessment.md](dependency-assessment.md) states what hypha requires of its
  dependencies.
- The Linux kernel is pre-existing software with no safety certificate. IEC 61508-3
  7.4.2.12 allows an item to rely on it when its failures are detected or cannot cause harm.
  Section 3.7 analyses each kernel service that the item calls.

Classes:

| Class | Meaning |
|---|---|
| C | Contained. hypha detects it, and the wrong data or state never reaches the application. |
| R | Reported. hypha detects it and reports it. The application or the system must react. |
| F | Fail-stop. The process ends. Other nodes see silence. |
| U | Undetected by hypha. An assumption of use ([safety-manual.md](safety-manual.md) §7) must cover it. |

A class with a condition, such as "R (cycle input)", holds for that case only. "C at start"
means that the node, the port or the `WaitSet` is not created.

## 2. Assumed system

1. One host, one Linux kernel, one monotonic clock.
2. Every process of a domain runs under one dedicated UID. No other process can open the
   domain's shared memory (a closed system).
3. A safety function has a safe state that is reached when its inputs go silent, and a
   watchdog outside the hypha processes.
4. The safety-related processes run with the scheduling setup that the integrator chose.
   The library creates no thread and sets no priority. `hypha launch` sets a priority or a
   CPU set only where its units file names one.

## 3. Failure modes

A row states the failure mode in short. Where a row says "details below", the text after the
table gives the rest under the same ID.

"The run fails" means that the run of the node's `WaitSet` ends and returns a failure status.
No callback, timer or cycle of the node runs until the application starts a run again. A cycle
step that fails always fails the run ([execution-model/cycles.md](execution-model/cycles.md) §6.3).

### 3.1 Sending

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-01 | No free sample for a publish | The callers of the publisher hold all its loans. Readers cannot cause it (FM-126). | The call returns `PoolExhausted` at once and never blocks. A full ring evicts its oldest entry (`SHM-R5`). In a cycle the run fails. | FSR-06, SHM-R5; `hypha_ffi/publisher_payload_capacity`, `hypha_ffi/cycle_emission`, §3.10 | R | AoU-05 |
| FM-02 | Message larger than the topic's limit | Wrong sizing | The publish is refused. In a cycle the run fails and the step sends nothing. | FSR-06, NFR-12; `hypha_shm/payload_capacity` | R | AoU-05 |
| FM-03 | Memory of a topic grows | A publisher of a variable-size message without a payload limit | The slots grow in powers of two, one chunk for each size class. Nothing compares the size with the volume. The growth ends when the volume is full (FM-50). | NFR-05 holds for bounded topics only | U | AoU-06 |
| FM-04 | Wrong content is sent with a valid checksum | The application filled the loan wrongly, or a second thread of the publisher changed it before the send | The checksum is computed at the send over what the loan holds. | `architecture.md` §3.4 | U | AoU-10 |
| FM-05 | Part of the outputs of one step is sent | The transport fails between two sends of a cycle step | The run fails. The outputs already sent are not withdrawn. | FSR-38; `hypha_node/runtime` | R | AoU-11 |
| FM-06 | A step produces no valid output | The step throws, or an output fails validation | No output of that step is sent: every staged message is checked before the first send. The run fails. | FSR-38; `cxx:test_cycle_step_faults` | C | AoU-01 |

### 3.2 The channel

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-10 | Corruption | Memory fault, a stray write into shared memory | The CRC-32C over header and payload fails. The frame is refused and counted (`corrupt_payload`). Random corruption passes with a probability of about 2^-32. | FSR-09, FSR-10; `hypha_core/frame_validation`, §3.10 | C | AoU-09 |
| FM-11 | Truncated or unknown frame | A peer of another version; a damaged header | Refused and counted: an unknown `magic` as `invalid_frame`, a payload shorter than the header says as `corrupt_payload`. | FSR-10; `hypha_core/frame_validation`, §3.10 | C | |
| FM-12 | Wrong message definition | Publisher and subscriber built from different definitions | No frame of another definition reaches the subscriber. A frame that names another definition than its stream is refused and counted (`schema_mismatch`). The details below give the input's verdict and the log line. | FSR-05; `cxx:test_typed_schema_identity`, `cxx:test_topic_overloading`, `hypha_ffi/subscriber_no_publisher_warning` | C | AoU-02 |
| FM-13 | Repetition | Transport fault | A sequence equal to the last accepted one of that publisher is refused and counted. A ring entry is taken once (`SHM-R1`). | FSR-10, SHM-R1; `hypha_wire/sequence_validator`, `run:loom`, §3.10 | C | |
| FM-14 | Wrong order | Transport fault | A sequence older than the last accepted one is refused and counted. One FIFO ring serves each publisher and subscriber pair for the whole life of the port. Growth adds chunks and moves no ring. | FSR-10; `hypha_wire/sequence_validator`, `run:loom`, §3.10 | C | |
| FM-15 | Loss | The reader's queue overflows; a send is refused; the publisher ends | The next frame is accepted and the skipped sequence numbers are counted (`loss.sequence`, `missingSequences()`). The lost data is not recovered. One case is not counted (details below). | FSR-10, SHM-R4; `hypha_sdk/subscriber_missing_sequences`, §3.10 | R | AoU-04, AoU-07 |
| FM-16 | Delay | Load, scheduling | A cycle input older than its `silence_ms` is `Stale` and not usable; the age rejection is counted. A plain subscriber has no age limit. | FSR-10, FSR-11; `hypha_cycle/input_verdict`, `hypha_cycle/input_supervision` | R (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-17 | The sender is silent | The sender crashed, hangs or was never started | A cycle input turns `Stale` after `silence_ms`, or stays `NeverArrived`. A plain subscriber sees nothing. | FSR-11, FSR-39; `hypha_cycle/input_supervision` | R (cycle input), U (plain subscriber) | AoU-01, AoU-02 |
| FM-18 | Send time in the future | Corrupted time field | The transport accepts the frame. A cycle input whose sample is later than its capture clock is `Stale` and does not deliver it. A plain subscriber reads the frame with an age of 0. | FSR-10; `hypha_cycle/input_verdict` | R (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-19 | A relay sends, its source is dead | A driver, bridge or gateway repeats its last value | Not visible in the frame. With a life sign declared (`setAlive`, `stagnation_ms`) the input turns stagnant. | FSR-39; `cxx:test_input_supervision` | R when declared, else U | AoU-08 |
| FM-20 | Insertion, masquerade | Another process of the domain publishes the same message type on the topic; a tool; a misconfigured topic name | Accepted. Nothing binds a frame to its sender. | `communication-integrity.md` §5 | U | AoU-12, AoU-13 |
| FM-20a | Wrong address: a frame reaches a subscriber of another topic | Transport fault, damaged connection state | Refused and counted (`corrupt_payload`): the CRC starts from the code of the topic. Two topic names share a code with a probability of 2^-32. | FSR-10; `hypha_wire/frame`, `hypha_core/frame_validation` | C | |
| FM-21 | Change after the check | A write into the publisher's segment while the reader uses the sample (delivery is zero-copy) | Not detected. A cycle input copies a payload below 64 KiB right after the check. It reads a larger one in place for as long as it holds the sample. | `architecture.md` §3.4 | U | AoU-12, AoU-10 |
| FM-22 | Loss or error before the first frame of a publisher | Start-up, restart of a publisher | The first frame of a publisher is accepted as it is. A publisher that restarts counts as a new one, with a new sequence. A subscriber drops a sample that was sent before it was created, unless the topic is latched. | `communication-integrity.md` §3; `hypha_shm/latch_history` | U | AoU-14 |
| FM-23 | Damage to the transport's own shared state | A stray write into the control part of a segment, which every participant can write | The write can lose samples or refuse a send or a subscribe. It cannot corrupt the node's own memory, panic or hang (details below). | SHM-R5; §3.10 | U | AoU-28, O-1 |
| FM-24 | A sample's wake-up fails or is lost | The wake call fails; a kernel defect; a transport fault | The sample stays in the reader's queue. FM-100 and FM-101 say when it is read. A wake-up that the kernel refuses is logged; any other loss is silent. A cycle at a fixed rate reads its inputs at each step and needs no wake-up. | FSR-13; `hypha_shm/waitset_wake_cadence` | R (refused call), U (silent loss) | AoU-21 |

#### FM-12: details

- Each message definition has a stream of its own on the topic.
- The input's verdict depends on what arrived before. It is `NeverArrived` before the first
  frame and `Stale` after the silence limit. An input without a limit stays `Usable` on its
  last old value.
- `hypha topic list -v` and `hypha top` name the definitions that are published on the topic.
- The subscriber logs a line only while its own stream has no publisher. The line comes after
  the no-publisher delay (5 s in C++) and at most once in 10 s.
- No line comes when the delay is 0. No line comes while the port of a crashed publisher of
  the own stream is not yet reclaimed.

#### FM-15: details

- A full queue evicts its oldest sample, and the ring counts it (`SHM-R4`).
- Not counted: a frame that is still queued in a chunk the subscriber has not mapped when its
  publisher leaves, or dies and is reclaimed (`SHM-K7`, within about 5 s). The no-publisher
  warning and the silence limit of the input report that the source is gone.
- A subscriber that cannot map a chunk loses what its ring evicts meanwhile. This is counted
  (FM-115).

#### FM-23: details

- `hypha_shm` forbids `unsafe` code. The views of `hypha_sys` are bounds-checked, and shared
  memory is never handed out as memory that Rust owns.
- Every loop on the data path is bounded by the ring depth or the pool size (`SHM-R5`).
- A write into a subscriber's own region costs that subscriber alone (FM-126).
- [safety-manual.md](safety-manual.md) §2 gives the whole argument. O-1 is what stays open.

### 3.3 Receiving and execution

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-30 | A callback throws | Application defect | The C++ SDK catches it, logs it and fails the run with `Panic` (7). A caller of the pull ABI chooses with the status it gives `hypha_waitset_done` whether the run goes on or fails. A cycle step's failure counts in `Cycle::health()`. | NFR-09; `hypha_node/runtime` (`waitset_runs`), `cxx:test_callback_failure` | R | AoU-04 |
| FM-31 | A callback never returns | Application defect, a blocking call | Every callback, timer and cycle of that `WaitSet` stops, and so does the node's `~/state`. Nothing inside the process notices: hypha creates no thread. Other nodes see FM-17. | FSR-14; `execution-model.md` §6.3 | U in the process | AoU-01 |
| FM-32 | A callback is late | Another callback of the same `WaitSet` runs long; a burst on another topic | Dispatch is bounded per turn, so one busy topic cannot starve the rest. The slow callback is counted and logged. The callback that starts late because of it is not. No deadline is guaranteed. | `hypha_core/dispatch_batch_turn`, `hypha_ffi/slow_callback_budget`; `execution-model.md` §5, §6.2 | R (slow callback), U (late callback) | AoU-01, AoU-15 |
| FM-33 | A timer or cycle period is missed | Overload, scheduling | The miss is counted (`Timer::missedCount()`, `CycleTime::missed`). The period is not made up. | FSR-15; `hypha_time/cadence_policies` | R | AoU-01, AoU-04 |
| FM-34 | More input than a step takes | A publisher faster than the cycle | The oldest pending samples are discarded and counted; the newest are examined. | FSR-38, NFR-05; `hypha_cycle/cycle_history` | R | AoU-07 |
| FM-35 | Internal fault of the library | A defect in hypha or a dependency | The process aborts. No status is returned; destructors and log flushes do not run. Other nodes see FM-17. | NFR-09; `architecture.md` §3.3 | F | AoU-01 |
| FM-36 | A stale or absent value is used as current | Application reads the value without the verdict | A read of a stale or absent cycle input reports "unavailable"; the last value is reachable only through `lastKnown()`. A plain subscriber gives no verdict. | FSR-11; `hypha_cycle/input_verdict`, `cxx:test_input_supervision` | C (cycle input), U (plain subscriber) | AoU-02, AoU-03 |
| FM-37 | Two threads use one `WaitSet` at once | The application starts a run, or a call, while another of its threads is inside a call or a run on that `WaitSet` | Each call and each run claims the `WaitSet` when it starts and releases it when it returns. The second one, a call during a run or a run during a call, is refused with `InvalidState` and changes nothing. | FSR-46; `hypha_node/runtime`, `hypha_ffi/waitset_claim`; `interface-specification.md` (Threading) | R | AoU-22 |

### 3.4 Processes and resources

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-40 | A process dies | Crash, kill, abort (FM-35), SIGBUS (FM-94) | No surviving node fails or has a publish refused. No frame between survivors is lost. Other nodes see silence (FM-17). The details below say when the dead node's ports are freed and which of its frames are lost. | FSR-27, SHM-P2, SHM-P4, SHM-D1; `hypha_sdk/peer_kill_isolation`, `run:loom`, §3.10 | F | AoU-01, AoU-16 |
| FM-41 | A process restarts for ever | A fault that returns at every start | Outside the item. hypha's own launcher gives up after repeated restarts, and it is a tool. | — | U | AoU-16 |
| FM-42 | Two nodes take one name | Deployment error | The second node is refused while the first is alive. | `hypha_sdk/node_identity` | C | |
| FM-43 | Nodes start in another order | Deployment, restart | No effect on what connects. | FSR-25; `hypha_shm/start_order_matrix` | C | |
| FM-50 | The shared-memory volume is full | Volume too small; FM-03 | Every file of a domain is reserved whole before its first use (`SHM-D1`), so no write fails. What needs new memory is refused or waits: a new publisher (FM-93), a new subscriber or a larger slot class (FM-113). Open ports go on. | FSR-06; `hypha_shm/shm_capacity`, §3.10 | R | AoU-06 |
| FM-51 | Too many publishers or subscribers on a topic | Deployment error; tools attached | The 65th publisher or the 65th subscriber is refused at its open (`ResourceLimit`). A log line names the topic and the limit. Tools and bridges are ordinary subscribers and count against it. | FSR-45; `hypha_shm/resource_qos`, §3.10 | C at start | AoU-13 |
| FM-52 | Two nodes need different limits for one topic | Build or configuration mismatch | No node can declare limits for a topic. Every topic admits 64 publishers and 64 subscribers, whatever the start order. A queue deeper than 256 is refused at creation (`InvalidArgument`). | FSR-45; `hypha_shm/stream_shape` | C at start | |
| FM-53 | The process runs out of heap | Leak, growth | An allocation that fails inside the library aborts the process. One that fails in a C++ step fails the run with `ResourceLimit`. The details below say which calls allocate. | NFR-09, SHM-D3; `hypha_ffi/allocation_failure`, `cxx:test_cycle_step_faults`, `hypha_ffi/cycle_emission` | F (library), R (C++ step) | AoU-29 |
| FM-113 | A publisher cannot grow its port | `/dev/shm` full, a mapping refused (`ENOMEM`, `EAGAIN` under `RLIMIT_MEMLOCK`), `EMFILE`, no free index range, a full chunk table | The new subscriber waits, and the publisher logs the cause and tries again. No frame to an admitted subscriber is refused or lost. A loan that needs a larger slot class fails (`ResourceLimit`). | FSR-11; §3.10 | R (cycle input), U (plain subscriber) | AoU-24, AoU-27 |
| FM-114 | A subscriber waits for a publisher's admission | FM-113 at its join | The subscriber gets nothing from that publisher until it is admitted. It counts the frames before that as lost only when the publisher came after it (`communication-integrity.md` §3.1). It warns once after 2 s and logs one line when it is admitted (details below). | FSR-11; §3.10 | R | AoU-24 |
| FM-115 | A subscriber cannot map a chunk | `RLIMIT_MEMLOCK` under `HYPHA_MLOCK=1`, a 32-bit address space | Its receive fails with `ResourceLimit` when no other publisher has a sample for it, and it logs one error line. It tries the mapping again after 1 s. Its ring evicts meanwhile, and the loss shows in `loss.sequence`. Other subscribers are not affected. | FSR-10; §3.10 | R | AoU-24 |
| FM-116 | A subscriber never releases the samples it holds | Application defect | The subscriber pins 2 slots, and its next receive fails with `BorrowLimit`. The publisher and the other subscribers go on. | FSR-27, SHM-P2; §3.10 | R | AoU-04 |
| FM-117 | A domain of a previous revision | An upgrade without `hypha clean` | A control segment or a chunk of another layout is refused with `Backend` (status 6). A log line names the file and `hypha clean`. | SHM-C2; §3.10 | C | AoU-19 |
| FM-118 | A node dies and no endpoint joins its streams after it | SIGKILL, a crash | An endpoint of the same stream finds the dead node within about 5 s and frees its entries and files (details below). | FSR-27, SHM-K7; §3.10 | C | AoU-01, AoU-16 |
| FM-126 | A subscriber's hold bits claim more slots than it was given | A stray write into its own region; a defect that takes samples and never releases them | The publisher expels the subscriber, which gets no frame of that publisher until it is created again. No loan is refused. Every other subscriber keeps every frame (details below). | FSR-27, SHM-P5; §3.10 | R | AoU-28 |
| FM-127 | The process of a node forks and does not `exec` | An application forks a worker, or turns into a daemon, after it created a node | The copy keeps the lock of the node's file and every mapping of the domain. The node counts as alive after its process died, and a restart under its name is refused (details below). | `architecture/shm-transport.md` §5.1 | U | AoU-31 |

#### FM-40: details

The dead node keeps its ports until one of these happens:

- a node of the same name starts;
- another node adds a port to the same stream;
- an endpoint of the stream probes the dead node (FM-118).

A full table never refuses a live node because of a dead one. Every slot that a dead
subscriber held is freed (`SHM-P2`, `SHM-P4`). A sample that a survivor holds stays readable
after its file is removed, without SIGBUS (`SHM-D1`).

These frames of the dead node are lost:

- A frame on loan that was not sent. It is not counted.
- A frame still queued in a chunk that a subscriber had not mapped (FM-15). It is not counted.
- The later outputs of a step, when the node is killed between two sends of that step. The
  first output was sent. Both inputs of the consumer turn `Stale` after their silence limits.

#### FM-53: details

These operations allocate heap memory in operation:

- A loan through the C interface. `hypha_publisher_loan_frame` and
  `hypha_publisher_reserve_frame` allocate one handle for each loan.
- A cycle input. It reads a payload of 64 KiB or more in place and allocates a holder for each
  such sample. It copies a smaller payload into a buffer that it uses again, and allocates when
  that buffer is too small.
- A growth, a graph change and the first mapping of a chunk.
- The housekeeping. A loan or a receive runs it at most once a second, and only when a release
  or a probe is due.

The transport itself allocates nothing for a loan, a send or a receive on an open port
(`SHM-D3`). `hypha_ffi/cycle_emission` checks that a send through the C interface adds at most
two allocations. The rest of the list comes from reading the code.

An allocation that fails inside the library calls the Rust default handler, which aborts.
Nothing unwinds.

#### FM-113: details

- The chunks that exist keep serving the admitted subscribers. A new unit or size class is
  placed whole or leaves no file.
- `waiting_publishers` in the subscriber's state counts the publishers it waits for.
- The publisher warns at the first failure. It then warns once a minute, with the number of
  lines it held back, and logs one line when it admits again.
- It tries each waiting subscriber again after 1, 2, 4, 8 and 16 s, then every 32 s. It also
  tries 1 s after another subscriber leaves.
- hypha does not check a container's memory limit. A reservation past that limit makes the
  OOM killer end a process of the container
  ([architecture/shm-transport.md](architecture/shm-transport.md) §6.5).

#### FM-114: details

- The log of the publisher's node names each refused try.
- A publisher that sends nothing, in a node that runs no `WaitSet`, has not tried yet.
- `hypha topic list -v` shows `(n waiting)`.

#### FM-118: details

- Each node checks the other nodes of the streams it publishes or reads every 5 s
  (`SHM-K7`). The check runs from its `WaitSet`, from its loans (at most once a second) or
  from its receives.
- The check tries the registry lock and never waits for it. When the lock is taken, it runs
  again after 1 s.
- The files of a dead subscriber go at the publisher's next housekeeping. The port of a dead
  publisher goes at once, and its readers drop their mappings when they have read it out.
- A node whose file is gone is not reclaimed, because it may be alive.
- When no endpoint of the stream runs, nothing checks. The entries then stay until a node
  joins the stream.

#### FM-126: details

- A hold bit counts only for a slot that the publisher handed to that subscriber. A bit for
  another slot holds nothing.
- A subscriber may hold its queue depth and 2 samples. One that holds more after a send is
  expelled: its ring is reset, its memory is released and one error is logged.
- A cycle input of the expelled subscriber turns `Stale` (FM-17).

#### FM-127: details

While a copy of the process lives:

- The ports and slots of the dead node stay (FM-40), and its subscribers see silence (FM-17).
- A new node of its name is refused with `InvalidState` and an error line (FM-42). A restart
  fails until the copy ends.
- A stray write of the copy reaches the domain (FM-23).
- A copy that uses the node's endpoints works on its own copy of the node's private state.
  Both processes then write the same slots and rings (FM-23).

hypha installs no fork handler. A handler that gave up the lock in the copy would make a
daemon, which lives on in the copy, look dead (FM-99). A `fork` followed by `exec` has no
effect: the descriptors are close-on-exec, and `exec` drops the mappings.

### 3.5 Time

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-60 | The wall clock steps | NTP, operator | No effect on timers, ages or timeouts: they use the host monotonic clock. | FSR-16, FSR-37; `hypha_time/clock`, `hypha_node/runtime` (`waitset_runs`) | C | |
| FM-61 | A node runs on simulated time in the field | The simulated-time setting left on | In the vehicle build, node creation is refused with `NotAvailable`. In a build with the replay crate, which is outside the item, the node waits for `/clock`. Without a clock driver its timers and cycles never run, and it reports no fault. | FSR-17; `run:vehicle`, `hypha_node/runtime` | U (default build) | AoU-17 |
| FM-62 | Send time and receive time are on different clocks | Processes on different hosts or kernels | Outside the assumed system. On one host the monotonic clock is one. | `hypha_time/cross_process_monotonic` | C by assumption | AoU-18 |

### 3.6 Configuration and build

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-70 | A parameter is missing, malformed or unknown | Configuration error | Node creation fails with an explicit error. | FSR-18; `hypha_core/parameters` | C at start | |
| FM-71 | Application and library have different ABI revisions | Deployment of mixed builds | Refused before any other call. | `cxx:abi_revision_mismatch_is_refused` | C at start | |
| FM-72 | Two hypha versions in one domain | Rolling update | Each shared file names its layout with a magic word. A process of another build refuses the file with `Backend` (status 6), and a log line names the file and `hypha clean` (details below). | FSR-10, SHM-C2; §3.10 | C | AoU-19 |
| FM-73 | A node is in the wrong domain, or uses a wrong topic name | Configuration error | An invalid domain name is an error. A valid wrong name connects to nothing: the input stays `NeverArrived`, and a subscriber without a publisher is logged. | FSR-40; `hypha_ffi/subscriber_no_publisher_warning` | R | AoU-02 |
| FM-74 | A tool acts in the domain of a safety function | `hypha play`, the bridge, a publishing tool started by mistake | It can publish on any topic (FM-20) and uses CPU and shared memory of the host. | — | U | AoU-13 |
| FM-80 | Logging delays a thread | A slow or full disk; logging is synchronous | The thread that logs waits for the write. Repeated lines are throttled. | FSR-36 | U | AoU-20 |

#### FM-72: details

| Shared file | Magic word | A process of another build |
|---|---|---|
| Registry | `HYREG001` | is refused at node creation |
| Bell table | `HYBEL001` | is refused at node creation |
| Control segment of a stream | `HYCTL006` | is refused at the open of a port |
| Slot chunk | `HYSLT001` | is refused when a subscriber maps it (FM-117) |

- The port tables and the deepest queue are part of the check of a control segment. A build
  with other limits is therefore refused as well.
- A listing leaves out a stream of another build and warns once for each process.
- A frame of another format is refused (FM-11).

### 3.7 Kernel services (Linux)

These are the services that the item calls on Linux, through `hypha_sys`, `hypha_shm`,
`hypha_time` and `hypha_log`. The tools use more services: process scheduling
(`setpriority`, `sched_setscheduler`, `sched_setaffinity`), the parent-death signal and the
read-only map of a recording. The tools are outside the item.

| Service | Calls | Use | When |
|---|---|---|---|
| Domain files | `mkdir`, `open`, `ftruncate`, `rename`, `unlink`, `readdir`, `stat` | The domain directory (mode 0700); segments, node files, schema records (mode 0600); the owner check of the directory. A file gets its final name by `rename` once it is complete | Start-up, graph change, growth |
| Reservation | `posix_fallocate` | The control segment at creation; each chunk and region, whole, when it is made | Start-up, graph change, growth |
| Shared mappings | `mmap` (`MAP_SHARED`), `munmap` | A publisher maps its port read-write. A subscriber maps its own region read-write and the slot chunks `PROT_READ` | Start-up, growth; each data access is a memory access |
| File locks | `flock` | `registry.lock` for every change of a domain's tables, waited for at most 2 s; `nodes/<id>.node`, held for a node's life, shows that it lives | Start-up, graph change |
| Wake-ups | `futex` (`FUTEX_WAKE`, shared) | One wait word in the bell table for each `WaitSet`. One call wakes an idle subscriber; a subscriber with a wake-up pending costs none | Each send to an idle event-driven subscriber |
| Timed wait | `futex` (`FUTEX_WAIT`, shared, relative timeout) | The wait of a `WaitSet` until its earliest deadline or its next tick; with none due, until a wake-up | Each turn |
| Monotonic clock | `clock_gettime(CLOCK_MONOTONIC)` | Send times, ages, deadlines, periods | Each send, receive and turn |
| Wall clock | `clock_gettime(CLOCK_REALTIME)` | The framework stamp of a message, the time of a log line, a generated node name. No age, deadline or period uses it | Each send and log line |
| Free space | `statvfs` | A warning at open when a full pool does not fit in `/dev/shm` | Start-up |
| Signals | `sigaction` | SIGINT and SIGTERM stop the nodes; SIGBUS writes a line that names a full `/dev/shm` | Start-up; delivery at any time |
| Console | `fstat`, `send` (`MSG_DONTWAIT`), `open` (`O_NONBLOCK`), `write` | Log lines to standard error without waiting | Each log line |
| Log files | `mkdir`, `open` (`O_APPEND`), `write`, `flock`, `rename` | The file sinks that a node's parameter file names. A write that fails is counted (`log_write_failures` of `~/state`) | Start-up; each log line |
| Memory locking | `mlockall(MCL_CURRENT \| MCL_FUTURE \| MCL_ONFAULT)` | With `HYPHA_MLOCK=1`, node creation locks the pages of the process (AoU-24). A refusal (`EPERM`, `ENOMEM`) fails the creation with `InvalidArgument` and a log line | Start-up |
| Scheduling and memory | No other call: the scheduler, page faults and the heap | The CPU time of each thread; the memory of the process | Always |

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-90 | A file operation fails | `/dev/shm` missing, full or not writable; too many open files | The node, port or `WaitSet` is not created, and the cause is logged. | §3.10 | C at start | |
| FM-91 | The domain directory belongs to another user | Two users or a container with another UID share `/dev/shm` | Refused at open; the log names the directory's owner and the process's UID. | §3.10 | C at start | AoU-12 |
| FM-92 | A file of a running domain is removed or truncated | An operator or another process of the UID | A removed file stays mapped by its users, but a new port cannot find it: its inputs stay `NeverArrived` (FM-73). A reader of a truncated segment ends with SIGBUS. | — | U | AoU-12, AoU-13 |
| FM-93 | No space for a reservation | `/dev/shm` full; FM-03 | A publisher whose base chunk finds no room is refused with `ResourceLimit`, and the log names the stream and the size; a subscriber whose queue finds none waits (FM-113, FM-114). No write can raise SIGBUS (SHM-D1). | `hypha_shm/shm_capacity` | R | AoU-05, AoU-06 |
| FM-94 | A reservation succeeds without its pages | `/dev/shm` is not a tmpfs; kernel defect | A later write raises SIGBUS. The handler writes one line and the writer ends. | `hypha_sys/bus_error_line` | F | AoU-23 |
| FM-95 | An access to a mapping waits for a page | A swapped-out page; the first touch of a slot | The thread waits for the kernel. The delay shows as FM-16, FM-32 or FM-33. | — | R (cycle input, period), U (plain subscriber) | AoU-24 |
| FM-96 | A mapping shows wrong bytes | Memory fault; kernel defect; a stray write | In a frame, the CRC refuses it (FM-10). In the slot masks, rings and tables, nothing detects it (FM-23). | `hypha_core/frame_validation` | C (frame), U (control part) | AoU-09, AoU-28, O-1 |
| FM-97 | A subscriber writes into a payload or another subscriber's region | A defect in the subscriber's process | The write faults and ends that subscriber (FM-40). The publisher and the other subscribers keep working. A process that maps the file writable on its own is not stopped (details below). | FSR-27, SHM-D2; `hypha_ffi/payload_write_isolation`, §3.10 | F (subscriber) | AoU-12 |
| FM-98 | The registry lock is not granted | Its holder is stopped, hangs or is traced | The waiter gives up after 2 s. The open or the graph change fails with backend code 20 and a log line. Of loans, sends and receives, only the receive of a wildcard subscription can wait for this lock (details below). | §3.10 | R | AoU-16 |
| FM-99 | A node's file lock outlives it, or is lost while it lives | Kernel defect; `/dev/shm` is not local | A dead node seen as alive keeps its ports and slots until a node of its name starts. A live node seen as dead can lose its ports to another node, and a second node can take its name (FM-42 fails). | §3.10 | U | AoU-23 |
| FM-100 | A wake-up fails | The kernel refuses the wake call; or the bell is gone, because its `WaitSet` ended or its handle is damaged | A callback or a triggered cycle gets the sample late (details below). A cycle at a fixed rate is not affected. | §3.10 | R (refused call), U (bell gone) | AoU-21 |
| FM-101 | A wake-up is lost silently or arrives late | Kernel defect; load | The subscriber's pending flag stays raised. The reader takes the sample when its `WaitSet` next wakes, at the latest at the housekeeping tick (1 s). A cycle input is `Stale` past its `silence_ms`. | — | R (cycle input), U (callback, until the next wake-up) | AoU-21 |
| FM-102 | The `WaitSet`'s bell cannot be created | `/dev/shm` full or not writable; 512 bells in the domain or 256 in the process | The `WaitSet` is not created (backend code 32). | §3.10 | C at start | |
| FM-103 | The wait fails | `FUTEX_WAIT` returns an error other than `EINTR`, `EAGAIN` or `ETIMEDOUT` | The run ends with backend code 34 and a log line, and returns the failure. A signal (`EINTR`) only starts the next turn. | — | R | AoU-04 |
| FM-104 | The wait ends late | Scheduling; interrupts; timer slack, 50 µs by default for a thread that is not real-time | A missed tick is counted (FM-33). A late input is judged by its age (FM-16). | `hypha_shm/waitset_timed_wake` | R | AoU-25 |
| FM-105 | The wait never ends | Kernel defect; the thread is stopped | As FM-31. | — | U | AoU-01 |
| FM-106 | The monotonic clock jumps forward or runs fast | Clock-source defect; a time daemon that speeds the clock up (slew) | Ages grow early: inputs turn `Stale`, and periods are counted as missed. | — | R | AoU-26 |
| FM-107 | The monotonic clock stops or runs slow | Clock-source defect; a time daemon that slows the clock down (slew); the host suspends (`CLOCK_MONOTONIC` stops in suspend) | Ages do not grow: an old input stays `Usable`. Timers run late without a count. | — | U | AoU-01, AoU-26 |
| FM-108 | SIGINT or SIGTERM does not stop a node | The application blocks the signal or replaces the handler | The node runs on until a supervisor ends it (FM-40). | — | U | AoU-16 |
| FM-109 | Another process signals or traces a node | A process of the domain's UID, or root | SIGSTOP or a tracer acts as FM-31; SIGKILL as FM-40. | — | U | AoU-12 |
| FM-110 | Standard error is not read | A full pipe or socket | The line is dropped and counted. The next line written says how many were lost. The thread does not wait. | `hypha_log/console_nonblocking` | R | |
| FM-111 | A thread gets no CPU in time | Priority; other work on the CPU; real-time throttling; interrupts | A timer or a cycle counts the periods it missed (FM-33). A callback that starts late is not counted (FM-32). No deadline is guaranteed. | — | R (period), U (callback) | AoU-01, AoU-25 |
| FM-112 | The kernel ends a process for want of memory | The host runs out of memory; the OOM killer | As FM-40. The process it ends can be the safety-related one. | — | F | AoU-27, AoU-29 |

#### FM-97: details

A subscriber maps the slot chunks `PROT_READ` and only its own region writable (`SHM-D2`).
A stray write therefore faults when it hits a payload, a slot header, the publisher's masks
or the region of another subscriber.

#### FM-98: details

- A loan and a receive look for dead nodes every 5 s, and need the lock to remove one. They try
  the lock once. When another holder has it, they go on and try again a second later.
- A receive of a wildcard subscription joins each new topic that matches. It waits for the lock
  then, at most 2 s. When it does not get the lock, it goes on and tries again at the next
  receive.

#### FM-100: details

| | The kernel refuses the call | The bell is gone |
|---|---|---|
| Seen as | A log line at debug level | Nothing. An internal counter grows that the C interface does not give |
| Pending flag of the subscriber | Lowered | Stays raised |
| The next send | Tries the wake-up again | Makes no wake-up |
| The sample is read | At the next send to that subscriber | When a `WaitSet` that has the subscriber next wakes, at the latest at the housekeeping tick (1 s) |

### 3.8 Freedom from interference between processes

- Process isolation: the kernel keeps the private memory of each process out of reach of
  other processes. A fault of one node reaches another only through the domain's files, a
  signal, a tracer, or the CPU and memory that they share.
- The domain's files: each file has mode 0600 in a directory of mode 0700. A domain directory
  of another UID or GID is refused (FM-91). Every process of the dedicated UID, and root, can
  still write any file of the domain, signal its processes and trace them (FM-92, FM-109).
  AoU-12 covers this.
- Payloads: a stray write in a subscriber ends that subscriber and cannot change what other
  readers see (FM-97). Every port of the stream can write the control segment (FM-96, O-1).
  What a subscriber writes in its own region refuses no loan and costs no other subscriber a
  frame (FM-126).
- Time: the scheduler shares the CPU between processes. AoU-25 makes the safety-related
  threads win. A late thread is counted, not prevented (FM-104, FM-111).
- Resources: every process of the host shares `/dev/shm` and the memory (FM-93, FM-112).
  AoU-06 and AoU-27 bound them.
- A kernel fault that hypha cannot detect rests on AoU-23. The watchdog and the safe state of
  AoU-01 remain the last measure.

### 3.9 The C++ SDK

The C++ SDK is part of the item. These are its own failure modes. It shares others with the
library: a callback or a step that throws (FM-06, FM-30), an allocation that fails (FM-53)
and a library of another ABI revision (FM-71).

| ID | Failure mode | Cause | Effect and measure | Evidence | Class | Covered by |
|---|---|---|---|---|---|---|
| FM-119 | A payload does not decode as its typed message | A publisher of another definition with the same MD5; a damaged payload that passed the CRC | The decoder checks every length before it allocates, and refuses trailing bytes. A cycle input refuses the sample, counts it (`undecodable`) and keeps the value before. A plain subscriber drops the sample and logs it; no counter tells the application. | FSR-10, FSR-11; `cxx:test_ros_serialization_bounds`, `cxx:test_cycle_step_faults` | C | |
| FM-120 | An encoded message exceeds its loan or the topic's limit | Wrong sizing | Nothing is sent. `publish` returns false with `TooLarge`, and a loan is refused with `TooLarge`. A cycle output fails the run with `TooLarge` and a line that names the output, the topic and the bound. | FSR-06; `cxx:test_publish_receive_status`, `cxx:test_typed_loan`, `cxx:test_ros1_codec_encode` | R | AoU-05 |
| FM-121 | A typed loan is misused before its send | Application defect: a loan that was moved from, belongs to another publisher, is one too many, or outlives its node | The publish is refused with `InvalidArgument`, `LoanLimit` or `InvalidState`. A refused publish takes no sequence number. | FSR-06; `cxx:test_typed_loan_contract` | R | |
| FM-122 | A loan's bytes are written after its publish | Application defect: a span kept past `publish` | The frame's CRC was computed at the send, so a subscriber refuses the changed frame and counts it (`corrupt_payload`). The sender is not told. | FSR-10; `cxx:test_typed_loan_contract` | C | AoU-10 |
| FM-123 | A parameter read finds no value, another type, a value out of range or a list element of another kind | Configuration error | `required` and `optional` throw `ParameterError`. It names the key, the index of a list element and what was found. A malformed value is not replaced by the default. The node stops before it uses the value. | FSR-18; `cxx:test_parameters`, `cxx:test_config_views`, `cxx:test_parameter_lists` | C at start | |
| FM-124 | A view of a `ConfigFile` is used after the file is destroyed | Application defect | Undefined behaviour: a `ConfigView` or `ConfigList` borrows the file. Values are returned by copy, so a value read before stays valid. | — | U | AoU-30 |
| FM-125 | A publisher or loan is used after its session ends | Application defect | The publish is refused with `InvalidState` and nothing is sent. A stale timer or subscriber handle does not detach a registration of a later node. | FSR-45; `cxx:test_node_session_ownership`, `cxx:test_handle_lifetime` | R | |

### 3.10 Unit tests by failure mode

The tables cite this section where a unit test shows the row.

- FM-01
  - `unit:hypha_shm::fault_tests::corruption::a_subscriber_that_never_lets_go_is_expelled_and_costs_nobody_else`
  - `unit:hypha_shm::fault_tests::kill::a_subscriber_killed_at_any_step_leaves_no_slot_held`
- FM-10
  - `unit:hypha_shm::fault_tests::kill::a_publisher_killed_at_any_step_leaves_only_whole_frames`
  - `unit:hypha_shm::fault_tests::churn::churn_on_one_thread_accounts_for_every_frame_and_holds_no_slot_at_the_end`
  - `unit:hypha_shm::fault_tests::corruption_process::frames_damaged_from_another_process_are_refused_and_counted`
- FM-11
  - `unit:hypha_shm::fault_tests::corruption_process::frames_damaged_from_another_process_are_refused_and_counted`
- FM-13
  - `unit:hypha_shm::fault_tests::corruption::a_peer_that_writes_into_the_shared_words_costs_samples_never_the_process`
  - `unit:hypha_shm::fault_tests::corruption_process::frames_damaged_from_another_process_are_refused_and_counted`
- FM-14
  - `unit:hypha_shm::fault_tests::churn::churn_on_threads_keeps_order_and_holds_no_slot_at_the_end`
  - `unit:hypha_shm::fault_tests::chunks_process::t1_a_child_reader_misses_nothing_while_63_readers_join_and_leave_in_bursts`
  - `unit:hypha_shm::fault_tests::chunks_process::t5_four_sender_threads_with_joins_and_leaves_keep_a_child_reader_gap_free`
- FM-15
  - `unit:hypha_shm::fault_tests::churn::churn_on_one_thread_accounts_for_every_frame_and_holds_no_slot_at_the_end`
  - `unit:hypha_shm::fault_tests::chunks_pressure::queued_frames_of_a_publisher_that_leaves_inside_a_refresh_are_received`
- FM-23
  - `unit:hypha_shm::fault_tests::corruption::any_value_in_any_shared_word_gives_a_documented_result`
  - `unit:hypha_shm::fault_tests::corruption_process::control_words_written_from_another_process_cost_samples_never_the_survivor`
- FM-40
  - `unit:hypha_shm::fault_tests::kill::a_subscriber_killed_at_any_step_leaves_no_slot_held`
  - `unit:hypha_shm::fault_tests::storm::peers_killed_at_any_moment_cost_the_survivors_nothing`
  - `unit:hypha_shm::fault_tests::crash::a_node_that_dies_at_any_step_is_reclaimed_whole`
  - `unit:hypha_shm::subscriber::tests::a_wildcard_joins_a_later_stream_after_a_registry_writer_died`
- FM-50
  - `unit:hypha_shm::fault_tests::chunks_process::t3_tmpfs_a_full_dev_shm_stops_a_join_never_a_send` (by hand, O-10)
- FM-51
  - `unit:hypha_shm::control::tests::the_sixty_fifth_endpoint_of_either_kind_is_refused_with_its_limit_named`
- FM-72
  - `unit:hypha_shm::control::tests::a_control_segment_that_is_not_of_this_build_is_refused_and_named`
  - `unit:hypha_shm::registry::tests::a_registry_file_of_another_kind_is_refused`
  - `unit:hypha_shm::wake::tests::a_corrupt_bell_table_magic_is_refused`
  - `unit:hypha_shm::discovery::tests::a_listing_leaves_out_the_streams_it_cannot_read`
  - `unit:hypha_shm::fault_tests::chunks_units::a_chunk_of_another_build_is_named_once`
- FM-90
  - `unit:hypha_shm::fault_tests::exhaust::a_node_short_of_descriptors_is_refused_cleanly_and_recovers`
- FM-91
  - `unit:hypha_shm::domain::tests::a_domain_directory_that_cannot_be_used_is_refused_with_its_name`
  - `unit:hypha_shm::domain::tests::a_domain_directory_open_to_a_group_or_others_is_refused`
- FM-97
  - `unit:hypha_shm::fault_tests::corruption::a_subscriber_maps_only_its_own_region_writable_and_slots_read_only`
- FM-98
  - `unit:hypha_shm::registry::tests::a_lock_that_stays_held_is_refused_after_the_timeout`
- FM-99
  - `unit:hypha_shm::registry::tests::an_unlocked_node_file_is_a_dead_node`
- FM-100
  - `unit:hypha_shm::wake::tests::a_wake_that_finds_no_bell_is_counted_as_failed`
  - `unit:hypha_shm::wake::tests::a_bell_table_that_cannot_be_opened_or_sized_is_refused`
- FM-101
  - `unit:hypha_shm::wake::tests::a_wake_during_a_move_to_another_waitset_rings_the_new_bell`
- FM-102
  - `unit:hypha_shm::wake::tests::a_waitset_is_refused_when_the_bell_table_is_full_and_leaves_no_slot`
- FM-113
  - `unit:hypha_shm::fault_tests::chunks::t3_a_refused_growth_stops_a_join_never_a_send`
  - `unit:hypha_shm::fault_tests::chunks::t12_a_class_growth_with_no_room_fails_that_loan_alone`
  - `unit:hypha_shm::fault_tests::chunks::a_class_grows_with_every_subscriber_slot_taken`
  - `unit:hypha_shm::fault_tests::chunks_units::a_unit_refused_at_any_file_leaves_no_file_of_it`
  - `unit:hypha_shm::fault_tests::chunks_process::t3_tmpfs_a_full_dev_shm_stops_a_join_never_a_send` (by hand, O-10)
- FM-114
  - `unit:hypha_shm::fault_tests::chunks_units::a_waiting_subscriber_warns_after_2_s_of_steady_time`
  - `unit:hypha_shm::fault_tests::chunks::t3_a_refused_growth_stops_a_join_never_a_send`
  - `unit:hypha_shm::fault_tests::chunks::frames_sent_while_an_admission_is_refused_are_owed_to_a_subscriber_that_was_there`
- FM-115
  - `unit:hypha_shm::subscriber::tests::a_chunk_that_cannot_be_mapped_fails_the_receive_and_is_tried_each_second`
  - `unit:hypha_shm::subscriber::tests::a_stream_that_cannot_be_mapped_keeps_no_other_stream_of_a_wildcard_waiting`
- FM-116
  - `unit:hypha_shm::fault_tests::chunks::a_reader_that_holds_samples_forever_stops_alone`
- FM-117
  - `unit:hypha_shm::control::tests::a_control_segment_that_is_not_of_this_build_is_refused_and_named`
  - `unit:hypha_shm::fault_tests::corruption::a_chunk_that_states_another_shape_is_refused`
  - `unit:hypha_shm::fault_tests::chunks_units::a_chunk_of_another_build_is_named_once`
- FM-118
  - `unit:hypha_shm::fault_tests::chunks_process::k7_a_killed_reader_s_unit_is_reclaimed_by_the_tick_with_no_other_join`
  - `unit:hypha_shm::fault_tests::chunks_process::k7_a_killed_publisher_s_port_is_reclaimed_by_its_subscriber`
  - `unit:hypha_shm::fault_tests::chunks::a_publisher_with_no_waitset_reclaims_a_dead_reader_at_its_loans_without_waiting`
- FM-126
  - `unit:hypha_shm::fault_tests::corruption::a_subscriber_that_never_lets_go_is_expelled_and_costs_nobody_else`
  - `unit:hypha_shm::masks::tests::a_hold_bit_counts_only_for_a_slot_the_publisher_handed_out`

## 4. Assumptions of use

The assumptions of use (AoU-01 to AoU-31) are in [safety-manual.md](safety-manual.md) §7.

## 5. Open items

| ID | Item | From |
|---|---|---|
| O-1 | Can a node keep running, without losing data or refusing calls, after damage to the shared control state? Section 5.1 gives what is shown and what is open. | FM-23, FM-96 |
| O-10 | The test that fills a real `/dev/shm` needs a tmpfs mount of its own. No automatic run executes it. It passed by hand on 2026-12-22. | FM-50, FM-113 |
| O-7 | This analysis has one author. It needs a review by a second person (#855) and by an integrator with a real hazard list. | 1 |

### 5.1 O-1: damage to the shared control state

The control state is the slot masks, the rings and the tables of `hypha_shm`.

Shown: such damage cannot reach the private memory of a node, and no loop runs without a
bound ([safety-manual.md](safety-manual.md) §2). A write into a subscriber's own region costs
that subscriber alone (FM-126). The fault tests write these words:

- In a subscriber's region: every ring entry, every hold bit, and the generation, head and
  tail of the ring.
- In the control segment: chosen words of the header, of a publisher entry and of a
  subscriber entry.
- In a slot chunk: the slot count of its header.
- In the region and the control segment: about 1,000 more words that a fixed seed picks. They
  reach less than half of the words of the control segment.

A second process repeats the writes that go through a file, and the survivor behaves the same
way.

Not shown: the tests do not write every word of the control segment. They write no word of the
bell table or of the registry table while a node uses it.

Open: hypha does not repair damaged control state while it runs. AoU-28 tells the system to
restart the domain. A system that must keep running through a transport fault needs more, and
no work on it is planned.

## 6. Closed items

An ID is not used again.

| ID | Closed | Result |
|---|---|---|
| O-2 | 2026-12-14 | What happens when an allocation fails: FM-53 and AoU-29. |
| O-3 | 2026-12-14 | Two hypha versions in one domain: FM-72. Mixing versions stays forbidden in operation (AoU-19). |
| O-4 | 2026-11-25 | A publisher killed with an unsent loan, and a node killed between two sends of one step: `hypha_sdk/peer_kill_isolation`. The second test uses a peer that sends as a cycle does, because a cycle has no point to kill it between two sends. |
| O-5 | 2026-12-14 | Damage written by another process: FM-10, FM-11, FM-13 and FM-97. FM-12, FM-14 and FM-18 are tested in one process, because a byte that another process changes fails the checksum first. |
| O-6 | 2026-12-14 | The failure modes of the C++ SDK: section 3.9. |
| O-8 | 2026-11-20 | A cycle node destroyed from a callback of its running `WaitSet` leaked memory. Corrected and tested by `hypha_node/runtime`. |
| O-9 | 2026-11-20 | Two data races that ThreadSanitizer reported were false reports: the library was not instrumented. The Linux run instruments it since 2026-12-19 and reports no race. |
