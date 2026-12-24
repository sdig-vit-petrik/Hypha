# Replay flow control

## 1. Problem

`hypha play --clock` was open loop. It published data and `/clock` on a wall-time schedule and never
learned whether a consumer kept up. A sim-time cycle then had to infer, from what reached it, what a
host stall did to it. Every rule it used for that was a guess that held only for some rates:

| Symptom seen in the study | Cause | Workaround tried |
|---|---|---|
| `replay not faithful: N samples lost` | A consumer stall longer than its queue (21 samples, about 4 ms of wall time at 100x) | Input queues of 256; a start-order failure followed, because the first endpoint then fixed a service's queue maximum. Since #650 every topic has one shape, so start order no longer matters |
| A "fell N periods behind" warning at 40x | After a stall of its own, the player publishes all due data at once, so a node sees seconds of data in a few milliseconds | A jump bound in the node's parameter file; its tolerance in wall time is `periods x period / rate`, so no value suits every rate |
| `replay time base mismatch` after `--loop` | The pass ends and the clock rewinds at once; the tail of the old pass is still queued, stamped hours ahead | A closing `/clock` and a drain pause were proposed |
| Output fixes missing from a recording | Observers with small queues and polling loops | Deeper queues in the tools |

The result depends on the host's scheduling, so a replay is not reproducible, and loss shows up
only as warnings after the fact.

## 2. Goal

One rule: **`/clock` never runs ahead of what every participant has finished.**

- A replay in sync mode is lossless and deterministic on any host, under any load, in any start
  order. Its output equals that of a replay at any other rate. The one limit is a tie of stamps
  between the publishers of one replay input (6.7).
- The player publishes every message of the recording; it never skips ahead of a slow node.
- Nodes need no change. Live operation (no player) is unchanged.
- Two modes, one switch. The lockstep is deterministic and is the default. The open loop, a
  playback like `ros2 bag play`, is `HYPHA_OPEN_LOOP=1`, set once for the whole launch (4.6).
  Nothing in between: no node of a launch can enter or leave the lockstep alone. The old compensations for open-loop
  replay are removed.

Not goals: more throughput than the slowest participant allows (that is CPU work in the node), a
network transport, and replay across hosts.

## 3. Roles

- Participant: a process whose output must be faithful: every node on simulated time with a
  rate or triggered cycle, and `hypha record --sync`. Plain callbacks take no part (#153): they
  run as their samples arrive, and a node with only plain callbacks is not waited for
  (`execution-model.md` §11.2).
- Observer: everything else (`hypha foxglove`, `hypha top`, `hypha topic`, and
  `hypha record` without `--sync`). A CLI tool's node (`_hyphacli_<tool>`) never takes part, even
  on simulated time. An observer samples and may lose data; it never slows the
  replay. Each followed topic has the default queue of 32.
- Player: `hypha play --clock`. It is the only source of time and the only place where
  pacing and loss are decided. One player per domain. It refuses to start while another process in
  the domain already publishes `/clock`. It checks before it creates its own `/clock` publisher, and
  again after the start barrier, so two players started together both stop with an error. A ROS
  clock bridged onto the bus is refused too.

## 4. Protocol

### 4.1 Progress topic

Each participant publishes `hypha_msgs/ReplayProgress` on `/clock_progress`:

```text
string node                 # node name, unique in the domain
uint64 clock_nanos          # every deadline of the node's replay cycles at or before this time has run
uint64 clock_sent_nanos     # host send time of the /clock sample that the report answers
uint64 next_nanos           # earliest event the node knows of and has not run; 2^64-1 for none
uint32 sent                 # samples the node's own publishers sent since its previous report
```

`next_nanos` is the lowest of the next deadline of each rate cycle, the oldest pending trigger
sample and the next fallback. `sent` counts the publishers of the application and its cycles, not
the framework's. The scheduler reads both (4.3).

`clock_sent_nanos` makes acknowledgements unambiguous across passes. Host monotonic time never
goes back, so the player matches an acknowledgement to the `/clock` sample it published, not to a
clock value that a later pass reuses. No pass counter is needed.

A report may show a clock below the newest `/clock` value that the node has read: a turn of a
long forward jump did not reach every due deadline (4.2). The scheduler then sends the value again.

`/clock_progress` has the one stream shape of every topic (64 publishers, 64 subscribers, a queue of
up to 256), so the first process to start decides nothing. A node
only publishes there. The progress input of the player, of a clock driver and of a `--sync`
recorder asks for depth 8: `hypha_shm` gives each publisher its own ring, so 8 is the unread reports
of one node. `apps/hypha_tools/tests/progress_service_limits.rs` checks that a player, a recorder or a
node starts in any order.

The 32 publishers are live nodes. A killed node's port, of any name, is freed when the next port
joins the stream (`architecture/shm-transport.md` §5.3, #678), so killed nodes do not fill it.

### 4.2 Node side (hypha runtime, no application code)

A node on simulated time wakes on each `/clock` event and runs one step per expired deadline
(execution model, section 11.1). It orders nothing itself: it holds no deadline for another node
and reads no report of another node. The scheduler, `hypha play` or a clock driver, orders the
replay (4.3, 4.5). On each `/clock` sample a `WaitSet` that holds a replay cycle does this:

- It takes what was sent before the sample. A drain puts into an input's history only the frames
  whose transport send time is before the send time of the newest `/clock` sample the node read. A
  frame sent at or after it is taken from the queue and kept beside the history; the drain of a
  later sample puts it in. So what a step reads does not depend on which node ran first: every
  sample of an earlier round was sent before this round's `/clock` sample, and every sample of
  this round after it. The rule is the same for every edge: between nodes, between cycles of the
  node's one `WaitSet`, and for a cycle that reads its own output.
- It runs each event at or before the sample's value: a rate deadline, a trigger sample, a
  fallback. A step cuts its inputs by stamp, as before: strictly before a rate deadline, through
  the time of a triggered step.
- It publishes the outputs of a step before it reports. On one host, `hypha_shm` places a sample in
  each subscriber's ring during `send`, so the next round finds them. `hypha_node/tests/runtime/lockstep_progress.rs`
  checks the order, including from another thread.
- It reports once per sample, identified by the sample's host send time. A report is never
  skipped because the clock value equals an earlier one: a round or a later pass reuses values.
  The report carries the sample's value, the node's next event and the samples it sent (4.1). A
  turn that did not reach every due deadline, in a long forward jump, reports the time before the
  first one left, and the scheduler sends the value again.
- Only a replay `WaitSet` reports: one that holds a cycle on simulated time. A node has one
  `WaitSet` (`execution-model.md`), so its report is that `WaitSet`'s. A
  `WaitSet` stops counting when its run ends for any reason but a `run_for` deadline, when it
  runs again without such a cycle, or when it is destroyed. A run that stops or fails reports
  nothing.
- A failure to publish is logged once as an error. The node keeps running, and the scheduler
  times out on the missing answer.

Outside the lockstep a drain has no bound and takes every frame, as on host time.


### 4.3 Player side

The player advances in **chunks** of `--chunk` data time (default 100 ms). Every chunk ends with one
`/clock` sample, empty chunks included.

1. Start barrier (section 5). Each pass (the start, each `--loop`, each restart) begins with
   `/clock` at its first log time, and the player waits for every participant to acknowledge it
   before any data of that pass. The pass starts at `--start-utc` when it is given, else at its first
   log time. A pass that starts after the recording does sends first the last `/tf_static` before
   its start, stamped at the start.
2. Publish one chunk: every message with log time at or before `T + chunk`, in order. With
   `--rate`, each message waits for its wall deadline first.
3. Close the chunk: at the boundary `T + chunk` the player first waits for the wall schedule to
   reach it (none with `--rate max`). Then it publishes `/clock = T + chunk`. The send time of the
   sample is the floor of its round: one nanosecond past the reading of the host monotonic clock, so
   every message sent before it has an earlier one, also where the clock ticks in microseconds
   (macOS).
4. Settle the value in rounds. A round is one `/clock` sample and the answer of every participant
   to it: a report sent at or after the floor of that sample. When every participant has answered,
   the player sends the value again if any of them reports a clock below the value or sent a sample
   in the round (`sent` of the reports of the round, added up). A round in which every participant is
   at the value and none sent settles the value: nothing is in flight. While a participant has not
   answered, the player repeats the `/clock` sample every 200 ms, with the send time of the sample
   it repeats. A step reads what was sent before the sample of its round (4.2), so a repeat with a
   new time would let the speed of the host decide what a step reads. The executor is served
   meanwhile.
5. Repeat from step 2.

The clock goes to a chunk's value event by event. Once the data of a chunk is out, the player
settles the last value again, so that every participant reports its next event (`next_nanos`) with
that data. Then each value is the earliest `next_nanos` of the participants, at most the chunk's
value, and is settled before the next. A cycle therefore runs one event time per value: a chunk of
many deadlines no longer reaches the next node as one burst. The rules are
`round_state` and `next_value` of `hypha_replay::rules::clock_barrier`.

One scheduler orders the replay (#443) for two reasons. First, when each node held its own deadlines
for its upstream nodes, each kind of edge had its own rule, and some edges had none: a topic from a plain callback, a loop of triggered cycles and a cycle triggered
by its own output. The same rules also existed in the node, in the player, in the recorder and in the
test harness. Second, a cycle that ran every deadline of a chunk in one turn overflowed the queue of the
next node. In a chain of a 100 Hz rate cycle and a triggered cycle with a chunk of 100 ms, the reader
lost one sample and the replay failed with `replay not faithful`. A flow control added on top of the
node-side holds fixed that and made the replay 15 to 30 times slower, so it was dropped.

The scheduler fixed both. Measured in a 4-core container with a release player, `--rate max` and three C++
nodes in a chain (a 100 Hz rate cycle and two triggered cycles), the chain runs at 8.9x real time with a
chunk of 1 ms, 44.7x with 10 ms and 48.4x with 100 ms. The node-side holds ran it at 9.4x and 22.8x for
1 ms and 10 ms, and failed at 100 ms. The cost follows the number of event times and the depth of the
chain, not the chunk. A trigger topic at 1 kHz and chains of more than three nodes were not measured.

Data in flight is bounded by one chunk. The rule: **a chunk closed at `T` holds every message
stamped at or before `T`**, on every topic. `/clock = T` is published only after all of them are
out, so a node that reads `/clock = T` has every message stamped `T` queued, whatever their topics:
what it sees at `T` does not depend on the order in which they arrive. A node therefore holds no
deadline for the player (6.4).

The one exception is the first instant of a pass. Its `/clock` is the start barrier (step 1),
which goes out before any data, so the messages stamped at the start follow it. The first chunk
thus runs from the start to the first boundary, both included: a topic on the chunk grid has
chunk x rate + 1 samples in it, one more than in any later chunk.

A chunk must also fit each subscriber's queue. With `--clock`, when the next message would be the
one past the smallest queue (`min_subscriber_buffer`) of the subscribers connected to its topic, the
player closes the chunk one nanosecond before that message's time and opens a new one, so the
barrier waits for it as for any boundary, and the closed chunk still holds every message stamped at
or before its `/clock`. The grid is unchanged and the extra boundary is only added; the limit is
read again at each chunk close, so a subscriber that connects later counts from the next chunk. The
player prints `chunks shortened on '<topic>'` once per topic; for a topic on the chunk grid, a queue of
exactly chunk x rate samples shortens the first chunk of every pass, which is expected. Only messages that share one instant and
exceed the queue fail the run (`N messages of '<topic>' at one instant exceed the smallest subscriber
queue B`). A node's input history must still hold what its cycle has not read yet (6.7).

### 4.4 Restart, loop, backward seek and pause

A pass ends with `/clock` at the first boundary after its last message, or at the window's end
(`--end-utc`) when that comes first, so the deadlines up to it run and the tail of a pass is
processed, which open-loop replay never did. A last message on a boundary is closed by that
boundary, as any message is, and the empty chunk after it follows. The
player goes back to the start (`--loop`, the restart key) only after the barrier of that chunk, so no
participant holds unread data from the old timeline. A restart stops before the next message and
closes the open chunk one nanosecond before that message's time; at the first instant of a pass it
sends the start's `/clock` again.
Pause holds at the next message, even in the middle of a chunk. Messages already sent stay sent;
the rest of the chunk, its `/clock` and the wait for acknowledgements wait until resume. The step
key plays the rest of one chunk, sends its `/clock` and pauses again.

A backward seek restarts the participants. No node rewinds in place. A pass that goes back runs
in this order:

1. The player sends the pass's first `/clock` value once. Each node on simulated time reads a
   `/clock` lower than its last one and ends the run with `ClockRewound`, whatever its `WaitSet`
   holds; a timer or cycle that sees the clock go back does the same.
2. `hypha::runNode` (C++) destroys the application and the node, so it leaves the bus, and builds
   both again in the same process: the application starts from its constructor. The process does not
   exit, and no supervisor takes part. A participant that does not build its node again stays away,
   and the player fails after `NAMED_START_TIMEOUT`.
3. The player sends nothing more until no participant is left on `/clock_progress`
   (`NAMED_START_TIMEOUT`, 30 s, else it fails and says how many are left). It then drops its own
   publishers, so no latched sample of the old pass remains, and opens them again.
4. The player runs the start barrier again, with the participants of the first pass as named nodes,
   and sends the first `/clock` value again.
5. The new node of the same name waits in its creation, before any port of its own, for a
   `/clock` sample sent after the one that rewound the node. Its thread sleeps until a
   `/clock` sample arrives; it does not poll. A node of another name does not wait. Older `/clock` samples are dropped,
   and a progress report that answers an older sample does not count (6.4). A participant that does
   not come back within 30 s fails the replay under its name.

Every old participant has left before any new one reads its first `/clock`, so no new node reads
a sample of the old timeline. Determinism comes from the fresh start, not from bookkeeping inside a
running cycle. A participant that does not build its node again (a Rust node, or a C++ program with its
own `main`, unless it creates a new node after `ClockRewound`) ends its run with `ClockRewound`,
and the player fails when it does not rejoin. Static and global state of a process is not built
again. A node
on simulated time that takes no part, such as a bridge or any node in the open loop (4.6), ends its
run the same way (#130); only a CLI tool follows the clock back.

A forward jump of `/clock` is not announced. Each period that the jump passes runs one step, in
order, as a chunk is stepped. No node reads an announcement, so none can disagree about the gap. The
player's chunks are contiguous, so one replay run makes no jump; a second run that starts later
in time, against nodes still running from an earlier one, jumps the whole gap at its first
`/clock`. A third-party `/clock` publisher
(for example a bridged ROS clock) that jumps far forward therefore costs one step per period it
covers: that is correct, and only slow. The steps run in slices of at most 1024 steps or 50 ms per
turn of the `WaitSet`; between slices the node checks its stop and run limit and reports its progress
at the first deadline it has not run, so the player keeps waiting for it instead of timing out.

### 4.5 A simulator drives the clock

A simulator that publishes `/clock` itself is the scheduler, as the player is. This section is the
lockstep (no `HYPHA_OPEN_LOOP`); with `HYPHA_OPEN_LOOP=1` the driver runs open loop (4.6). Its step is a rate
cycle marked as clock driver (`Cycle::setClockDriver`, C ABI `hypha_cycle_set_clock_driver`); the
cycle's period is the driver's step. The rules live once, in `hypha_replay::rules::clock_barrier`;
`hypha play` reaches them through `hypha::clock_barrier`.

- Rounds: the driver settles each value as the player does (4.3, step 4). Required participants
  are every node heard on `/clock_progress` plus every expected name. A driver expects at least
  one name, or it is refused at commit: with none it would step before any node joins. A node
  that joins late is required from its first report.
- Events between two steps: when a value is settled, the driver announces the earliest
  `next_nanos` of its participants that lies before its own next step, with no step of its own,
  and settles it. So a participant whose period is shorter than the driver's runs one event time
  per value, and the driver's step at `D + period` reads what the participants sent before it.
- Step: the driver's step at `D' = D + period` runs once no participant has an event before `D'`.
  Simulated time is set to `D'`, the step's inputs are cut strictly before `D'` as a replay
  step's are, its outputs carry `D'` as their framework send stamp, and `/clock = D'` goes out
  after the step's outputs. A participant therefore reads the driver's step-`D'` outputs in the
  first round of `D'`.
- Start: the first value is the configured start. The driver publishes `/clock = start` with no
  step and settles it once every expected name has answered. It has no `--settle` wait for a
  connected `/clock_progress` publisher that has not reported, so a participant that is not
  expected counts only from its first report. The first step runs at start + period. An expected
  name that never reports within 30 s fails the run with `Timeout`, and no step has run. A
  simulator therefore publishes its initial state in the step at start + period, stamped with
  that time; nothing is stamped at the start value.
- Repeat: a sample that a participant has not answered is repeated every 200 ms with its send time,
  as the player does (4.3). While an expected name has never reported, the start value goes out with
  a new send time instead: a restarted process joins on a later sample only (4.4), and no step runs
  at the start value.
- Silence: a required participant that answers nothing for the driver's timeout, counted from the
  start of the round, fails the run with `Timeout` and one log line naming it and its last clock.
- A value that does not settle: 1000 rounds in a row that raise no participant's clock fail the
  run with `Timeout` and a line that names the participants that still send or hold steps: a loop
  with no delay.
- Pace: without a real-time factor the driver steps as fast as the participants allow, at most
  one action per `WaitSet` turn (a 1 ms wake). With a factor f, step `D'` waits until host time
  reaches the host time at which the start was settled plus (`D'` − start) / f.
- Ownership: the driver owns the process's simulated time: commit refuses a process already on
  simulated time (a node started with `HYPHA_USE_SIM_TIME`, or `enableSimTime`), and a bus where
  another process already publishes `/clock`; it enables simulated time at the start value, and
  destroying the driver turns it off. The driver's node runs no other cycle, so the simulator
  never reports progress; commit refuses either order.
- Loops: a loop made only of triggered cycles has no delay element and does not settle. The
  driver is the delay element: a command a participant stamps `D` is read by the driver's step at
  `D + period`.


### 4.6 Open-loop playback

With `HYPHA_OPEN_LOOP=1` (or `true`, in any letter case) a replay is a playback like `ros2 bag play`:
`/clock` and the data on the `--rate` schedule, with no feedback from the nodes (#102). Unset, `0`
or `false` is the lockstep, the default (#549); any other value refuses the player and fails node
creation. The player and every node read it, so set it once for the whole launch.

- Mismatch: the mode is set per launch, in the environment of every process. An open-loop player
  that finds publishers on `/clock_progress` at its start warns once, `hypha play: N process(es)
  report on /clock_progress: they run in the replay lockstep ...`, and plays on. A lockstep player
  that hears no report within `--settle` stops with an error (5).
- Driver: a clock driver reads the switch when its cycle commits, as the player does. It steps on
  its rate schedule, with the real-time factor, or 1.0 when none is set. It publishes `/clock = start`
  once and `/clock` after each step's outputs. It opens no read of `/clock_progress`, runs no start
  barrier, waits for no acknowledgement, sends no `/clock` again, announces no event of a participant
  and never fails with `Timeout`. Expected participant names are allowed and not required: a debug
  line names them once at commit, and a driver with none is accepted. A participant outside the
  lockstep reports nothing, so the driver would otherwise wait for it for ever. The pace counts from
  the host time at which the start value went out.
- Player: `hypha play --clock` publishes the data of each chunk on the `--rate` schedule and
  `/clock` once at each chunk boundary. It reads no `/clock_progress`, runs no start barrier, waits
  for no acknowledgement, sends no `/clock` again and splits no chunk for a subscriber queue. A
  `--loop` or a restart sends the first `/clock` of the pass and goes on at once. `--rate max` is
  refused, since nothing would pace the replay, and so are `--nodes`, `--settle` and `--timeout`.
  `--chunk` sets how often `/clock` steps.
- Nodes: a node started with `HYPHA_USE_SIM_TIME=1` follows `/clock` outside the lockstep: it
  reports no progress, its plain callbacks run as their samples
  arrive with framework time the clock, and a replay cycle runs one step per deadline but holds no
  deadline for an upstream node. A replay input that lost samples (a queue overflow) is counted and logged as a warning, `replay not faithful: N samples lost on
  <topic> ...; outside the replay lockstep the run goes on`, instead of failing the run. A
  triggered cycle whose triggers come from several publishers takes a trigger stamped before its
  last step in the next step instead of failing with `SequenceGap` (execution-model.md §6.6, #412).
- Rewind: a `/clock` that goes back still restarts every node (FSR-37, 4.4): `runNode` builds it
  again in its process. The player does not wait for it, so the node misses the data that goes out
  while it starts.
- Determinism: none: what a node sees depends on the host, the load and the start order, as in
  a ROS playback. A slow node drops samples, and nothing stops the replay for it. A
  `hypha record --sync` recorder is not waited for either; record without `--sync`.

## 5. Who participates

A participant is expected either by name or by count:

- By default the player waits for every node that publishes progress during the start barrier,
  until none has appeared for `--settle` (default 2 s). This suits a single launch file. If no node
  has reported by then, the player stops with `no node takes part in the lockstep ...`: the lockstep
  is asked for, so a replay with no participant is a wrong setup, not a replay to run unpaced.
- `--nodes <name>...` adds required nodes: the start barrier also waits for each named node to
  report, and fails after 30 s if one is missing. A node that reports without being named still
  takes part. This suits scripted runs and CI. After 1 s the player names each missing node, and
  the error after 30 s names it again: `'<name>' runs but is not on /clock_progress` (a node with
  no cycle on simulated time, which takes no part) or `no node '<name>' runs in this domain`.

The player also counts the publishers connected to `/clock_progress`. While a publisher has connected
but not reported, the start barrier keeps waiting, so a recorder that announces itself with its
first report is not missed. The wait ends at `--settle` after the start, so a silent publisher delays
the start by that long and never fails the run.

A node opens its `/clock_progress` publisher when it commits its first cycle on simulated time. A
node with only plain callbacks opens none: the player does not wait for it, and no cycle holds a
deadline for it (#153).

A node that joins after the start, for example after a restart, becomes a participant at its first
progress message. The player then waits for it from the next chunk on.

## 6. Failure cases

### 6.1 A participant stops reporting or does not advance

The player never waits in silence (#148). A wait at the start barrier or for an acknowledgement
that lasts longer than 1 s prints the nodes it waits for and the `/clock` value, again whenever
that set changes:
`hypha play: waiting for '<a>' (last clock <c> ns), '<b>' (never reported) to answer /clock <v> ns`.

A participant whose reported clock does not rise for `--timeout` (default 5 s wall time) while the
player waits for it stops the replay, whether it went quiet or keeps answering the resent `/clock`
with a clock it never raises. A participant that has reached the value cannot raise its clock: its
time counts from the start of each round. The error names every node the player still waits for, each as
`never reported`, `stopped reporting: its last clock was <c> ns` or `reports <c> ns but does not
advance to <v> ns`, and ends with the advice that only cycle nodes take part in the lockstep and
that a system the lockstep cannot run plays in the open loop, with `HYPHA_OPEN_LOOP=1`. A value
that does not settle is a different error. When 1000 rounds in a row at one value raise no
participant's clock, the player stops with `/clock <v> ns does not settle: after 1000 rounds '<a>',
'<b>' still send or hold steps at it ...`: a loop with no delay (6.4, 6.7). It does not wait for
`--timeout`. An awaited node that no longer runs is
named at the end of the error: `no longer on the bus (exited or killed): '<name>'`. The player exits
1. A replay that must be
faithful does not continue quietly without one of its participants; there is no `--drop-dead`.

### 6.2 A slow participant and the effective rate

The player waits, so the replay runs as fast as the slowest participant. When the replay ends, it
prints one line with the effective rate: the data time published over the wall time, paused time
excluded. It also names what set the rate:

- At each chunk barrier the answers are put in time order. The first is charged the time from its
  send; each later one, the time after the answer before it. A participant that holds for an upstream
  is charged only its own increment, not its upstream's wait.
- The participant with the largest total charge set the rate. The line reads
  `set by '<name>' (last to answer <n> of <m> chunks, <s> s of waiting, <p>% of the wall time)`.
- If the `--rate` schedule waited longer than that, it reads `set by --rate <factor>`.
- With no participant it reads `paced by --rate alone`, or, with `--rate max`,
  `not paced, and no participant held it`.

### 6.3 The recorder as a participant

`hypha record --sync` subscribes to `/clock` and `/clock_progress`. It reports under its own node
name and takes part like any node. It answers each `/clock` sample once, with the sample's value, and waits for no other
participant. Before it reports, it drains every followed topic. The player settles a value only by a
round in which no participant sent (4.3): the recorder drained in that round what the rounds before
it sent, so every output up to a settled value is in the recording. A clock
driver settles its values the same way (4.5).

- The recorder announces itself on `/clock_progress` when it starts, and repeats the announcement
  every 100 ms until it has answered its first sample. A report with send time 0 acknowledges
  nothing, so a player that starts first or later waits for the recorder from its first chunk.
- With `--topics`, the recorder answers no sample before every named topic has a publisher and is
  followed. The recorder looks again every 20 ms. A topic that never appears makes the player stop
  with the recorder's name after `--timeout`. Topics that match only a `--topics` pattern cannot be known in
  advance, and a topic that appears after the first answer is recorded from its first frame seen.
- `--nodes <name>...` makes the first report wait until each named node has been heard. The recorder
  cannot name itself. Without `--nodes`, the first chunk may be acknowledged before a node that has
  not reported yet is heard (6.7).
- A followed topic whose queue overflows stops the recording. The recorder checks its frame sequence
  gaps at each report. It finishes the MCAP file, names the topic and the lost count, and exits with
  an error. A chunk must then hold fewer samples of that topic: lower `hypha play --chunk`. The
  recorder reads each topic through its own queue of 8, so a deeper publisher queue does not help.
- A sample that cannot be recorded (no schema, a failed write) also stops the recording, with the
  first such sample named. The recorder does not acknowledge a chunk after that.
- After the recorder stops, the player waits for it, and stops with its name after `--timeout`.

Without `--sync` the recorder is an observer. It keeps the default queue of 32, reports nothing, and
drops what it cannot record with one warning per topic.

### 6.4 Chained participants

A cycle reads from other nodes. No node holds a deadline for another. Two rules of the scheduler
give the order (4.2, 4.3):

- A value is settled before the next. The scheduler raises `/clock` to a value only after a round
  at the value before it in which every participant was there and none sent. So before a step at
  time `t` runs, every sample stamped before `t` that a participant sends is out.
- A step reads what was sent before the `/clock` sample of its round.

What follows from them:

- Rate cycles: the cut of a rate step is strict (`stamp < D`). Its inputs from other cycles were
  sent at earlier values, which are settled. Two rate cycles at one deadline run in the same
  round and do not see each other's step.
- Triggered cycles: a triggered step at `t` reads its inputs through `t`. A trigger sample
  stamped `t` that an earlier round sent is in. One that this round sends steps the cycle in the
  next round, at the same value. Two samples that one step sends reach a reader in the same
  round, so a trigger and its partner stay together (#231). Two trigger samples stamped `t` that
  one round sends run in one round, in merge order: stamp, then port.
- One instant, two rounds: take cycles A, C and E at one instant, where A triggers C and E, and E
  also feeds C. C's step runs in the round after A's, beside E's, and does not read E's sample
  stamped `t`. If E's output is a trigger of C, C steps again in the next round, at `t`. The
  result is the same on any host and in any start order; a design that had C wait for E gave
  another result for this shape.
- Feedback loops: a loop with a rate cycle or a clock driver in it has a delay and settles. A loop
  of triggered cycles alone, or a cycle triggered by its own output, sends in every round and
  never settles: the scheduler stops at the round bound and names the nodes (6.1).
- Request and reply: hypha has no service call (#552). A request topic and a reply topic between
  cycles are topics, so the rules above order them and a replay of them needs no rule of its own.
- The player publishes inputs and a recorder follows outputs; neither runs a step. A publisher
  that is no cycle of a participant, a plain callback or a host-time node, follows the same send
  time rule, but when it sends is the host's choice: it stays outside the determinism claim (§5).
- No timeout in the node. A node answers each sample; the scheduler's `--timeout` is the one
  bound on a participant that does not (6.1).


### 6.5 A publisher on wall time

Unchanged. The `replay time base mismatch` check stays, because it diagnoses exactly this case.

### 6.6 A lost input

An input (queued or latest) that loses samples in replay fails the step. A loss is a transport sequence
gap or a history eviction that the input cursor had not read. The WaitSet run then fails with `SequenceGap`,
and the node logs `replay not faithful: N samples lost on <topic>` at error level, rate-limited per topic.
An advisory input is only warned of. When it shares its source with a required one, a transport gap fails
the step whichever of the two reads it first.
In replay, a latest input counts every transport gap, as a queued input does, but an evicted sample only at
a step that finds no retained sample before the deadline that no reader rejected. Until then a newer sample
that no reader rejected, retained or held by the input, supersedes the evicted one in data time; a rejection
of it, by the step or by another reader of the history, ends that (execution-model.md §11.1). When a latest
input's history evicted the sample stamped before the deadline that the step was due, and every retained one
is at or after it, the input history is shorter than the replay chunk, and the node logs
`all N retained samples on <topic> are stamped at or after deadline D: the input history is shorter than one
replay chunk`. An input whose first samples come after the deadline logs nothing.

The count of a latest input errs only towards a loss, in three cases, and each fails its step:

- an evicted sample that a reader rejected counts, though no step would have taken it;
- eviction forgets a rejection, so every evicted sample at or before the newest evicted sample that a
  reader rejected counts as possibly rejected: it supersedes nothing;
- a step that selects nothing counts every evicted sample it passed, also one stamped at or after its
  deadline, which a later step might have found superseded: such a step fails although nothing it was
  due is lost. A step selects nothing after an eviction only when every retained sample is at or after
  its deadline, which a topic the player alone publishes never gives (6.7).

### 6.7 Limits

These are the limits of the built replay. Each is a rule for how a replay is built, not a fault to
wait out.

- Progress covers cycles only. A node on simulated time without a cycle reports nothing, so the
  player does not wait for it: a plain callback node, or the ROS bridge. Naming one with `--nodes`
  fails the start after 30 s. Its replay is not deterministic; build the node from cycles, or play
  the launch in the open loop (4.6).
- A loop of triggered cycles has no delay element, and neither has a triggered cycle that triggers
  on its own output. Its value never settles, and the player, or a clock driver, stops at the round
  bound and names its nodes (6.1); a rate cycle or a clock driver in the loop is the delay element.
  Neither is refused at setup (#443).
- Inputs are drained on every turn. A node's queues hold only what was sent since the `/clock`
  sample it last answered (4.2): one chunk of the player, split to fit the smallest subscriber queue
  (4.3), the outputs of one event time of a cycle node, or the outputs of one step of a clock
  driver (4.5). What a drain takes waits in the input's
  history, where a loss is an eviction that fails the step (6.6). For an input of a participant that
  the player or the driver waits for, on a topic that it alone publishes, with the topic's rate r, the
  chunk c and the cycle's period p:
  - the queue of a topic of the player needs no size beyond the messages of one instant. A queue of
    c x r samples, one more on the chunk grid, keeps the player from shortening chunks, which costs
    only throughput. The queue of a topic of a clock driver holds the outputs of one driver step;
  - a `Latest` input's history, its queue plus one sample, always holds the newest sample before each
    deadline: every retained sample stamped at or after the deadline came with the `/clock` that ran
    the step, and those fit the queue;
  - a queued input (`Arrivals`) needs a `perStep` of at least p x r. Its history, its queue plus
    `perStep`, then holds what its cycle has not read when a step runs: the samples stamped since the
    previous deadline, at most p x r, and the s samples stamped at or after the deadline that came
    with the `/clock` that ran the step, at most the queue q. A smaller `perStep` drops the oldest
    due samples of a step on purpose, counted in `work_limit_drops_total` and no failure, but only
    while p x r + s ≤ q + `perStep`; past that the history evicts a sample its cycle has not read,
    and the step fails. s depends on how the chunk grid lines up with the deadline grid: at 100 Hz
    with chunks and a period of 100 ms, q = 10 and a `perStep` of 9, a replay from 10 ms (s ≤ 2)
    drops one sample a step, and one from 90 ms (s = 10) fails at 200 ms. Only a `perStep` of at
    least p x r holds on every phase.

  A topic of several schemas has a queue per stream, and its history holds the sum of their depths
  plus one. A topic with several publishers gives each one its queue, and a drain empties all of them, so the
  player's queue still holds one chunk. A cycle node of the
  replay sends one event time per round, which the queue of its reader must hold. A publisher that
  is no cycle of a participant is not bounded: size the queue and the history for what it sends
  between two turns of the node, or the step fails with `replay not faithful`. A queue that overflows before a
  publisher's first frame that the node accepted fails the step the same way when the publisher's
  port came after the node's subscriber, and loses it uncounted when the port existed before it
  (`communication-integrity.md` §3). A `WaitSet` that has not reported yet does not count in its
  node's report (4.2), so its queues are guarded only from its first report.
- Several publishers on one topic are merged by stamp (#435). The history of a replay input puts
  a sample of a second publisher in front of the not yet taken samples stamped after it, by (stamp,
  publisher id), so a `Latest` input takes the newest stamp and a queued input delivers in stamp
  order, whatever the turn in which a sample arrived. A publisher's own samples keep their order.
  The scheduler has every sample stamped before a step's time out before the step runs (6.4), so
  the merge is complete when it is needed. Three cases stay in arrival order:
  - A sample stamped below what an earlier step took (from a publisher that reports no progress)
    is read by the next step: a step does not take back what it took.
  - Two publishers that stamp the same instant order by publisher id. The id is the same for the
    whole life of a process, so every lap of a looped replay gives the same order; two processes
    can differ.
  - An input on another clock keeps arrival order. A node on host time keeps the send order of
    what one drain takes.

  What a regression test of such a node compares (#365):
  - Replay against replay, in one process, to the bit. Two replays of one recording in separate
    processes can differ where two publishers stamp the same instant.
  - Replay against the live run, by the mission. The live run read the publishers in the order
    its turns fell, which the recording does not hold, so some steps differ. In one measured stack
    (`/tf` from three publishers, 1882 steps of `move_base` at 20 Hz), 33 commands differed and
    both goals were reached as live. Compare what the node is for: goals reached, error bounds,
    the rate of outputs. Do not compare its outputs step by step.
- A forward jump of `/clock` costs one step per period. It runs one step per period it covers (4.4),
  in slices of at most 1024 steps or 50 ms, so a jump across a long gap is slow, but a turn stays short.
- Simulated time is process-global. With two sim-time nodes in one process, a backward seek can be
  missed by one of them.
- An old parameter file is not checked. A `sim.max_catch_up_periods` key that is still set is
  silently ignored.
- The first chunk without `--nodes` may be acknowledged before a node that has not reported is
  heard, so the drain rule of 4.2 does not guard that node's queues for it: a chunk past a queue
  pushes its first frames out, counted only when the node subscribed before the player started
  (`communication-integrity.md` §3). The same holds for a node that connects after `--settle`: it
  takes part from its first report, and its queues are not guarded before it. Name every node that
  must take part.
- A node with `HYPHA_OPEN_LOOP=1` under a lockstep player sends no report, so without `--nodes`
  the player cannot tell it from a node that takes no part and does not wait for it. Named in
  `--nodes`, it fails the start with a cause that names `HYPHA_OPEN_LOOP`. Set the switch once for
  the whole launch (4.6).
- The order is tested with two nodes, including a feedback loop, and with a chain of three nodes
  over two topics at chunks of 50 and 200 ms (`a_topic_chain_across_three_nodes_repeats_exactly`).
  Longer chains and a cycle triggered by its own output are not tested; a loop of two triggered
  cycles is (`play_lockstep_waits.rs`).
- A forward jump that no scheduler steps, a second replay against nodes still running or a clock
  from a third party, runs each cycle's periods in one turn. The nodes then send in bursts and read
  each other's samples of the jump one round late: a jump is not ordered.
- Replay speed follows the number of event times and the depth of the chain, not `--chunk`: each
  event time costs at least one round, and one more per stage that reacts at the same instant.
- The recorder misses losses it cannot see. A loss is counted when the next frame of that
  publisher arrives. A loss before a publisher's first accepted frame is counted only when the
  publisher came after the recorder's subscription. A loss at the end of a publisher's stream, when
  no later frame follows it, is not counted.
- A burst of more than 8 samples of one topic within one chunk can outrun the recorder's queue at a
  high `--rate`. With `--sync` the recording then stops (6.3). Without it, the samples are dropped.
