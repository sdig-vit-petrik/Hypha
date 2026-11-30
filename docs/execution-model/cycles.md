# Execution model: freshness and cycles

Part of [Execution model](../execution-model.md).

## 6. Freshness and periodic cycles

Three durations, never one standing for another:

| Meaning | Measured from | Configured by |
|---|---|---|
| Staleness of an input | the newest sample's send time, at each capture | the port's `silence_ms` (section 6.4) |
| Stagnation of an input | the last change of its alive value, on the step's deadline | `stagnation_ms` with `setAlive()` (section 6.4) |
| Age of the source data | the measurement stamp | not checked in this release |

A cycle judges all its inputs together, at one instant: host monotonic time, or the replay
cut on simulated time. A sample exactly at its limit is still usable. An input that is not
wired or has never received a sample is `NeverArrived`; one past its limit is `Stale`.

### 6.1 Cycle execution

A cycle is a periodic (or triggered) registration on the node's `WaitSet`. State lives in
the members of the `hypha::CycleNode`; its `Latest`, `Arrivals` and `Output` ports hold the
typed capture of each call to `void step(const hypha::CycleTime& time)`. A `CycleNode`
takes its rate from `rate_hz` in `[cycle]` or from `setRate()` in `setup()`, and its
triggers from `setTrigger(port)`. The cycle has the node's name; a composed `hypha::Cycle`
has its own and uses `setRate()`.

Timers first: each turn runs due timers and cycles, in registration order, before new
ingress. A step therefore reads data ingested in an earlier turn, and a slow earlier
callback delays later cycles.

`CycleTime`: `now` is the step's framework time, `stamp` the same as a ROS header
stamp, `dt` the time since the previous step started (none on the first step), `missed` the
missed periods. `hypha::now()` returns `time.now` while the step runs. On host time `dt` is
monotonic, so a system-clock step never makes it negative; `now` and `stamp` follow the
system clock. A forward gap shows in `dt` and `missed`, with no catch-up burst. On simulated
time a clock that goes back ends the run with `ClockRewound` (section 11.1). A paused
simulation stops cycles while ingress and housekeeping go on.

Capture: a `Latest` input selects the newest accepted sample. A queued (`Arrivals`)
input has its own cursor, examines up to its share per step (section 6.5) and keeps the
rest for a later step. A step can see no new sample while its input is healthy: test
`samples().empty()` for "nothing new", and the verdict for health (`Usable` within the
limit, `Stale` after). Captured samples are consumed before the step runs, so a failed step
does not see them again.

Decode: the C++ SDK decodes samples into the ports before the step. A `Latest` port
decodes a value once, when it becomes the value. A sample that does not decode fails
nothing: it is counted, logged at most once per 10 s per input, and the input is judged
without it. A `Latest` port keeps its previous value (`lastKnown()`; `*port` reads only a
usable value); an `Arrivals` port delivers the other samples.

Send: `send(message)` serializes into a transport loan held until the step returns.
Each output has a per-step send limit (default 1, `perStep()`), and its publisher holds
that many loans. After a successful step the loans go out in call order across outputs;
after a failed step they are released unsent. Exceeding a send limit fails the step with
`ResourceLimit` and sends nothing. Use `Cycle::health()` and `introspect()` for
diagnostics; reading them does not move the capture.

### 6.2 Cycle timing limits

- No deadline guarantee. Due cycles run in registration order, and a slow step delays
  the ones after it. The delay from a sample's arrival to the step that reads it depends on
  the work limits of section 5 and the other registrations: measure it on the target.
- `now` is read before the decode, so it is not when the algorithm runs. Time real work
  with `hypha::steadyNow()`. A callback's duration includes decode, step and encode.
- On host time `now` is the wall time when the step starts, not its deadline, so it
  varies with how late the run woke (section 11).
- `missed` is a per-step delta, 0 when on time, never a total (`Cycle::health()` keeps
  the total). A host timer starts counting at the first run turn. A triggered step, a
  replay step and a rewind report 0; a forward jump of `/clock` runs one step per period
  instead. A system-clock step is not a gap. A cycle committed before the first simulated
  time arrives reports a large count at its first tick: start such a cycle after simulated
  time arrives.
- A managed source copies each payload into its history below the C ABI and releases
  the transport loan at once, except a large `View` input read in place (cpp-api.md §5.0).
  The history limit counts samples, not bytes. Never reinterpret a serialized payload as a
  C++ message with vectors or strings.
- Rate-cycle inputs do not wake the `WaitSet`; only triggers do (section 6.6). Each tick
  drains every bound source into its history before capture; cycles that share a source
  share its history. Size a source's queue for at least one period of arrivals: an
  overflow drops old samples, and a queued input counts the sequence gap in
  `overrun_total` after the next surviving sample (a `Latest` input does not).
- On simulated time the `/clock` subscriber is notified, so the node wakes when time
  moves.
- Data time: every frame carries a framework send time: the framework clock of the
  publisher, simulated time on a sim-time node, the recorded time from `hypha play`. The
  player publishes `/clock = T` only after every message stamped at or before T
  ([replay-flow-control.md](../replay-flow-control.md) §4.3 gives the one exception), and
  only after every participant reported, on `/clock_progress`, a `clock_sent_nanos` at or
  after the send floor and a `clock_nanos` at or beyond T. A participant that holds a
  deadline reports less. On simulated time a cycle judges its inputs in data time
  (section 11.1); on host time, by host transport time.
- Services are the request and reply of `Requests` and `Calls` ports, or of a plain
  node's server and client (cpp-api.md §8).

### 6.3 Cycle failure

| Condition | Result |
|---|---|
| An input is missing or stale | The step runs with that verdict. The application decides; the framework never supplies a default. |
| An output is not sent | Nothing is published for it. |
| The step throws | The step fails with `Panic` (`ResourceLimit` for `std::bad_alloc`). Nothing is sent. |
| A payload passes CRC and schema checks but does not decode | Counted (`RequiredInput.undecodable`), logged at most once per 10 s per input, judged without it. The run goes on. |
| A send is refused, or a payload exceeds its publisher's bound | Checked at reserve and before the first send. The step fails and nothing is sent. |
| No free loan (`PoolExhausted`) | The message is dropped and the step goes on. The run fails at dispatch unless the output is `diagnostic` (C ABI `DropPoolExhausted`), which counts `output_pool_drops`. The dropped message takes its sequence number, so subscribers count the loss. |
| `Disconnected`, `Backend`, or a send's `InvalidArgument` or `InvalidState` | The run fails. |

- The `WaitSet` is one failure domain. A terminal failure stops the run and every
  cycle of the node. Work that must survive it belongs in another process.
- Sends are not atomic. A later failure does not undo an earlier send or a state
  change. If the process dies between two sends of one step, consumers get the first and
  never the second, with no loss counted (the unsent frame took no sequence number); the
  second input turns `Stale` after its own limit. Outputs of one step carry one send
  stamp, so a consumer that needs both can compare stamps.
- A failed step never replays its captured samples.
- The framework never calls `exit()` and never invents a safe output. It cannot
  promise that a stop command reaches the bus after a failure; a system watchdog covers
  that.
- A failed send and a failed notification after a successful send differ: the second is
  only a degraded diagnostic.

### 6.4 Input supervision

Every enabled input has a silence limit, or says it has none. `silence_ms = 0` in its
table (a ROS timeout of 0.0) or the tag `unsupervised` in code means no limit. Without
either, the start is refused; an input never loses its limit because a key was left out
(`hypha_runtime::port_limits`). An *untimed* input is `NeverArrived` before its first
sample and `Usable` after, never stale, and logs no fault (`Input::untimed()`,
`silence_nanos = 0` in `~/introspection`, "no time limit" in `hypha top`). A required
untimed input keeps the node `WAITING` until its first sample.

The runtime (`hypha_cycle`) detects; the application decides what a fault means. There are
two checks. Staleness uses one limit, `silence_ms`, for both the verdict (`Stale`) and
`stale()`; `age_rejections_total` counts the samples it refused. Stagnation is `stagnant()`.

1. Every port with a limit is judged once per step, at capture, before the step: the
   resolution is one cycle period.
2. Staleness uses the capture clock: host monotonic time against the sample's transport
   send time, or the replay cut against its framework send time. The wall clock plays no
   part, so a wall-clock step neither delays nor advances timers, fallbacks or verdicts.
3. A port is stale when its newest sample was sent more than `silence_ms` before capture. A
   sample that is already too old when it arrives is refused and does not end staleness;
   only a fresh one does. A queued port is judged by its newest sample too: a slow publisher
   gives `Usable` steps with no new sample, a stopped one gives `Stale` steps.
4. A port that has received nothing counts from its first evaluation. A sample stamped after
   the capture clock has not aged.
5. Stagnation needs a life sign: an integer in the payload that the original source
   advances, declared with `setAlive()`. It is for data that comes through a relay (a
   driver, the ROS bridge, a gateway), where the frame sequence only proves the relay ran.
   A topic a hypha cycle publishes needs none: its sequence advances only when the step ran,
   and `silence_ms` catches a stopped sender. An unchanging payload is not stagnant. The
   C++ port reads the life sign; the runtime applies it after the step.
6. The stagnation timer starts at the first alive value and restarts at any change (a wrap
   included). It runs only while the port is not stale, so a port is never both; a port
   with no sample is stale, not stagnant. It runs on the step's deadline
   (`CycleTime::scheduled_nanos`: monotonic on host time, simulated time in a replay), not on
   the wall clock.
7. Disabled and ignored differ. A disabled port (an `Optional` port whose `topic`
   is empty or unset) reads nothing and is never stale or stagnant. An ignored port
   (`setIgnored(true)`) hides its fault from `stale()` and `stagnant()`; `ignored()` shows
   the override.

The frame's checks each cover their own fault: the CRC corruption, the sequence loss,
repeats and reordering, the send time delay and silence, the life sign a relayed source
that stopped while its relay still sends.

Log lines (module `hypha`), once per change, at the end of the step that saw it. There
is no periodic summary, and the initial wait logs nothing; an untimed input never logs
`never arrived`. `<in>` is `cycle '<cycle>' input '<port>' (<topic>)`, or `cycle '<cycle>'
input (<topic>)` without a table. An advisory input's line ends in ` (advisory)` and logs
at INFO instead of WARN. Ages and limits are whole milliseconds.

| Change | Level | Line |
|---|---|---|
| first usable sample | INFO | `<in> is usable` |
| usable → stale | WARN | `<in> is stale: newest sample is <age> ms old, silence_ms = <limit>` |
| no sample for the whole limit since start | WARN | `<in> never arrived: no sample for <age> ms, silence_ms = <limit>` |
| alive value stopped changing | WARN | `<in> is stagnant: alive value unchanged for <t> ms, stagnation_ms = <limit>` |
| back to usable | INFO | `<in> is usable again` |
| `setIgnored(true)` while faulted | WARN | `<in> fault is ignored` |
| `setIgnored(false)` while faulted | WARN | `<in> fault counts again` |

### 6.5 Queued work: budget, overflow and loss counters

A queued input examines at most its share per step (`perStep()`, default 8). An optional
cycle budget (`arrival_budget` in `[cycle]`) caps all queued inputs together and is shared
among those with pending samples; idle and `Latest` inputs take none.

There is one overflow rule: the pending samples beyond the share are the oldest, so the
input discards them, examines the newest, and counts each discard. A `newestOnly` input
(C ABI `HYPHA_CYCLE_INPUT_MODE_NEWEST`) has a share of one, while its queue keeps the depth
of its `perStep()`. In a triggered cycle the triggers keep their pending samples for later
steps, and on host time a non-trigger queued input keeps the samples sent after the
trigger sample (section 6.6).

Each cause of loss has its own counter:

1. History overwrite: the history dropped a sample before the input read it (`overrun_total`).
2. Age rejection: the input read it and the age rule refused it (`age_rejections_total`).
3. Overflow discard: beyond the share, or passed by a `newestOnly` trigger for a newer one
   (`work_limit_drops_total`, section 6.6 item 7).
4. Clear: a step's `clear()` dropped an admitted pending sample (`cleared_total`, section 6.8).

Health queries read the transport's missing-sequence count atomically, without taking the
history locks. Fields, TOML keys and rules: [cpp-api.md](../cpp-api.md) §5.4.

### 6.6 Triggered cycles

A cycle runs on a rate or on triggers, never both; a cycle with both or neither is refused
at start with `InvalidArgument` and one log line. A trigger is one of the cycle's
`Arrivals` inputs (`Cycle::setTrigger(port)`, C ABI `hypha_cycle_set_trigger` on a cycle
created with period 0). Each call adds one trigger; a repeat adds nothing; order does not
matter; at most 64. A trigger has its own silence limit, or none (an untimed trigger, section
6.4, which has no fallback, is never stale and never late). Two triggers may not share one
topic through `sharing()`, since each sample would step twice (`InvalidArgument`).

1. One step per trigger sample. All trigger samples run in one order: framework send
   stamp, then port (the binding index, which is construction order in C++), then arrival
   order. In a step the port that fired holds exactly its sample and every other trigger
   holds none; test `samples()` to see which fired. Two steps at one time give `dt = 0`. A
   turn runs every due trigger sample; the trigger's queue depth bounds them, and a queue
   overflow is a counted transport loss. The share, the cycle budget and the overflow
   discard do not apply to triggers, only to the other `Arrivals` inputs.
2. What the step sees.
   - Its time: `CycleTime::now` is the send stamp of every output of the step. Under
     simulated time it is the trigger sample's send time T (a fallback's own time). On
     host time it is the wall time when the step starts, as for a rate step, so outputs do
     not carry the trigger's stamp: a node that needs it copies the payload's
     `header.stamp` or reads `sentAt(index)` of the trigger port. (`scheduled_nanos` in
     the C ABI is T on simulated time, and the trigger's monotonic send time on host time.)
   - The trigger sample is delivered without a second age check: the schedule judged it
     once (item 3). The step is empty only if the sample does not decode. Each trigger port
     is judged by its newest sample against its own limit: on simulated time the samples
     sent at or before T, aged T − sent; on host time every kept sample.
   - The other queued inputs follow one rule on both clocks: *a trigger step holds what
     the upstream step that sent its trigger sample sent with it, and nothing a later
     upstream step sent.* One step stamps all its outputs with one send time, so a pair a
     driver publishes (an IMU and a magnetometer message) meets in one step, live and in a
     lockstep replay (#231).
     - On simulated time the step reads every other input through T, whatever the input's
       mode: stamped T is in, stamped after T is out. Two upstream steps at one T count as
       one. A fallback at T reads through T too. Item 5's hold makes this deterministic. A
       publisher that reports no progress (a plain callback) is not waited for, so whether
       its sample stamped T is in the step depends on arrival
       ([replay-flow-control.md](../replay-flow-control.md) §4.3). Several trigger samples
       stamped T run as several steps at T; the first takes the queued samples stamped T.
       A grid (rate) step is cut strictly before its deadline instead (section 11.1).
     - On host time the input takes its pending samples, in arrival order, up to the first
       one sent after the trigger sample (by host send time). A sample sent by the same
       upstream step has the same send time and is taken; a later one waits for a later
       step or a fallback. With two publishers, an earlier sample that arrives behind a
       later one waits with it. The verdict counts every arrived sample. A `Latest` input
       captures as on a host-time rate step: the newest kept sample, which may be newer
       than the trigger. The two inputs of a `Transforms` port (section 6.7) are queued
       inputs and follow the rule above.
3. Fallback: when no step ran for the shortest silence limit among the timed triggers,
   one step runs with no trigger sample, and again every shortest limit until a trigger
   comes. Untimed triggers count for no fallback. A cycle whose triggers are all untimed
   runs no fallback, and no step before its first trigger: `~/state` shows its required
   inputs `NEVER_ARRIVED` and the node `WAITING` (`CycleState.steps` is 0), as a ROS
   callback with no timeout never runs.
   - The limit counts from the last step, or from the cycle's first evaluation if later; a
     trigger stamped before the first evaluation moves it no earlier. In the fallback step
     every trigger is empty; one without a sample for its own limit is stale.
   - A trigger stamped exactly at the fallback time runs instead of the fallback.
   - On host time a trigger older than its own limit (exactly at the limit still steps), or
     stamped before its port's last trigger step, runs no step: it is consumed and counted
     in `age_rejections_total`. A trigger stamped before another port's last step, or
     before a fallback, steps at that step's time, so step time never goes back.
   - The send stamp is aged once, on receipt; the silence then runs on the monotonic clock,
     so a wall-clock step moves no fallback. Fallbacks a late turn missed run as one step at
     the latest due time. On simulated time each fallback runs, at the last trigger stamp
     plus multiples of the limit, so replays repeat them.
4. Wake-up: each trigger wakes the `WaitSet` when its publisher notifies, and the
   `WaitSet` wakes at the next fallback or step deadline (item 8). A wildcard trigger has no listener: the
   cycle polls its triggers every tenth of its shortest limit, at least every millisecond
   (every millisecond if no trigger has a limit). On simulated time the wake follows a
   cycle timer (section 11.1).
5. Simulated time: the hold. A step at T runs when the clock is at least T and every
   upstream of the cycle has reported at least T on `/clock_progress`, so no trigger
   stamped T can still come. (A grid cycle needs only T − 1 ns, since it cuts strictly
   before T.) A held step waits for as long as its upstream does not report; the player's
   `--timeout` is the bound.
   - Each port's trigger stamps must ascend in arrival order. A trigger stamped before the
     last step (from a publisher that reports no progress, or from several publishers whose
     samples arrive out of order) fails the run with `SequenceGap`, and the log names both
     times. A tie with a non-reporting publisher's samples runs in arrival order.
   - Outside the lockstep (`HYPHA_REPLAY_LOCKSTEP=0`) there is no hold, and two publishers'
     samples arrive in any order (#412). A step at T runs once the clock is at least T. A
     trigger stamped before another port's last step steps at that step's time, as on host
     time. One stamped before its own port's last step runs no step and is counted in
     `age_rejections_total`. Neither stops the run.
   - Service edges need one nanosecond less. Requests (`hypha::Requests`) and responses
     (`hypha::Calls`) are cut strictly before T on both kinds of cycle, so a triggered
     step at T needs its service peers at T − 1 ns only. An upstream that also sends the
     cycle a topic still has to report T. Without this, a triggered client and a triggered
     server would wait for each other for good.
   - Within one `WaitSet`, a client and its server hold each other the same way, and so
     do two cycles joined by a topic (section 11.1). Cycles of two `WaitSet`s of one node
     report as one node and are not held: their replay is not deterministic, and for
     services the cycle logs it. A peer that reports no progress (a tool, a plain node) is
     no upstream: its requests and answers are read at the first step after they came.
6. Progress and loops: a triggered cycle reports at most the lowest clock its topic
   upstreams reported (a cycle of its `WaitSet` that sends a topic it reads counts as one),
   and stays below its earliest pending trigger, fallback or step deadline. Requests and responses step
   no cycle, so a service peer bounds which steps run, not the reported clock. A feedback
   loop made only of triggered cycles has no delay element and holds for good, until the
   player's `--timeout` ends it with an error naming the loop's nodes. Give a loop a delay
   element: a rate cycle or a clock driver. `/tf` makes such loops easily: two localizers
   that each broadcast `/tf` and read it through a `Transforms` port read each other. One
   whose lookups need no dynamic transform reads `/tf_static` only
   (`TransformTopics::staticOnly()`, [cpp-api/tf.md](../cpp-api/tf.md)), and the loop is gone.
7. Newest only: a `newestOnly` trigger (C ABI `HYPHA_CYCLE_INPUT_MODE_NEWEST`; ROS's
   `queue_size` 1) steps on the newest of its samples due together and passes the older
   ones. Each passed sample is consumed with no step and counted as an overflow discard
   (section 6.5): `work_limit_drops` in its next step's report, `work_limit_drops_total`,
   and `dropped` in `~/state` for a required input. Only the reader changes: the queue keeps
   its depth and nothing is lost on the wire.
   - On host time "due together" is every sample pending when the node gets its turn, so a
     slow step next steps on the newest sample, not a backlog. Item 1's merge still holds:
     another trigger's sample stamped between a passed sample and the newest steps first. A
     sample older than its limit is late (item 3), not passed.
   - On simulated time a sample is passed only by a later sample of the same stamp T, as one
     upstream step sends them; by item 5 they are all there, so the result follows from the
     recording. A non-reporting publisher's second sample at T that arrives after the step
     at T steps on its own. Two publishers on one topic are merged by stamp
     ([replay-flow-control.md](../replay-flow-control.md) §6.7, #435).

8. Step deadline: a step may ask for a wake-up at an instant of its own
   (`Cycle::setDeadline(Time)`, C ABI `hypha_cycle_emission_set_deadline`), as a ROS timer
   started by a callback does. The request has no tie to any silence limit, so a group
   timeout of 100 ms runs with `silence_ms = 0` or with a limit of seconds.
   - At the instant one step runs with no trigger sample, `CycleTime::atDeadline` true and no
     trigger stale because of it: the wake-up was designed, so it logs no stale line. A
     trigger that is past its own limit by age still judges as item 2 says.
   - A new request replaces the old one. A sample before the instant steps as usual and
     leaves the request. The step at the instant spends it; that step may ask again.
     `clearDeadline()` drops it. A step that asks nothing leaves the request as it is, and a
     fallback step does too.
   - A trigger stamped at the instant runs first. A fallback due before it runs first, and
     the step at the instant counts as a step for the next fallback (item 3). An instant
     not after the last step runs on the next turn, at that step's time.
   - Time: `Time` is the step's own clock, simulated time or, on host time, the wall clock
     (`CycleTime::now + 2_s`). On host time the wake-up follows the monotonic clock from
     the call, so a wall-clock step moves no deadline. On simulated time the step runs at
     exactly the instant, and the node holds `/clock` there like a fallback (item 5, 6): in
     a lockstep no clock past the instant is granted before the step ran.
   - A rate cycle has no samples to wake: `setDeadline` there throws `std::logic_error`
     (the C call returns `InvalidState`). A wildcard trigger with no listener polls
     (item 4), so on host time its deadline runs up to one poll period late.

### 6.7 The TF input

A cycle reads TF with the tier-2 companion `hypha::Transforms` ([cpp-api/tf.md](../cpp-api/tf.md)):
two ordinary queued inputs and a buffer in the C++ SDK. The C ABI has no TF symbol. A lookup returns
an explicit result and never waits.

1. Filled under the step's cut. The port is two advisory, unsupervised
   `Arrivals<tf2_msgs::TFMessage>` inputs with no table, on `/tf` and `/tf_static`, so their
   capture follows section 6.6 item 2 and section 11.1 as for any queued input: on simulated time the samples sent strictly before a rate step's time, or
   at or before a triggered step's time; on host time every pending sample, and in a triggered step
   those sent up to the trigger sample. Before the step's first lookup, and when the step returns, the
   captured samples go into the buffer (`/tf_static` as static). A step's lookups depend only on the
   samples delivered up to its cut, so a replay step answers as it did in the recording. A sample that
   does not decode is left out by its input, as on any input (`hypha_cycle_image_reject_sample`),
   and the step goes on.
2. Refused transforms are left out: what `hypha::transformRefusal()` refuses (an empty frame name,
   a stamp whose `nsecs` reaches one second, a non-finite value, a rotation that is not a unit
   quaternion), a second parent, a cycle, a frame both static and dynamic. `Transforms::refused()`
   counts them; the port's error line names the latest, at most once every 10 s with the count. The
   port keeps each frame's last refusal until a transform of that frame is accepted again, and a
   lookup that fails on such a frame answers `Refused` (#123).
3. Lookups: [cpp-api/tf.md](../cpp-api/tf.md) section 10 gives the answers.
4. A clock that goes back. On simulated time the run ends with `ClockRewound` and the
   process restarts with an empty buffer (section 11.1). A host wall-clock step does not end
   the run: a dynamic transform stamped more than the buffer length before its frame's
   newest one drops that frame's older transforms, so lookups answer from the new timeline
   at once. Descendants and static transforms keep theirs. Logged once per frame and step:
   `hypha: cycle '<cycle>' TF input: '<child>' in '<parent>' is stamped <d> s before its
   newest transform, more than the <c> s buffer: its older transforms are dropped`.
5. Static transforms: `/tf_static` is read with depth 32, one latched sample per
   publisher a topic can have, so a late cycle sees every static publisher.
6. Losses: a `/tf` burst larger than the queue is a counted transport loss and, on
   simulated time, fails the replay step with `SequenceGap`; lost samples are never
   interpolated over. A step takes at most 32 samples per topic; more pending drops the oldest as
   work-limit drops (`work_limit_drops` of the input's `bindingHealth()`, logged by the port), the
   same in every run of a replay. The two inputs share the cycle's `arrival_budget` with the other
   queued inputs; a cycle that sets one leaves room for TF.
7. Loops: every `/tf` publisher is an upstream of the cycle. Two triggered cycles that
   feed each other through TF form the loop of section 6.6 item 6.
8. Clear: `clear()` forgets the dynamic transforms and keeps the static ones (section 6.8).

A plain node uses the same buffer through `hypha::TransformBuffer`, over two ordinary subscribers.
The node's run puts each `TFMessage` into the buffer as it arrives, with no cut, on either clock. A
lookup may come from any thread; one lock guards the buffer per message or lookup, and no lookup waits
on the transport. An undecodable message is the subscriber's to count and fails nothing; a `/tf` loss
is the subscriber's missing-sequence count.

### 6.8 Clearing an input or the TF input (a reset)

A node that resets (robot_localization's `reset` and `set_pose`, an EKF restart, a tracker
reset) forgets what it received. A step calls `clear()` on an input (C ABI
`hypha_cycle_image_clear`) or on its `Transforms` port. The rules of an input are below the C ABI
(`hypha_cycle::BindingCapture::clear`); the TF port's are the companion's (item 6).

1. Applied when the step returns, like `setIgnored()` and the outputs. The rest of the
   step still reads what it captured (`*port`, `samples()`, every lookup). Two clears of one port in one step are one.
2. What an input forgets: its value (`has()` and `lastKnown()` of a `Latest` port turn
   false and throw), and the samples the step's capture admitted and left pending. A rate
   step leaves none pending; a host-time triggered step can leave those sent after its
   trigger (section 6.6 item 2), and they are dropped. A sample the capture did not admit
   stays (on host time one that arrived after capture, on simulated time one sent at or
   after the step's time). So a clear at step T drops exactly what was pending at T, in
   every run and every `--chunk`.
3. A trigger port cannot be cleared: its pending samples are planned steps. `clear()`
   throws `std::logic_error` (C ABI `InvalidArgument`).
4. Supervision: until a sample after the clear arrives, the input has no value and is
   `NeverArrived`. Silence keeps counting from the newest sample before the clear: the input turns `Stale` on
   the schedule it had without the clear, so a clear never hides a stopped source and logs
   nothing for one that keeps sending. Stagnation keeps its
   value and timer; `received()` and `deliveredCount()` keep counting. The next usable
   sample logs `<in> is usable again`.
5. Counters and log: dropped samples count in `cleared_total` of `bindingHealth()`
   (cause 4 of section 6.5), in no loss counter, and not in `~/state`'s `dropped`: a clear
   is the application's choice. Each clear logs one INFO line: `hypha: <in> cleared: <n>
   pending sample(s) dropped`.
6. The TF input: `Transforms::clear()` forgets every dynamic transform, like tf2's
   `Buffer::clear()`, and keeps the static ones. A lookup through a forgotten frame answers
   `UnknownFrame` (or `Refused` if its newest transform was refused) until a new transform
   arrives, and an earlier stamp then starts a new history. Logged: `hypha: cycle '<cycle>'
   TF input cleared: <n> dynamic frame(s) forgotten, static transforms kept`. The port's two
   inputs are not cleared: the step already took what they admitted.
7. Replay: a reset at step T forgets the samples stamped before T, and the step at
   T + period sees those stamped in [T, T + period). A `testing::StepHarness` step records
   the clear (`cleared(port)`) and applies it when the step returns: the input is
   `NeverArrived` until the test gives it a value, and a Transforms port keeps only its
   static transforms.
