# Engineering traps

Read the relevant entry when changing transport, execution, schema, or tools. These are observed failure modes; `AGENTS.md` sets the active working rules.

- A publisher on wall time starves a simulated-time cycle. Its samples are
  stamped far past every replay deadline, so no step admits them, and the cycle
  reports `NeverArrived` with no error. The node logs `replay time base mismatch`.
  Run the publisher on the same time base as the replay.
- A test that asserts how fast the host is fails on a loaded host. Every test is
  deterministic: it asserts what the code computes or counts, never how soon the
  operating system answers. Assert the wait or deadline the code asks for (a cycle
  step's `scheduled_nanos`, its `missed_periods`), drive time with a simulated clock
  that the test moves (`common::replay::SimulatedClock`), count turns or wakes per
  event, or let a callback end the run and assert the stop reason. A time limit may only
  guard against a hang, in whole seconds; nextest ends a test after 180 s. A latency
  figure is a measurement (`hypha load`, `cargo bench`), not a pass/fail test, and a flaky timing
  test is rewritten, never given a wider window or a per-platform one (#64).
- Every limit has one source: the stream's policy (`hypha_core::port::qos`). The creator
  stamps it, with its node's name, in the stream's control segment, and every opener is
  checked against the stamp, so every creator creates the same stream whatever the start
  order. A publisher's allocation strategy and payload capacity are its own, not part of
  the policy. A subscriber sets only `buffer_size` (unset: the policy's `max_depth`, 32 for
  `default`), and a larger one is refused with `ResourceLimit`. A stale segment keeps old
  limits and fails the open; run `hypha clean` with the domain stopped (`./clean-shm.sh`
  for every domain of the host) after changing a value or upgrading hypha.
- **A growable publisher reserves its pool at its first slot size.** It creates one segment
  at its initial slot size and replaces it on growth. A port holds the slots its subscribers
  need (`qos::pool_samples_for`), and at most the policy's worst case
  `subscribers × (max_depth + 2) + 1 + loans` (`qos::pool_samples`), where `subscribers` is
  `max_subscribers` plus the 3 reserved observer slots (`qos::subscriber_capacity`): 649 samples
  for `default`, 1,091 for the framework topics. A first port with no subscriber holds what one
  subscriber of the deepest queue needs (37 for `default`). The initial slot size is 4096 B unless the endpoint names
  `initial_payload` (C ABI `HyphaQos::initial_payload`, C++ `Qos::initialPayload`), so a topic
  of 200 B messages reserves 20 times what it uses. A past-the-limit growth fails the loan
  (`OutOfMemory`). A variable-size endpoint is growable unless it names a byte limit
  (`max_payload_dynamic`, or `PayloadCapacity::Bounded` in Rust); a bounded one reserves
  address space of samples × limit, sparse: a slot is reserved at its first loan. A fixed-size type is bounded to its exact size from its
  definition whatever is asked. Measure before naming a limit on a publisher that does not need
  one, and before making a large-payload publisher growable.
  A growable publisher's growth is not checked against the free space of the shared-memory directory.
- **An undeclared publisher creates the stream with the `default` policy, and a subscriber that
  declares nothing never creates one.** A publisher with no declared policy adopts whatever
  stream exists, and creates `default` (depth 32, 16 subscribers, 8 publishers) when none does.
  A framework topic (`/clock`, `/clock_progress`) is created with the framework's
  limits (32 / 32 / 32) by whichever process opens it first, because `qos::FRAMEWORK_TOPICS`
  names it: the `/clock_progress` input of a node asks for depth 32 (one report per node), and a
  tool that created that topic with `default` would refuse it. A subscriber that declares nothing
  is refused with `NotAvailable` on any other topic until a publisher opens it, so a tool that
  subscribes first waits until `BusNode::list_topics` lists the topic. The creator's policy then
  binds every later endpoint: an endpoint that declares a different policy is refused with
  `QosMismatch`.
- macOS has no `/dev/shm`, and the transport still works. `hypha_shm` keeps a domain under
  `/tmp/hypha[-<domain>]` there, as plain files mapped shared. Do not read the absent
  `/dev/shm` as a broken environment: bus-backed tests run normally. Look for stale
  domains under `/tmp/hypha*` on macOS, not `/dev/shm`.
- **A stale domain survives rebuilds.** A `PortError::Backend(...)` right
  after a capacity or version change is usually stale shared memory, not code (code 22:
  a segment of another build). Dead-node cleanup is hypha's. A node that starts reclaims the
  dead nodes that have its own name, and every dead CLI tool node (`_hyphacli_<tool>`;
  `reclaim_dead_nodes` in `hypha_shm/src/discovery.rs`). A dead application node of another name
  stays listed, so the tools show the crash, and keeps its ports: a topic whose
  slots it holds stays full until the node restarts or the domain is wiped.
  `hypha_shm` frees the entries of any dead node of a stream when a port is added to
  it, so a full stream needs no `hypha clean` (#678).
  This does not remove the need for `hypha clean`: a node whose process is alive but
  wedged is not dead, a node of another user is left untouched, and a dead node whose
  name never returns is never reclaimed. A dead node is removed by `hypha clean` of its stopped domain;
  a wedged process keeps its domain in use until it is stopped (or
  `./clean-shm.sh --force` kills it).
  A dead CLI tool node is reclaimed by any node creation in the domain, not only
  in the process that kills it. A test that kills one and inspects the registry
  can therefore be reaped early by another process's node creation in its domain,
  one reason every nextest process runs in a domain of its own (below).
- A wildcard subscription follows topics created later, at the registry epoch. Matching
  lists every stream of the machine, so the cost grows with the machine, not with the
  subscription. A receive therefore reads the domain's listing epoch (one atomic load of
  `registry.lock`) and matches the pattern again only when the epoch moved since the last
  match and no writer holds it (an odd epoch waits for the next poll). A receive whose
  epoch stood still does no discovery, not on a timer either: repeated at 50 ms it took
  most of a core in a node with 40 publishers and in `hypha top`. The epoch moves with
  every change of the registry, so a burst of node starts costs a match for each change.
  A matching stream joins as at creation: same QoS, same observer slots for an undeclared
  subscriber. One that refuses the subscriber (full slots, a depth above its policy) is
  logged once and skipped for the life of the subscription: a retry takes the registry
  lock, which moves the epoch, so it would run at every poll. A failed enumeration, or a
  registry lock that times out, keeps the streams read so far and is tried again when the
  epoch moves next. The creation itself still fails on a refusal, because a partial
  subscription at creation would silently follow only some matching topics. A joined
  stream stays while the subscriber holds its entry, so the set only grows; a publisher
  that leaves is handled as for a literal subscription. A literal topic that names no
  MD5 reads the streams that exist at creation and joins no later one.
  `hypha_core::port::topic_matches_pattern` owns the matching
  rules and reaches the Rust tools as `hypha::topic_matches_pattern`, so no node
  writes a second matcher. `hypha_core::port::is_valid_topic_pattern` owns which
  patterns are accepted: a `*` must be a whole segment, and `**` only the last
  one. `open_subscriber` refuses any other pattern with `InvalidTopic`.
  `crates/hypha_shm/tests/wildcard_topic_lifecycle.rs` and the unit tests of
  `hypha_shm::subscriber` hold the contract, including the count of matches.
- A reclaim that fails for the node's own dead run stops the node from starting
  (`Backend`, code 41), because the run still holds the name's ports. A dead CLI tool
  node's failed reclaim is logged at `Error` with its name and pid, and the new node still
  starts. Reclaims run under the registry lock, one at a time.
- An undeclared subscriber takes only the reserved observer slots. A monitoring
  tool that opens `**` cannot take the policy's slots of a declared subscriber:
  observers carry the observer flag of their table entry, and a declared
  subscriber is refused only when the declared ones fill the policy.
  A crashed publisher is not counted: the publisher count drops the ports of nodes whose
  node file shows them dead.
- Contention is not a `QosMismatch`. Reporting a busy registry as a settings
  mismatch sends the operator to inspect a `QoS` that was never wrong. A registry lock
  held by another process past 2 s is `Backend(20)`; `QosMismatch` is for a stream whose
  stamp differs from the declared policy.
- Isolated containers share one mount, `/dev/shm`, and use the same numeric UID/GID.
  The deployment recipe is `docs/containerized-deployment.md`.
  Shared PID, IPC, and network namespaces are not required.
  The first use of a domain in each process checks the domain directory
  (`prepare_directory` in `hypha_shm/src/domain.rs`):
  - A domain directory owned by another UID or GID refuses the node with an error that
    says `belongs to uid <owner>`, and the process's own uid.
  - Give the hypha volumes only to hypha containers, run them under one
    dedicated UID that nothing else uses, and do not mount the host's
    `/dev/shm` into unrelated containers. Any process with that UID can change
    a sample before its publisher seals it or after the subscriber validated it,
    and the frame CRC detects neither (`docs/architecture.md` §3.4).
  `/dev/shm` must hold the sum of the publishers' segments that gets
  written: a segment is a sparse tmpfs file, and a write past the free space
  stops the process with SIGBUS. The process first writes one line that names the full
  shared-memory directory (`crates/hypha_sys/src/signal.rs`). On macOS the directory is `/tmp`,
  on the disk's file system, and `com.apple.tmp_cleaner` deletes files there that nothing
  accessed, changed or modified for 3 days, so a domain left idle that long loses its files. Freed slots are reused last-in first-out, so
  only the samples held at one moment are resident; a full pool is every subscriber
  queue full. A bounded publisher whose full pool exceeds the free space at creation
  logs `may need <n> bytes of shared memory`: slots × (104 B of headers + payload,
  aligned to 8), with slots = subscribers × (depth + 2 borrowed) + history + loans of
  the topic's stream policy (`qos::pool_samples`): 649 for `default` (a 64 KiB topic about
  43 MB), and 1,091 for the framework topics (a 64 KiB topic about 71 MB).
  Budget for the whole pool: with subscribers that drain at different rates every slot was
  written, so a large-message topic needs the whole pool resident. Give a variable-size
  topic of known size a byte limit on its endpoints. Growable publishers are not checked.
  Every framework-owned variable-size publisher names a bound (`reportQos` 64 KiB,
  `tfQos` 16 KiB). Do not raise a bound without its pool: `tfQos` is 1193 slots.
  A bounded publisher whose full pool takes more than half of the whole `/dev/shm` logs a
  warning too, though it fits what is free: the topics of a domain share it. A bounded
  publisher whose pool is a megabyte or more logs it at start (`publisher pool: <n> samples
  of <b> bytes, <t> bytes`), and `hypha topic pool` gives the number before a node exists.
  The rule and worked numbers for an image or a cloud are in `docs/cpp-api.md` §7.1.
- A sample's slot is not its message. The message is the first `payload_len` bytes after
  the frame header; the slot keeps the size the publisher loaned, so a shrunk loan
  (`hypha_loan_shrink`) leaves bytes past the message (zeros, never an earlier frame's). A new
  reader, raw or zero-copy (recorder, bridge, probe), takes `hypha_shm::Sample::payload()`
  after `receive_validated*`, never the length of the slot. `payload()` of a header whose
  `payload_len` exceeds the slot gives the whole slot, and its bytes are not covered by any
  CRC until the frame is verified.
- A subscriber has two borrowed samples, and a held one takes one of them. `hypha_shm`
  lets a subscriber borrow `MAX_BORROWED_SAMPLES` (2) samples at once, and a receive needs
  one free. A `WaitSet` subscriber's callbacks therefore keep no delivery past the call,
  and a cycle input reads at most one sample in place at a
  receive: it gives back the slot of a sample every queued binding took
  (`SamplePayload::mark_taken`, the capture's cursor) and no `Latest` binding holds as the
  newest, and copies the oldest out when that is not enough. A new reader that keeps a
  received sample past its call must count it the same way, or the next receive fails.
  The bytes of a sample read in place move (`PinnedPayload::copy_out`, `release`) only in a
  drain, between steps: a C pointer from `hypha_cycle_image_sample` is valid until its step is done
  only, and the C++ `ViewPtr` of a step copies its bytes at the step's end when it is held.
- A number inside a received or loaned array is not aligned. The ROS 1 encoding has no
  padding: `PointCloud2::data` starts after the header's strings and the `fields` array,
  at any byte offset, and a field may sit at an odd offset of a point. A cast pointer
  (`reinterpret_cast<const float*>(view->data.data())`) is undefined behaviour there, which
  UBSan reports and a compiler may exploit when it vectorises. A reader of `data` copies
  with `std::memcpy`, or calls `Loan::put`. The PointCloud2 iterators of Hypha-playground's
  `ports/hypha_companions` do (#291, #550).
- Nothing polls a listener: a sample wakes its reader only by its wake-up.
  A `Trigger::Event` registration runs when its subscriber is woken, and the run
  loop otherwise waits for its timers; with none due it waits without limit on Linux, since a
  stop signal or a node's shutdown rings every WaitSet bell of the process
  (`tests/waitset_wake_cadence.rs`). On macOS the stop-signal handler only counts the ring,
  so a wait ends after 1 s at most. A sample whose wake-up is lost or fails waits for the next
  wake-up of its topic. A failed wake after a send is logged
  and counted (`hypha_shm::failed_notifications`, a Rust function that no tool reads), and `hypha_shm` lowers the pending flag so the
  next send retries. Do not add a periodic read to recover a lost wake: a cycle input reports a
  silent topic as `Stale` after `silence_ms`. Application event ids and counts stay
  queued until their callbacks run, including across a stop.
- A `WaitSet` is built once per run loop. Re-creating it per
  cycle measured 1.5 % of a core idle. Attach listeners again only when the set
  of subscriptions changes, and let a build failure refuse the subscription
  rather than retry in a loop nobody can see.
- **Logging is one configuration for each process, and the first `[log]` table
  wins.** Node creation gives the `[log]` table of its parameter file to
  `hypha_log`. A later node with an equal table is accepted. A later node with a
  different table fails with `InvalidState`, except in `slow_callback_ms`, which the
  node reads for itself (execution-model.md §5). The configuration stays after the
  node is destroyed. A relative sink path resolves against the directory of the
  file that wrote it. Another process that holds the lock on a sink file also gives
  `InvalidState`. A second `Node` with another parameter file also throws
  `hypha::StatusError` with status `InvalidState` (cpp-api §2). The engine
  creates no thread: a slow disk delays the thread that logs.
- `unsafe` is `forbid` workspace-wide. Seven crates set their own
  `[lints]` table: `hypha_node`, `hypha_sdk` and `hypha_tools` repeat the workspace levels and forbid
  `unsafe` too; `hypha_ffi` (C ABI) and `hypha_sys` (operating-system calls) allow
  `unsafe`, and `hypha_testkit` denies it and allows it in `src/env.rs` alone (the
  tests' `set_env` / `remove_env`). `hypha_testing_mcap`, the test-only MCAP reader,
  denies it and allows it in `src/ffi.rs` alone (its C boundary). `hypha_node` repeats the table and forbids it. The
  SDK `hypha_sdk` calls the safe functions of `hypha_node::safe` and forbids `unsafe`
  itself. The per-crate table must repeat every other workspace lint — relaxing
  one must not relax the rest. Do not add another crate without a real reason.
- `clippy::rc_mutex` is denied: `Rc<Mutex<_>>` is not a fix for
  `arc_with_non_send_sync`; use a scoped `#[allow]` with a reason instead.
- Terminal tools in `apps/` must restore the terminal. Node creation
  installs hypha's SIGINT and SIGTERM handler
  (`crates/hypha_sys/src/signal.rs`): a signal turns `hypha_node_ok` false,
  and a handler installed *before* the node still runs after it. A handler
  installed *after* the node replaces it, and `ok()` then never sees the
  signal. Register yours before the node, or check your own flag, so the app
  reaches its own cleanup instead of dying in raw mode. See
  `hypha topic`.
- A data frame carries a schema hash, not a type identity. `RawSample`'s
  `data_type` and `md5` are empty on receive paths; the wire header holds only
  `schema_hash`. Resolve the hash through `BusNode::resolve_schema_hash` or
  `hypha::SchemaIdentityCache`. Never key deduplication,
  routing, or channel identity on `md5` from a received sample.
- A `.srv` half carries its own MD5, not the service's. The request and response
  types are identified by their own message text, as ROS 1 gives them; the service MD5
  hashes both texts together. A publisher checks its MD5 against its definition text,
  so a half given the service MD5 is refused as a topic. A recording of a half made
  before this change keeps the service MD5 and fails the same check on replay.
- `byte` is int8 and `char` is uint8, as in ROS 1. The spelling is what the MD5
  hashes, so no hash changes. The generated C++ and Rust types and
  the reflective tools must agree on the sign: a `byte` of 200 reads as -56, a `char`
  of 200 as 200. A constant is checked against the same range when it is parsed:
  `byte X=200` is refused, so C++ cannot wrap it to -56 while Rust refuses to compile.
- A message constant is checked like a value, and the wire is little-endian. A
  constant that is not a value of its type fails generation with file and line
  (`line 2: constant value 200 is out of range for byte (-128 to 127)`). An integer is
  decimal or `0x` hexadecimal, a float a finite decimal, a `bool` one of `true`, `false`,
  `True`, `False`, `1`, `0`; a constant cannot be an array, a `time` or a `duration`. The
  tools refuse such a definition from the bus the same way. A C++ publish measures the
  message once and writes it once into the loan, and copies fixed-size numeric arrays
  (`float64[36]`) as one block, so the build refuses a big-endian target. The checked
  writer still throws `StreamOverrunException` on a buffer that is too small.
- A field or constant name is a ROS 1 name. It is a letter followed by letters,
  digits or `_` (`[A-Za-z][A-Za-z0-9_]*`, genmsg's rule); any other name, such as `a-b`
  or `2x`, fails generation with file, line and the name. Text after a field name is
  refused, not folded into the name: a ROS 2 default value such as `float64 x 1.0` fails
  as unexpected text after field `x`, so a port must drop it (ROS 2 syntax is #45). A
  `string` constant in quotes (`string MGRS = "MGRS"`) is refused too: ROS 1 keeps the
  quotes in the value, where a ROS 2 file means the text between them, so a port writes
  it without them (#396). The tools refuse such a definition from the bus the same way. Keywords are legal names;
  the emitters rename them (`class_`, `r#type`).
- A definition expands to at most 65 536 nested messages. Shared types make a
  definition a diamond: 64 levels of two fields are 2^63 paths. Resolution refuses a
  definition past `MAX_EXPANDED_MESSAGES` (the root, plus each message field's count
  times its type's instances; a variable array counts 1), the size walk is memoised
  per type, and a walker that does not resolve first (`msg_reflect`) calls `check_expansion`. A fixed size past `usize` is refused, not
  turned into a growable payload.
- A wire count reserves nothing it cannot back. An array reserves room only when
  its element has a known minimum wire width, so the bytes present bound the count. A
  message element has no width: the count is held to the element budget and the
  elements are added as their bytes are read.
- **Every recursive walker over a definition counts its levels against
  `MAX_NESTING_DEPTH` (64).** The one constant lives in `hypha_msgdef` and counts the
  root as level 1. A type reached again on a deeper path is walked again, so a type
  shared by a shallow path and a deep one is checked on the deep path. A recursive
  definition (`Root child`) reads no bytes per level, so only that limit stops a
  walker before the stack does.
- `crates/hypha_ffi/include/hypha/hypha_ffi.h` is generated, not hand-edited.
  It comes from `crates/hypha_ffi/cbindgen.toml` via `./scripts/gen-ffi-header.sh`;
  `./check.sh` fails when the committed header is stale. If a Rust ABI change
  needs a header change, run the script and commit the result — do not edit the
  header directly.
- **The attachment registry lives in `crates/hypha_node/src/waitset.rs`, not in
  `crates/hypha-cxx/include/hypha/backend/`.** A subscriber handle is one owner of
  an `Arc<HyphaSubscriber>`: `hypha_waitset_attach_subscription` takes a second owner for
  the registration, so the subscriber lives until `hypha_waitset_detach` or the destruction
  of the `WaitSet`, whatever the caller does with its handle. A registration holds no
  callback: the C++ session keeps each handler in its own map by attachment id, and an item
  of an id it no longer holds is given back as done. A timer is owned by its attachment:
  `hypha_waitset_attach_timer` takes a period, not a timer. `SubscriberHandle`/`TimerHandle` in
  `backend/subscriber_handle.h` and `backend/timer.h` detach before they give up
  their state; keep new handle types doing the same.
- **While a `WaitSet` runs, only its run thread forms `&HyphaWaitSet`; only `Drop`
  forms `&mut`.**
  `hypha_waitset_request_stop` runs on another thread while a run (`hypha_waitset_next`)
  holds the same handle: the stop touches only the `WaitSetShared` (`running`, the
  native stop, the failure flag), which the C entry reaches through the raw handle
  without a reference to the `!Sync` `WaitSet`, and the run borrows the `RefCell` fields
  (`native`, `registrations`, `cycles`, `input_sources`) for each of its calls, and none between a work item and its `done`. Every other
  C entry that names a `WaitSet` or a cycle claims it first (`WaitSetShared::claim`,
  through `hypha_ffi` `waitset_here`, whose result holds the claim until the call
  returns) and returns `InvalidState` when another thread holds it; a run claims it from its first
  `waitset_next` to its end, and the claim counts the calls inside it. The claim is one
  compare-and-swap of an owner token, so of a call and a run that start at once exactly
  one gets the `WaitSet` (#83); a call between a work item and its `waitset_done` is inside
  the run's claim. A thread other than the
  holder never forms `&HyphaWaitSet`. A Rust path that reaches a `WaitSet` without a C
  entry (an input source's destroy) claims it
  itself. The cycle snapshots are read
  through the C handle's `Arc<CycleSnapshots>` alone. A configuration call on the
  run's own thread uses `try_borrow_mut` and reports `InvalidState` instead of panicking when
  a borrow is live. Do not add a field a
  run mutates outside a `RefCell`, and do not form `&mut HyphaWaitSet` anywhere
  but `Drop`.
- `backend/session.h` includes no adapter, and must not. Seven adapters include
  it. An umbrella that `session.h` includes re-enters an adapter that is still half
  declared, so the build fails with `unknown type name 'RawPublisherHandle'`. A public
  header includes each `backend/` adapter it uses.


---

- A cycle output's messages are loans held across the step. `Output::send()`
  reserves a transport loan of the message's serialized length and writes the
  message into it, once. The loan stays with the step until the step returns. A
  successful step sends the loans in send-call order. A failed step releases them
  unsent. Four rules follow:
  - The output's publisher must hold one loan per message of the step. Its loan
    count is the output's `perStep()`, set at bind. A publisher with fewer loans is refused
    with `ResourceLimit`, because its shortfall would look like a full pool.
  - The loan count is part of the pool size of each publisher's segment (`qos::pool_samples`), so
    raising it changes the segment size. Run `hypha clean` with the domain stopped after changing it.
  - The sequence number is assigned at dispatch, not at reserve. A reserved message
    that is never sent therefore leaves no gap. A message dropped for lack of a loan
    still takes its number, so the subscriber counts it as a loss.
  - hypha's staging and dispatch allocate nothing per message
    (`hypha_ffi/tests/cycle_emission.rs` bounds a tick at one allocation per loan).
    A latched publisher keeps its last sent slot, marked with the latch bit, with no copy of its own.
- History sequence order does not imply timestamp order. Accepted history
  sequences are contiguous across wrap, so a queued cursor indexes the retained
  deque directly. Framework timestamps can descend after a rewind or when
  publishers interleave. Timestamp binary search is valid only while no descending
  adjacent pair remains in the history. Evicting those pairs restores the fast
  path; unordered histories keep the per-sample replay admission rules. A sample
  stamped exactly at a replay cut belongs to the next step of a rate cycle, while a step
  of a triggered cycle admits it on every input ("replay through T", #231).
- One turn runs all the due deadlines of a cycle before the next cycle. Two cycles of
  one `WaitSet` that feed each other within a turn are therefore not ordered by time. In
  the lockstep the scheduler steps `/clock` event by event, so a turn holds one event time,
  and a drain takes only what was sent before the `/clock` sample of its round: a cycle
  reads another cycle's sample from the next round on, in one `WaitSet` or across nodes
  (#307, replay-flow-control.md §4.2). Do not add a hold between cycles: the node-side
  holds (`upstream_hold`, `local_edges`) were removed for that rule.
- A wall clock that steps back inside one host turn makes a fresh trigger late. The
  trigger schedule maps each pending stamp onto the monotonic clock by the turn's one
  wall reading, and a stamp from the future counts as sent now. When a port holds a
  sample stamped before a backward wall step and one stamped after it, the earlier one
  maps to now and the later-sent one before it, so the later-sent one is consumed as
  `Late` and counted although it is fresh. It happens only across a
  backward step of the wall clock.
- One subscriber does not read several publishers in send order. `hypha_shm` gives each
  publisher its own ring, and a receive takes the first ring with data, the ports in the order
  of their ids. Two samples of different publishers queued at one read come out in port
  order, not in the order they were sent. A test must not infer causality from that order:
  compare what the samples carry, as `record_sync.rs` compares the send time a report
  answers (#92).
- A test stops a supervisor as an operator does. `hypha launch unit` passes a SIGTERM on
  to its node's process group and waits for it; a SIGKILL cannot be passed on, and on macOS
  the node keeps running with parent 1. A test ends a supervisor with SIGTERM and a wait, and
  sends SIGKILL only after the supervisor's own grace period (`apps/hypha_tools/tests/playback/mod.rs`, #92).
- A managed drain validates and copies each frame once. Pass the parsed frame
  into history while the transport sample is borrowed. Calling `sample.bytes()`
  again takes another transport shared-state lock. The transport does not judge a
  frame's send time: age and a stamp from the future are input supervision's
  (`hypha_cycle`). Never skip integrity or sequence checks.
- Cycle callback scratch belongs to the committed cycle. Output limits are
  fixed at commit, and supervision copies reuse their storage each step. Reset
  every supervision update before invoking the callback, and apply updates only
  if the callback ran; a capture failure must not replay an earlier update.
- Internal publication keeps its loan on the stack. `publisher::send_frame_with`
  writes directly into a loan, then seals its header and CRC through the same
  send path as the ABI. A write failure releases the loan unsent. A refused loan
  still consumes its sequence, as the owning ABI loan path does. avoiding the ABI wrapper removes hypha's loan box.
- A late subscriber gets a latched topic's last sample from the latch slot. A latched publisher keeps its last sent slot with the latch bit, and pushes it to a subscriber that joined since, before any newer slot ([architecture/shm-transport.md](architecture/shm-transport.md) §6.4). The transport sets `FLAG_LATCHED` in the header of every sample of a latched publisher; a subscriber drops a sample sent before it was created unless that flag is set (`is_unlatched_history` in `hypha_core::port::stream`). The check reads the header only. Keep the flag in the header that the CRC covers, and a changed history size must keep the rule.
- `/clock` is one topic for every process on the bus. A test or tool that
  publishes `/clock` moves the clock of every simulated-time cycle that is
  listening, in every process. `/clock_progress` is shared the same way. `.config/nextest.toml` therefore runs every test process through
  `scripts/private-domain.sh`, which gives it the domain
  `t_<nextest pid>_<slot>`: no two running tests share one. The
  next test in a slot reclaims only the dead CLI tool nodes of the one before;
  `test.sh` runs `hypha clean --domain t_` before the suite, which removes the
  test domains of the runs that ended and nothing else. The C++ test
  main (`crates/hypha-cxx/test/test_main.cpp`) gives each gtest shard process,
  which ctest runs in parallel, the domain `t_<pid>` and a
  `TMPDIR` of its own for the parameter files; `hypha_add_test()` gives any other
  ctest test `t_<ctest pid>_<n>`. The tools and peers a test spawns
  inherit the domain. A test that runs a process in another domain must pass the
  variable on itself and name it `t_<pid>_...` after a process of its run: every
  test domain lies under the root `t_`, so a test leaves nothing in the domain of a
  system running on the host, and the clean keeps a domain whose run still lives.
- A node's zero clock is a placeholder, not a clock value. The first sim node of
  a process starts simulated time at zero before any `/clock` arrives; a later sim
  node keeps the clock the process has. A replay cycle takes
  its phase from the first real value. If the placeholder counted, the first `/clock`
  sample would look like a forward jump of the whole recording, and every replay
  would run one step per period from zero to the recording's start: a hang. The placeholder is `enable_sim_time_placeholder`.
- A replay progress report comes from the `WaitSet` that runs the replay cycles.
  A node whose sim-time cycles sit on several `WaitSet`s can report a clock that a
  cycle on another `WaitSet` has not run yet. A callback that waits on simulated
  time stalls every replay until `hypha play --timeout` stops it. Limits in
  `replay-flow-control.md`, section 6.7.
- `/clock_progress` limits are uniform domain-wide. Its limits are the framework's
  (`qos::FRAMEWORK_TOPICS`), not the creator's, so whichever process starts
  first (player, recorder, or application node) creates the stream with the same capacity.
  `apps/hypha_tools/tests/progress_service_limits.rs` checks that a player, recorder, and
  node start in any order without start-order refusals.
- A node reads no report of another node. Only the scheduler reads `/clock_progress`: the
  player, a clock driver and a `--sync` recorder.
- Judge a report by its send time first. A clock value repeats in a later pass,
  so a report from an earlier pass can carry a clock that looks current. The
  player accepts a report only when its send time is at or after the chunk's
  floor, and a process that a backward seek restarted counts one only when it
  answers a `/clock` sample sent at or after the one it rejoined on
  (`hypha_replay/src/restart.rs`). Only then is the clock value compared.
- Time going back restarts; nothing rewinds in place. A timer or cycle that sees
  simulated time go back, and a node on simulated time that reads a `/clock` lower than
  its last one, whatever it holds and in the open loop too (#130), end the run with
  `ClockRewound`, and `runNode` builds the node and the application again in the same process. Do not add rewind handling: the old
  in-place rewind (abandoned samples, re-reads, re-anchored fallbacks) was the main
  source of replay bugs. The new node must not open a port before every old
  participant has left, or it can read a latched sample of the old timeline: it waits
  in node creation, and the player sends its `/clock` only once `/clock_progress`
  has no publisher left (`replay-flow-control.md` §4.4).
- A replay step with a lost input fails. A step with a sequence gap or an
  evicted sample on a queued input fails its `WaitSet` run with `SequenceGap`. So does a
  `Latest` input under replay with a sequence gap, or with an evicted sample at a step
  that finds no retained sample before the deadline that no reader rejected. Until then
  a newer sample that no reader rejected, retained or held, supersedes the evicted one in
  data time; a rejection of it, by the step or by another reader of the history, ends
  that. Its signs are the `replay not faithful: N samples lost on <topic>` log line and
  `overrun_total`. In host time, a latest input neither fails nor counts a loss, because
  a value it did not read was superseded.
- A replay report follows a drain of every replay input. Under simulated time a
  `WaitSet` turn drains the inputs of each of its replay cycles after its steps and
  before it offers progress, on a turn that ran no step too, and a drain takes the
  queues of all publishers. Drain only at a due step, or only one queue's depth, and
  the player's next chunk pushes unread samples out of a queue: a transport gap that a
  selection supersedes fails the step (#222), and a loss before a publisher's first
  accepted frame is not counted when the publisher existed before the subscriber
  (#247). Host time keeps its drain at the step.
- **A publisher that came after a subscriber is told by the creation order.** A subscriber
  lists the publisher ports of each stream right after its own port exists; at a publisher's
  first frame, a port that is not on that list and is still registered owes it every frame,
  and the frames before the first are counted lost (`communication-integrity.md` §3). A port
  that is not listed and no longer registered may have left before the listing, and is not
  judged. Table entries are added and removed under the registry lock only, so the creation
  order is total and no fence is needed ([architecture/shm-transport.md](architecture/shm-transport.md) §5.2). The same-instant
  race is exercised by `a_subscriber_and_a_publisher_created_at_once_count_no_loss`.
- Benchmarks: a green test run misses a slowdown. A hot-path change (dispatch,
  publish, receive, cycle tick, wire codec) reports its benchmark numbers before and
  after, in the commit message. `cargo bench -p hypha_wire --bench codec` measures the
  primitive codec on a 25-byte header and a 64 KiB `float32[]` message;
  `cargo bench -p hypha_sdk --bench dispatch` one sample from publish through a
  `WaitSet` turn to the subscription callback; `cargo bench -p hypha_ffi --bench cycle`
  one cycle tick with one input and one output through the C ABI. The two transport
  benchmarks need the shared-memory directory (`/dev/shm` on Linux, `/tmp` on macOS). Compare medians run on the same idle
  machine; a difference within the reported spread is noise. They are not a CI gate:
  shared runners are too noisy.
- Miri runs the Rust that needs no transport, and no node. `scripts/miri.sh`
  runs the tests of `hypha_time`, `hypha_wire`, `hypha_msgdef`, `hypha_cycle`,
  `hypha_core`, `hypha_log`, `hypha_msgs`, the node-free tests of
  `hypha_node`, the ring, mask and layout tests of `hypha_shm`, and the tests of
  `hypha_sys` and `hypha_testing_mcap` that call no foreign function (those that map
  a file, signal, spawn a process or compress with lz4 or zstd are ignored under Miri)
  under `cargo miri nextest` on the nightly of `docker/rust-nightly`, into
  `target-miri/`, with isolation off (the crates read the wall clock and write temp
  files). It finds undefined behaviour, data races and leaks in Rust only: no
  node, so no shared memory of a domain, no C or C++, no
  spawned process, no `O_NONBLOCK` reopen of fd 2. Property tests run four cases
  under `cfg!(miri)`; a test Miri cannot run names the reason in
  `cfg_attr(miri, ignore = "...")`, and a test that spawns itself through
  `hypha_log`'s `in_own_process` runs in place under nextest. It takes seven to
  eleven minutes on 22 cores, bounded by the slowest tests (about seven minutes for
  `the_depth_and_expansion_limits_refuse_exactly_what_passes_them`); a new
  wall-clock bound or scale test needs the same `ignore`. A second pass runs the
  `under_concurrency` tests of the `hypha_shm` ring and masks under many seeds
  (`HYPHA_MIRI_SEEDS`, default 32): each seed tries other thread switches and weak-load
  values. `HYPHA_MIRI_PACKAGES` narrows the crates.
- Miri and loom run weekly in `.github/workflows/memory-models.yml`: Miri on
  `hypha_wire`, `hypha_shm` and `hypha_sys`, then `scripts/loom.sh`. The full
  `qualification` job stays on manual dispatch. `scripts/repo-health.sh` prints the
  last result.
- Loom checks the lock-free parts of `hypha_shm` exhaustively. `scripts/loom.sh`
  builds with `--cfg loom` into `target-loom/` and runs `crates/hypha_shm/tests/loom.rs`,
  which compiles `ring.rs` and `masks.rs` again with loom's atomics (`crate::atomic`).
  Its models and the orderings they cover: [architecture/shm-transport.md](architecture/shm-transport.md) §6.6. A
  change to an ordering in those files reruns it.
- Fuzzing covers the parsers, not the transport. `scripts/fuzz.sh [seconds]`
  runs each target of `fuzz/` (its own workspace and lock file, excluded from the
  root one) with `cargo fuzz`: the wire `Reader`, frame verification and the schema
  record, the definition parser and resolution, the configuration loader, two
  generated decoders with nested arrays, the subscriber's frame validation, the
  tools' dynamic walker, the fieldbus manifest and plans, and the MCAP test reader
  (Rust and C API). Each asserts its property test's invariants. A crash input
  lands in `fuzz/artifacts/<target>/`; minimise it with `cargo fuzz tmin` and keep it
  as a named test in its crate. Seeds are `fuzz/corpus/<target>/seed-*`; the grown
  corpus is ignored. Where an `/etc/ld.so.preload` library breaks AddressSanitizer
  at start-up (a segfault in `__asan_init`), run with `HYPHA_FUZZ_SANITIZER=none`.
  Its lock file is checked with the root `deny.toml`:
  `cargo deny --manifest-path fuzz/Cargo.toml check -A license-not-encountered`
  (the root allow-list names licences the fuzz tree does not use).
