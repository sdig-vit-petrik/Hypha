# Execution model: timers and replay

Part of [Execution model](../execution-model.md).

## 11. Timers

A plain timer is `testing::Bus::timer(period, callback)` in C++, which returns a
`hypha::testing::Timer` on the bus's `WaitSet` and throws `std::runtime_error` if refused, and
`attach_timer` on a `WaitSet` you created in Rust. A C++ node paces its work with a rate
(`setRate()`), not a timer, and `runNode` runs its own `~/state` timer inside the library. It is
the one periodic registration; there is no timer thread.

- Clock: on host time a timer is due on the monotonic clock, so a system-clock step
  neither delays nor advances it. The wait of the `WaitSet` ends at the earliest
  deadline: a futex wait with a timeout on Linux, `os_sync_wait_on_address` with a timeout on macOS
  ([architecture/shm-transport.md](../architecture/shm-transport.md) §7). On
  simulated time a timer follows `/clock`.
- Pace: a node whose source supplies a host clock that does not sleep
  (`HostClock::sleeps` returns false) runs its `WaitSet` at the manual pace. A turn then
  never waits: it reads no host clock for the wait, and every periodic wake counts as ticked
  once per turn. Whoever drives the turns also drives that clock. A run limit ends such a run
  after its first turn.
- Thread: it runs on the same thread as the subscription callbacks, never at the same
  time.
- No burst. If several periods passed since the last sweep, the callback runs once and
  reports the missed periods; the next on-time call reports 0. This holds for plain timers
  and host-time cycles; a cycle on simulated time replays its deadlines (section 11.1).
- No rewind. When `/clock` moves back, the timer fires nothing and its run ends with
  `ClockRewound`; `runNode` restarts the process (section 11.1). A host wall-clock step is
  not a rewind.
- A second rate inside a step is not a timer: the step polls its own grid on `CycleTime`
  ([cpp-api.md](../cpp-api.md) §5.4), so a replay repeats its ticks. It wakes nothing.

### 11.1 Cycles on simulated time

A cycle on simulated time is a replay cycle: it runs every period in data time, so results
do not depend on how fast the clock moves or on the host.

A simulator can drive `/clock`. A rate cycle marked `Cycle::setClockDriver` publishes its
start value with no step, then steps only after every participant acknowledged the previous
value, as `hypha play` waits for its chunks. Its first step is one period after the start.
The start is 0 to, not including, 2^32 s (the range of `/clock` seconds); another value is
refused (`hypha_cycle_set_clock_driver`, with the range in `hypha_last_error`). Rules:
[replay-flow-control.md](../replay-flow-control.md) §4.5.

- Deadlines are on the grid: whole multiples of the period, the first strictly after the
  first clock value the cycle sees, so the phase does not depend on start time. A clock
  value is a `/clock` sample, `setSimTime`, `advanceSimTime`, or `enableSimTime` with a
  start. The initial zero is a placeholder that sets no phase.
- One step per expired deadline. When the clock passes `D1 < D2 < … ≤ now`, inputs are
  drained once, then one step runs per deadline, each with `now = Di`, `missed = 0`, and
  outputs and header stamps of `Di`.
- Each step sees its deadline's data: samples sent before `Di`. A queued input stops its
  cursor there; a `Latest` input takes the newest by arrival before it (with several
  publishers, which arrived last depends on host timing, replay-flow-control.md §6.7). A
  sample sent at `Di` belongs to the next step.
- Ages are data-time ages: `Di − sent`, for silence and stagnation alike. A sample 600 ms
  old at the deadline is stale under a 500 ms limit, whatever the host speed.
- Wake-ups follow the clock: the node wakes on each `/clock` event; timers do not poll.
- Progress is reported per `/clock` sample. After each turn, a `WaitSet` with a replay or
  triggered cycle publishes `hypha_msgs/ReplayProgress` on `/clock_progress`: the node's
  name, a clock value and the send time of the sample it answers. First it drains the inputs
  of every replay cycle (not its plain subscriptions), so samples sent before that `/clock`
  are in the histories. The value is the sample's, lowered to 1 ns below the earliest
  deadline a sliced turn did not reach. The report also names the node's next event and the
  samples it sent. Every new sample gets a report, even at a repeated value.
- No node holds a deadline for another. The scheduler, `hypha play` or a clock driver, orders a
  lockstep replay: it settles each `/clock` value in rounds before the next, and steps the clock
  event by event (replay-flow-control.md §4.3, §6.4). A drain takes only what was sent before the
  `/clock` sample of its round, so what a step reads depends neither on `--chunk` nor on which
  node or cycle ran first. The rule is the same between nodes and between cycles of a node's one
  `WaitSet`: a sample that a step sends is read from the next round on.
- A time-base mismatch is reported. A sample stamped more than 250 periods past a
  deadline can never be admitted, usually a wall-clock publisher feeding a replay. Logged as
  `replay time base mismatch`, at most once a second per topic.
- Forward jumps are stepped, in slices: one step per expired deadline, none skipped. A
  replay cycle runs at most 1024 steps per turn and starts none after 50 ms; the next turn
  follows at once, after checking stop and limit and reporting progress, so a bounded run
  ends and the player's `--timeout` holds. A triggered cycle admits at most 1024 events per
  turn. A jump over 1024 periods logs `hypha: cycle '<name>' steps <n> periods for a forward
  jump of /clock from <a> ns to <b> ns`. One replay run makes no jumps (the chunks are
  contiguous); a second `hypha play` against still-running nodes jumps the whole gap, so
  restart the nodes between runs.
- Nothing rewinds in place. When simulated time goes back under a timer or cycle, the run
  ends with `ClockRewound` and logs it; `runNode` builds the node and the application again in
  the same process, and it rejoins on the next `/clock` (replay-flow-control.md §4.4). A node that follows `/clock`
  also checks `/clock` itself, whatever it holds and in the open loop too: a lower sample is
  not applied, the run ends with `ClockRewound`, and the node logs `hypha: '<node>' saw
  /clock go back from <a> ns to <b> ns` (#130). A CLI tool (`_hyphacli_<tool>`) follows the
  clock back. The new process anchors its grid on its first clock value, so a repeated pass
  runs on the same phase. A plain timer starts one period after that first value.

Faithfulness: a replay is faithful when no sample it should have read was lost: no
transport overflow (a sequence gap) and no history eviction of an unread sample. A step with
a new loss on any input fails, and its `WaitSet` run fails with `SequenceGap`; in the open
loop (section 11.2) the loss is counted and warned of. The node logs `replay not faithful: N
samples lost on <topic>` at error level, at most once per topic per second (repeats are
summed), and the binding counts the losses in `overrun_total`.

A `Latest` binding counts differently:

- On host time it counts neither gaps nor history losses: an unread value was superseded.
- On a replay it counts every transport gap. A sample it passed over, or had not read when
  the history evicted it, counts only at a step that finds no kept, unrejected sample before
  its deadline. Until then a newer unrejected sample (kept, or held by the binding)
  supersedes it, since every later deadline admits that sample. A rejection of that sample,
  by the step or by another reader, ends the supersession. A step that selects nothing counts
  every evicted sample not superseded by one the binding holds for good.
- The count errs only towards a loss, in the three cases of replay-flow-control.md §6.6: an
  evicted rejected sample, an evicted sample at or before the newest evicted rejected one,
  and a step that selects nothing counting an evicted sample stamped at or after its
  deadline. The last cannot happen on a topic only the player publishes to a node it waits
  for.

When samples were accepted but none is admitted because every kept sample is stamped at or
after the deadline, the history is shorter than one replay chunk. The binding's C ABI verdict
is `EMPTY` (not `NEVER_ARRIVED`), or `STALE` for a queued binding past its limit; an Arrivals
port shows `Usable` with no new sample, a Latest port without a value `NeverArrived`. If the
history evicted a sample stamped before D, a `Latest` binding logs `all N retained samples on
<topic> are stamped at or after deadline D: the input history is shorter than one replay
chunk`. An input whose first samples all come after D logs nothing.

Foreign clocks: a topic relayed from another domain carries that domain's simulated clock,
which this node's deadlines cannot cut. A replay step reads it by its stamps like any input
(#516 removed the host-clock capture).

Sizing: `hypha play --clock` waits for the nodes and a node drains its replay inputs every
turn, so a queue holds one chunk, which the player splits to fit. A replay fails only when an
input history is too short: a queued input needs a `perStep` of at least period × rate; a
`Latest` input's history of its queue plus one always suffices for a topic only the player
publishes (replay-flow-control.md §6.7). A run at a high `--rate` is only as faithful as the
host keeps up.

### 11.2 Plain callbacks in a replay

The lockstep runs cycles only: rate cycles (section 11.1) and triggered cycles (section 6.6).
A plain subscription or `Bus::timer` takes no part (#153):

- When it runs: as its sample arrives, with the clock as framework time. A plain timer is
  due against `/clock`, fires once per turn and counts missed periods (section 11). It holds
  for no node, and the player does not wait for it.
- Progress: it reports nothing. A node opens `/clock_progress` when it commits its first
  cycle, so a node with only plain callbacks is neither waited for nor anyone's upstream; its
  replay is not deterministic. Framework timers (the 1 s `~/state` timer of `runNode`) are
  plain timers too.
- Rewind: a node on simulated time that reads a lower `/clock` ends its run with
  `ClockRewound`, whatever its `WaitSet` holds (#130).
- Two modes, one switch. The lockstep is the default. `HYPHA_OPEN_LOOP=1`, set for the
  whole launch, is the open loop: every sim-time node follows `/clock` as a ROS node follows a
  bag, reports no progress, holds no deadline, and warns of a lost replay input instead of
  failing (replay-flow-control.md §4.6). No single node enters or leaves the lockstep. A system that needs a deterministic replay is built from
  cycles; one that cannot be, such as a port of ROS nodes, plays in the open loop.

### 11.3 Design note: one execution model for cycles and plain callbacks (#136)

Closed by the owner's decision of 2026-11-24 (#153): the lockstep covers rate and triggered
cycles, and plain callbacks leave it. A plain subscription has no supervision; an
event-driven node that needs verdicts or a deterministic replay becomes a triggered cycle
(#138).

### 11.4 The deterministic executor

`hypha_replay::executor::Executor` runs nodes in one process on a virtual clock. It is a Rust
API for tests, behind the `testing` feature of `hypha_replay`, which is off by default; it has
no C ABI.

- Time: the process's simulated clock is the one owner of time. The executor enables it, and
  `advance_to` writes it. The host clocks of the nodes read it: steady time and simulated
  time are the same value, and wall time is that value plus a fixed offset. The clock is
  process-wide until #656, so one executor lives in a process. A node has no `/clock` input
  and no replay progress, and a clock driver is refused with `NotAvailable`.
- Lifetime: the executor and each node it made hold a share of one lease. Simulated time
  ends, and a new executor may start, when the executor and every node it made are gone, in
  any order. A node that outlives the executor keeps reading the time it had.
- Turns: the nodes' `WaitSet`s run at the manual pace (section 11). `run_until_idle(sets,
  serve)` makes passes over `sets` in their order. A pass pulls each set until its turn ends
  and gives each item of work to `serve`. A pass is idle when no turn of it did anything, as
  `waitset_run_acted` reports. A turn did something when it handed out an item of work, ran
  a step that has no work for the caller, took a sample from a queue, or handled a graph
  event (an endpoint came or went, which may replay a latched sample). The call returns at
  the first idle pass, or fails with `ResourceLimit` after one million passes. A run that
  ends before its deadline with no failure, such as a requested stop, fails with
  `InvalidState`, and its reason is logged and in `last_error`.
- Time moves only when the caller moves it: `advance_to(t)` sets the simulated time. It
  refuses a time before now with `ClockRewound`, and a time that the clocks cannot read
  (above `i64::MAX` minus the wall offset, or past what the base `Instant` holds) with
  `InvalidArgument`. `advance_to_next(sets)` moves to the earliest next
  deadline of any timer, rate cycle or fallback in `sets` (`waitset_next_wake`).
- Determinism: one thread, a fixed order of sets, no native wait and no real clock read for
  a stamp or a deadline. A callback that reads its own clock, or a thread of the caller,
  is outside it.

