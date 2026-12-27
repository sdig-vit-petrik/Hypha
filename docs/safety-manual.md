# Safety manual

What an integrator needs to use hypha in a safety function: what hypha does, what it
needs, and what the integrator must do. It follows IEC 61508-3 Annex D for a software
element developed without a specific system in mind. One author wrote it; nobody else
has reviewed it. Each fact is owned by the document it links to.

Readers: an integrator who writes the safety case of a system that uses hypha.

## 1. The claim

hypha is SIL 0 software. In these documents "SIL 0" means that no safety integrity is
claimed. IEC 61508 defines only SIL 1 to SIL 4. EN 50716 calls the level below SIL 1 basic
integrity, and hypha does not claim that level either.

- Nobody has assessed hypha, and it claims compliance with no standard.
- The goal of the project is a claim of SIL 1 to IEC 61508-3 on Linux
  ([safety-plan.md](safety-plan.md)). The goal is not a claim.
- An integrator who uses hypha in a safety function carries the whole argument. In that
  system hypha is software of unknown pedigree, and this document is engineering information.
- hypha has no safety function of its own. It detects communication and execution faults and
  reports them. What a fault means, and the safe state, belong to the application.
- For a rail system, [rail-standards.md](rail-standards.md) maps hypha to EN 50159 and
  EN 50716.

| | |
|---|---|
| Item | The library `libhypha_ffi`, its C interface (`hypha/hypha_ffi.h`) and the C++ SDK headers (`hypha/`, `ros/` and the directories of the standard message packages, such as `std_msgs/` and `hypha_msgs/`) |
| Version | The release tag; the C ABI revision of `abi.revision` is part of the library file name |
| Build | The vehicle build of the library (`--no-default-features`), as [safety-plan.md](safety-plan.md) §1 defines it: no simulated time, replay, step harness or bus listing |
| Platform | Linux on amd64 or arm64, one host ([release-policy.md](release-policy.md) §3), with a kernel set up as AoU-23 to AoU-27 state |
| Function | Publish-subscribe communication between processes of one host over shared memory, with a checked frame around each message; periodic and triggered cycles with supervised inputs; timers; node parameters |
| Not in the item | The tools (`hypha topic`, `record`, `play`, `launch` and the others), the ROS 1 bridge, the Foxglove adapter, simulated time and replay, the Rust SDK of the tools, the examples |

## 2. Certification scope

What an assessment of hypha for a claim above SIL 0 would cover, on the Linux target.
No such assessment exists.

| | |
|---|---|
| In scope: the checks | `hypha_wire` (the frame and its CRC-32C, computed in-tree), `hypha_time`, `hypha_core` and `hypha_cycle` (capture, verdict, supervision) |
| In scope: the crates that carry them | `hypha_node`, `hypha_shm`, `hypha_sys` and `hypha_ffi` |
| In scope: linked beside them | `hypha_log`, `hypha_msgdef`, `hypha_msgs`, and the parameter-file parser (`toml` and the crates it pulls in). `hypha_replay` is linked only outside the vehicle build |
| In scope: the C++ SDK | The headers of §1 and the static library `libhypha_cxx.a` |
| Pre-existing, not assessed by this project | The Linux kernel ([failure-analysis.md](failure-analysis.md) §3.7, AoU-23); the Rust `std` and the compiler; the `libc` crate; the C++ runtime ([dependency-assessment.md](dependency-assessment.md) §4) |

The first two rows are the safety kernel
([architecture/safety-kernel.md](architecture/safety-kernel.md)). The crates of the third row
are not part of it, but they run in the same process and nothing shows that they are
independent of it. An assessment therefore covers them too.

The argument is fail-stop:

- A fault in the item or the kernel that the checks do not catch is treated as a failure
  of the node: it may hang, crash or stop.
- The system then reaches its safe state by the watchdog outside the hypha processes
  (AoU-01). No message from hypha is needed for that.

Memory isolation is requirement TR-11 of
[dependency-assessment.md](dependency-assessment.md) §3. It is argued, and the argument is
tested by fault injection (`crates/hypha_shm/src/fault_tests`,
[failure-analysis.md](failure-analysis.md)).

- `hypha_shm` forbids `unsafe`. It reaches shared memory only through `hypha_sys`, which hands
  out 64-bit atomics and initialized bytes. Each view is checked against its mapping
  ([architecture/shm-transport.md](architecture/shm-transport.md) §8).
- Any value in a shared mapping is therefore a valid value to the code that reads it. It
  cannot make that code write outside the mapping into the memory of the process.
- A damaged control part can give a wrong slot, a lost sample, or a refused send or
  subscribe.
- A write into a subscriber's own region refuses no loan. A publisher decides from its own
  record which slot is free, and expels a subscriber that holds more than it may (`SHM-P5`,
  FM-126).
- After such a write, no loop over those words runs longer than its ring or pool (`SHM-R5`).
  When a peer keeps writing a ring's `head`, a receive gives up after as many tries as the ring
  has entries, and returns nothing.
- The fault tests write chosen and seeded values into the shared words, also from a second
  process. They do not reach every word ([failure-analysis.md](failure-analysis.md) §5.1). The
  tests also kill a peer at each step of a loan, a send, a receive and a release.
- The frame checks refuse a wrong frame that this delivers (FM-96). A lost frame shows as a
  gap, a `Stale` input or silence.

The argument does not cover:

- The `unsafe` code of the item, which no second person has reviewed. It is in `hypha_sys`, in
  `hypha_ffi`, and in the hardware CRC-32C kernels of `hypha_wire` (`crc32c/aarch64.rs`,
  `crc32c/x86_64.rs`). [rust-style.md](rust-style.md) lists these places.
- A payload that another process changes while it is read. `hypha_sys` gives the payload as a
  Rust byte slice, and the Rust language does not define a read of a slice whose bytes change.
  A publisher does not write a slot that a reader holds, so this needs a faulty peer.
- A bounded time for every call (TR-12), which rests on AoU-01 alone.

The limit: the checks run in the same process and address space as the transport, the
log engine and the rest of the item. The argument holds only where stopping is safe. A
system that must keep running through a transport fault needs more ([failure-analysis.md](failure-analysis.md) O-1).

## 3. Functions and safety requirements

The safety requirements are the requirements of class SR in
[requirements-specification.md](requirements-specification.md). Each one names the
detection or the reaction it guarantees. [traceability.md](traceability.md) maps each to
the failure modes it guards against and to its tests.

| Function | Safety requirements |
|---|---|
| Sending | FSR-06, FSR-38 |
| The frame and its checks | FSR-05, FSR-09, FSR-10 |
| Supervised cycle inputs | FSR-11, FSR-39 |
| Execution | FSR-13, FSR-15, FSR-46, NFR-09 |
| Time | FSR-16 |
| Start-up and configuration | FSR-18, FSR-25, FSR-40, FSR-45 |
| Faults of other processes | FSR-27 |
| Logging | FSR-36 |

## 4. The safety subset of the C interface

The C functions a safety function may call. Every function of `hypha/hypha_ffi.h` has one
mark: `subset`, or `not needed`. `scripts/check-features.sh` (run by `./check.sh`) fails
when a function has no mark or two, or when a marked function no longer exists.

| Area | Mark | Functions |
|---|---|---|
| ABI revision and status text | subset | `hypha_abi_revision` `hypha_last_error` |
| Time | subset | `hypha_clock_now_nanos` `hypha_clock_steady_now_nanos` `hypha_clock_is_sim_time` |
| Node | subset | `hypha_node_create` `hypha_node_destroy` `hypha_node_name` `hypha_node_ok` `hypha_node_shutdown` `hypha_node_state` `hypha_node_set_state` `hypha_topic_validate_public_name` |
| Publisher and loans | subset | `hypha_publish` `hypha_publisher_destroy` `hypha_publisher_subscriber_count` `hypha_publisher_loan_frame` `hypha_publisher_reserve_frame` `hypha_loan_shrink` `hypha_loan_send` `hypha_loan_drop` |
| Subscriber | subset | `hypha_subscribe_typed` `hypha_subscriber_state` `hypha_subscriber_topic` `hypha_subscriber_destroy` |
| WaitSet | subset | `hypha_node_default_waitset` `hypha_waitset_attach_subscription` `hypha_waitset_attach_timer` `hypha_waitset_detach` `hypha_waitset_next` `hypha_waitset_done` `hypha_waitset_request_stop` `hypha_waitset_request_failure` |
| Cycle registration | subset | `hypha_cycle_create` `hypha_cycle_bind_input` `hypha_cycle_bind_input_supervision` `hypha_cycle_bind_output` `hypha_cycle_set_trigger` `hypha_cycle_commit` `hypha_cycle_destroy` |
| Cycle step: inputs | subset | `hypha_cycle_image_sample` `hypha_cycle_image_held` `hypha_cycle_image_alive` `hypha_cycle_image_binding` `hypha_cycle_image_reject_sample` |
| Cycle step: outputs | subset | `hypha_cycle_emission_reserve` `hypha_cycle_emission_commit` `hypha_cycle_emission_set_deadline` `hypha_cycle_emission_lend` `hypha_cycle_emission_send` `hypha_cycle_emission_return` |
| Cycle state | subset | `hypha_cycle_state` `hypha_step_set_state` |
| Simulated clock and replay | not needed | `hypha_clock_enable_sim_time` `hypha_clock_disable_sim_time` `hypha_clock_set_sim_time` `hypha_clock_advance_sim_time` `hypha_cycle_set_clock_driver` `hypha_cycle_expect_participant` |
| Parameter file | not needed | `hypha_config_create` `hypha_config_destroy` `hypha_node_config` `hypha_config_unread_keys` `hypha_config_check_unread` `hypha_config_key_hint` `hypha_config_ignore` `hypha_config_resolve_key` `hypha_config_value` `hypha_config_list_len` `hypha_config_list_value` `hypha_param_topic` `hypha_param_validate_number` `hypha_param_validate_nonempty` `hypha_cycle_set_class_based` |
| Discovery and reported checks | not needed | `hypha_graph_snapshot` `hypha_graph_snapshot_nodes` `hypha_graph_node` `hypha_graph_topic` `hypha_graph_destroy` `hypha_node_check_declare` `hypha_node_check_set` `hypha_node_check_release` `hypha_node_checks_tick` |
| Exit classes | not needed | `hypha_lifecycle_end` |
| Log engine | not needed | `hypha_log_module_register` `hypha_log_enabled` `hypha_log_write` |
| Headless step cycle (test harness) | not needed | `hypha_step_cycle_create` `hypha_step_cycle_destroy` `hypha_step_cycle_bind_input` `hypha_step_cycle_bind_output` `hypha_step_cycle_begin` `hypha_step_cycle_end` `hypha_step_cycle_sent_count` `hypha_step_cycle_sent_message` `hypha_step_cycle_deadline` `hypha_step_cycle_input_silence` `hypha_step_cycle_deliver_input` `hypha_step_cycle_set_input` |

Notes on the marks:

- `hypha_clock_is_sim_time` is in the subset so that an application can check AoU-17 at
  start.
- `hypha_node_state`, `hypha_step_set_state` and `hypha_node_set_state` are in the subset because
  AoU-04 needs the state of the node.
- A safety function calls `hypha_node_create` with a null `config` and no parameter file.
  It sets the limits of a supervised input in code, with
  `hypha_cycle_bind_input_supervision`.

What the subset does not show:

- It limits what the application calls, not what the library runs. A subset call still
  runs code of the areas marked `not needed`: `hypha_node_create` installs the log
  engine and reads the simulated-time setting. That code stays in scope (§2).
- It is a list of C functions. The C++ SDK is not inside it: `libhypha_cxx.a` calls
  `hypha_config_create` at start, and its logging headers call the `hypha_log_*`
  functions.
- `not needed` says a safety function can do without a function, not that applications
  do not use it ([usage-evidence.md](usage-evidence.md)).

## 5. Configuration constraints

- Build the application and the library from one release. A different C ABI revision is
  refused at start.
- Give each publisher of a variable-size message a payload limit (AoU-06,
  [cpp-api/qos.md](cpp-api/qos.md)). Without one the memory of the topic grows with the
  largest message. A fixed-size message needs no limit.
- Every topic admits 64 publishers and 64 subscribers, and no node declares other limits. A
  65th endpoint is refused with `ResourceLimit`. Tools and bridges count.
- A domain holds at most 512 `WaitSet`s and graph watches, and one process at most 256. A node
  has one `WaitSet`. One more is refused with backend code 32 (FM-102). Tools and bridges count.
- Choose the queue depth of each subscriber from 1 to 256 (default 32, AoU-07). A deeper queue
  is refused with `InvalidArgument`.
- A node refuses to start on a missing, malformed or unknown parameter. Treat that as a
  deployment fault, not a case to retry.
- Give each system on a host its own domain and its own UID. The environment variable
  `HYPHA_DOMAIN` sets the domain of a process.
- Create every node of a safety function with a null `config` and no parameter file
  (§4).
- Set up the kernel and the host as AoU-23 to AoU-27 state.

## 6. Reaction to detected faults

What the application sees for each fault that hypha detects, and what it must do. The
effect and the measure of each fault are in [failure-analysis.md](failure-analysis.md) §3, under its ID.

| Fault | Failure modes | The application sees | The application or the system must |
|---|---|---|---|
| A send cannot be accepted | FM-01, FM-02, FM-120 | The call returns at once with `PoolExhausted` or `TooLarge`; in a cycle the run fails | Treat it as a defined case (AoU-05) |
| The shared-memory volume is full | FM-50, FM-93, FM-113 | A new publisher is refused with `ResourceLimit`. A new subscriber waits. A loan of a larger size class fails with `ResourceLimit`. Open ports go on | Size the volume (AoU-06, AoU-24) and treat a refused loan as a defined case (AoU-05) |
| A loan or a publisher is misused | FM-121, FM-125 | The publish is refused with `InvalidArgument`, `LoanLimit` or `InvalidState` | Treat it as a defect of the application |
| A step or its outputs fail | FM-05, FM-06, FM-53 | The run fails. A failed step sends no output. Outputs sent before a failed send are not withdrawn | Send values that must be consistent in one message (AoU-11) |
| A frame is wrong | FM-10 to FM-14, FM-18, FM-20a, FM-96, FM-119, FM-122 | Nothing: the frame is refused and counted in the integrity counters of the subscriber. A payload that does not decode is counted for a cycle input and logged for a plain subscriber | Read the counters and treat growth as a finding (AoU-04) |
| A frame is lost | FM-15, FM-34 | The next frame; `loss.sequence` of `hypha_subscriber_state` and the cycle's discard counts grow | Size queues and budgets so that a loss is a fault (AoU-07) |
| A subscriber waits for a publisher | FM-114 | `waiting_publishers` of `hypha_subscriber_state` is above 0, and a warning is logged after 2 s | Check it before operation begins (AoU-24) |
| A receive is refused | FM-115, FM-116 | `ResourceLimit` when a chunk cannot be mapped; `BorrowLimit` when the application holds too many samples | Set the lock limit (AoU-24); treat `BorrowLimit` as a defect of the application (AoU-04) |
| A subscriber is expelled | FM-126 | One error line; the input turns `Stale` | Treat it as damage to the transport and restart the domain (AoU-28) |
| An input is late or silent | FM-16, FM-17, FM-19, FM-36, FM-73, FM-95, FM-101, FM-104, FM-106 | The verdict `Stale` or `NeverArrived`, or a stagnant input; a read reports the value unavailable | Read the verdict before the value (AoU-02, AoU-03) |
| A period is missed | FM-33, FM-104, FM-111 | The missed count of the timer or cycle | Watch the counts (AoU-04); a watchdog outside covers lateness (AoU-01) |
| A callback fails | FM-30 | The C++ SDK logs a throwing callback and fails the run with `Panic`; a cycle step counts its failure in `Cycle::health()` | Watch the run's status, the log and the cycle's count (AoU-04) |
| A wake-up fails | FM-24, FM-100 | A line at debug level when the kernel refuses the call; else nothing | A supervised input or a watchdog for data a safety function needs (AoU-21) |
| A callback is slow | FM-32 | The slow callback is logged and counted. A callback that starts late because of it is not | Keep other work out of the process (AoU-15); a watchdog outside covers lateness (AoU-01) |
| The wait fails | FM-103 | The run returns a failure | Treat it as a fault of the node |
| A `WaitSet` is used by two threads | FM-37 | `InvalidState`, and nothing changes | Treat it as a fault of the application's threading (AoU-22) |
| Creation is refused | FM-42, FM-51, FM-52, FM-70, FM-71, FM-72, FM-90, FM-91, FM-98, FM-102, FM-117, FM-123 | The creation of a node, an endpoint or a `WaitSet` fails with an explicit status and a log line, for example `InvalidArgument`, `ResourceLimit` or `Backend`. A parameter read throws `ParameterError` | Treat it as a deployment fault, not a case to retry (§5) |
| The node's process ends | FM-35, FM-40, FM-53, FM-94, FM-97, FM-112, FM-118 | Other nodes see silence: their inputs turn `Stale` | Reach the safe state by the watchdog (AoU-01) and restart under a supervisor (AoU-16) |
| hypha finds its own state broken | — | The process aborts after the line `hypha: fail-stop: <reason>` on standard error (`hypha_sys::fail_stop`) | As when the process ends: the watchdog (AoU-01) and a supervisor (AoU-16) |
| Standard error is not read | FM-110 | Log lines are dropped and counted; the next line says how many | Keep the hot path silent (AoU-20) |
| The wall clock steps; nodes start in another order | FM-43, FM-60, FM-62 | Nothing: timers, ages and connections are not affected | — |

## 7. Assumptions of use

What the integrator must ensure. Each is a condition of any claim made for hypha. The
failure modes that each one covers are in the Covered by column of
[failure-analysis.md](failure-analysis.md) §3.

| ID | Assumption |
|---|---|
| AoU-01 | The system has a watchdog outside the hypha processes and a safe state that is reached without any message from hypha. It covers a process that hangs, dies, or is late. hypha gives no deadline guarantee. |
| AoU-02 | Every input of a safety function is a supervised cycle input with a `silence_ms`. The step reads the verdict before the value and treats `Stale` and `NeverArrived` as defined cases. |
| AoU-03 | A plain `hypha::Node` subscriber is not used for an input of a safety function, or the application judges age and loss itself from the sample's send time and `missingSequences()`. |
| AoU-04 | The system reads the counters and `~/state` of every safety-related node in operation and treats a growing fault counter as a finding (details below). |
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
| AoU-19 | One domain runs one hypha version. A version change stops every process and resets the shared memory of the domain (details below). |
| AoU-20 | A thread of a safety function does not log to a sink that can block, or its log level keeps the hot path silent. |
| AoU-21 | A callback subscription whose data a safety function needs has its own check that the data keeps arriving: a cycle input with `silence_ms`, or a watchdog. hypha does not detect a sample left unread by a lost wake-up. |
| AoU-22 | One thread at a time uses a `WaitSet`. The application treats `InvalidState` from a `WaitSet` call as a fault of its own threading (details below). |
| AoU-23 | The integrator accepts the Linux kernel as pre-existing software (IEC 61508-3 7.4.2.12) for the failures of class U in [failure-analysis.md](failure-analysis.md) §3.7. Operation uses the kernel build the system was validated on. `/dev/shm` is a local tmpfs. The kernel has `CONFIG_SHMEM`, `CONFIG_TMPFS`, `CONFIG_FILE_LOCKING`, `CONFIG_UNIX` and `CONFIG_HIGH_RES_TIMERS`. |
| AoU-24 | The memory of the safety-related processes is resident, and it is reserved and admitted before operation begins (clauses below). |
| AoU-25 | On the aarch64 target the kernel is built with `PREEMPT_RT`. The safety-related threads run under `SCHED_FIFO` or `SCHED_RR`, above all work of lower integrity, on CPUs the integrator chooses. The integrator sets the real-time throttling (`kernel.sched_rt_runtime_us`) by analysis. |
| AoU-26 | The host does not suspend in operation. Its clock source keeps `CLOCK_MONOTONIC` within the rate tolerance of the safety function. |
| AoU-27 | The host cannot run out of memory in operation, or the safety-related processes are exempt from the OOM killer (`oom_score_adj` of -1000) and memory cgroups limit the other processes. |
| AoU-28 | The system treats a lasting effect of damaged transport state as a fault of the transport: it stops every process of the domain, resets the shared memory and starts them again (details below). |
| AoU-29 | The memory of the host and of each safety-related process is sized for the worst case, so that no allocation fails in operation (details below). |
| AoU-30 | An application keeps a `hypha::ConfigFile` alive while it uses a `ConfigView` or `ConfigList` of it: the views borrow the file, and nothing detects a view used after the file is destroyed (FM-124). A value read through a view is a copy and stays valid. |
| AoU-31 | A process does not `fork` without `exec` after it created a node (details below). |

### AoU-04: details

- `state` and `reason` are what the step of the application returned. hypha does not check them: a
  step that ignores a stale input can return `READY`.
- The `inputs`, the `checks` and the counters are hypha's own judgement. Read them beside the state.

### AoU-19: details

The reset is `hypha clean`, run with the domain stopped ([tools/running.md](tools/running.md)).
That tool is outside the item. The integrator qualifies it, or resets the memory by other
means.

### AoU-22: details

- Between runs any thread may use the `WaitSet`, one at a time.
- During a run only the thread that runs it uses the `WaitSet`. Other threads make only the
  calls that the C header allows during a run.
- A call or a run that breaks this is refused with `InvalidState` and changes nothing (FM-37).

### AoU-24: clauses

A port grows by adding a chunk, which is reserved whole in `/dev/shm` when it is made
([architecture/shm-transport.md](architecture/shm-transport.md) §6.5). Mapped memory never
moves.

1. Resident memory. The host has no swap, or each safety-related process locks its memory. To
   lock it, the process calls `mlockall(MCL_CURRENT | MCL_FUTURE)` before it creates a node, or
   it runs with `HYPHA_MLOCK=1`.
2. Admission before operation. A system that must not reserve memory in operation starts all
   its subscribers before operation and lets each publisher admit them. One loan or the graph
   event does that. A subscriber that joins later makes its publisher reserve a chunk and a
   region. One that leaves releases them at the publisher's next housekeeping.
3. Start-up check. Before operation begins, every subscriber of a safety function has
   `waiting_publishers` 0 (`hypha_subscriber_state`) and receives. A refused growth leaves the
   new subscriber waiting, while the subscribers already admitted keep every frame.
4. Lock limit. With locked memory, `RLIMIT_MEMLOCK` covers the sum below, or the process has
   `CAP_IPC_LOCK`. `hypha topic pool` prints the rows.
   - The baseline of the process: `VmLck` in `/proc/<pid>/status` with no stream mapped.
   - For each port the process owns, the publisher row (`the publisher maps`).
   - For each port it reads, the subscriber row (`each subscriber maps`), at the most
     subscribers the topic has at once.
   - One control segment for each stream.
   - The peaks. A subscriber that left counts until the publisher's next housekeeping. The
     previous size class of a growable publisher counts until it drains.
5. Volume. `/dev/shm` covers the `/dev/shm` rows of every port and the control segments.

Effects to know:

- `HYPHA_MLOCK=1` calls `mlockall` with `MCL_ONFAULT` as well: a page is locked when it is
  first touched. The kernel still counts each mapping in full against `RLIMIT_MEMLOCK` when the
  mapping is made.
- A process that calls `mlockall` itself without `MCL_ONFAULT` makes every mapped pool resident
  in full.
- A node whose limit does not cover the baseline fails at creation. A subscriber whose limit is
  too low fails its receive with `ResourceLimit` (status 13).

### AoU-28: details

- hypha does not detect a stray write into the control part of a segment (slot masks, rings,
  tables). The effect is a lost sample, a refused send or subscribe, or an input that turns
  `Stale` (§2).
- When such an effect persists, the watchdog and the supervisor (AoU-01, AoU-16) restart the
  domain as for a version change (AoU-19).
- Only processes of the system can write a segment (AoU-12).

### AoU-29: details

- The sizing includes the shared memory (AoU-06) and the memory of the host (AoU-27).
- An allocation that fails inside the library aborts the process. hypha installs no allocator
  and no handler of its own.
- In the C++ SDK a failed allocation throws `std::bad_alloc`. The SDK reports it as a failed
  run, or as `ResourceLimit` where it catches it.
- The system treats the abort and the failed run as the failure of a node (AoU-01, AoU-16).

### AoU-31: details

- The copy would keep the node alive in the registry after its death, and it could write the
  shared memory of the domain (FM-127).
- A process that turns into a daemon does so before it creates its first node.
- Starting a child process with `fork` and `exec` at once is allowed. `posix_spawn`, `system`
  and the process types of the C++ and Rust standard libraries do that.

## 8. Known limits

hypha does not detect the failure modes of class U in
[failure-analysis.md](failure-analysis.md) §3. An assumption of use (§7) covers each. The
main ones are:

- a process or a callback that hangs (FM-31);
- wrong content sent with a valid checksum (FM-04);
- a message from the wrong sender on the right topic (FM-20);
- a change of the data after the check (FM-21);
- the age of the data of a plain subscriber (FM-16).

The transport (`hypha_shm` and the shared memory) is treated as a black channel. The frame
checks are the measures against corruption, repetition, wrong order, loss, delay and a wrong
address: a frame is bound to its topic. Two parts are missing:

- Nothing binds a frame to its sender.
- No residual error rate by frame size has been calculated, and none is planned. The figures
  that exist are in [communication-integrity.md](communication-integrity.md) §5: random
  corruption passes with a probability of about 2^-32.

A safety function whose integrity depends on the message content therefore applies AoU-09 and
AoU-10.

The open items of the analysis are in [failure-analysis.md](failure-analysis.md) §5. No
latency, load, endurance or start-up figure has been measured on a reference platform
(NFR-03, NFR-04, NFR-06 and NFR-11 of
[requirements-specification.md](requirements-specification.md)).

## 9. Evidence and its version

- The version of the evidence is the release tag and the C ABI revision of
  `abi.revision`, which is part of the library file name.
- [traceability.md](traceability.md) names the tests and the stated evidence of each
  requirement.
- The qualification report of `scripts/qualify.sh`, attached to each GitHub release,
  gives the result of every requirement on the release commit
  ([release-policy.md](release-policy.md) §4).
- The analyses: [failure-analysis.md](failure-analysis.md) (failure modes, kernel services, freedom from interference) and
  [dependency-assessment.md](dependency-assessment.md) (pre-existing software).
- The tools and the evidence that each is fit for use:
  [tool-qualification.md](tool-qualification.md).
- What the verification runs and what each run must show:
  [verification-plan.md](verification-plan.md).
- How the work is managed, and the roles not yet filled:
  [safety-plan.md](safety-plan.md).

On the target, the integrator's validation should show that:

1. Each safety-related input turns `Stale` within its limit when its producer is killed,
   stopped (SIGSTOP) and restarted.
2. The watchdog reaches the safe state when a safety-related process hangs.
3. Under the worst-case load, no loss counter of a safety-related input grows, and the
   cycle misses no period beyond the system's tolerance.
4. The shared-memory volume is not exhausted with every topic at its payload limit.
5. No tool or bridge process is present in the domain in operation.

## 10. Reporting a defect

A defect that lets an application use wrong, old or missing data without a fault
indication is reported privately ([SECURITY.md](../SECURITY.md)). State the release, the
ABI revision, the platform and the counters of the affected node.
