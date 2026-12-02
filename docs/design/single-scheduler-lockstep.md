# Single-scheduler lockstep

Status: built (#443). This note keeps the reasons, the measurements and the questions that
were decided; the rules as built are in
[replay-flow-control.md](../replay-flow-control.md) §4.2, §4.3, §4.5 and §6.4.

## 1. Why

Before this design each node decided for itself which step may run. It reads the reports
of every other node, finds its upstream nodes through the transport registry, and holds
its deadlines for them. The player only paces. Each kind of edge has its own code path:

| Edge | Code | State today |
|---|---|---|
| Topic between two nodes | `hypha_runtime::upstream_hold`, `waitset/upstream.rs` | Ordered |
| Topic or service between two cycles of one `WaitSet` | `waitset/local_edges.rs` | Ordered, by a second mechanism |
| Topic between two `WaitSet`s of one node | none | Not ordered; a warning |
| Topic from a plain callback or a host-time node | none | Not ordered |
| Loop of triggered cycles only | none | Deadlock until the player's `--timeout` |
| A cycle triggered by its own output | none | Not refused |

Two failures follow from the same root and have no clean fix in this design:

- A cycle runs every deadline of a chunk in one turn. In a chain of nodes that overflows
  the queue of the next node. Measured on 2026-11-29: a rate cycle at 100 Hz feeding a
  triggered cycle, default queues, chunk 100 ms: the reader loses one sample and fails with
  `replay not faithful`. A flow control added on top of the hold made it pass and cost a
  factor of 15 to 30 in replay speed; it was reverted.
- The rules exist four times: in the node, in `hypha play`, in `record_sync.rs` and in
  the test harness of `hypha_node/tests/runtime/lockstep_chain.rs`.

## 2. The design in one paragraph

One scheduler decides the order. The scheduler is the player, or the clock driver of a
simulator. It sends a `/clock` value, waits until every participant has answered, and
sends the same value again while any participant did something in that round. When a
round is quiet, it advances `/clock` to the earliest time at which any participant has
work. A node does the same thing on every `/clock` sample: it runs what is due at that
time, from the samples that were sent before that `/clock` sample, and it answers.

## 3. The node contract

On each `/clock` sample with value `T`, sent at host time `S`, a node on simulated time in
the lockstep does this, once:

1. Drain its inputs into their histories, as today.
2. Run each event of each cycle whose time is at or before `T`: a rate deadline, a
   trigger sample, a fallback. A step takes only samples that were sent before `S`
   (section 5).
3. Publish the outputs of those steps, stamped with their step time.
4. Report on `/clock_progress`.

A node holds no deadline for another node. It keeps no report of another node. It does not
read `/clock_progress`.

### 3.1 The message

`hypha_msgs/ReplayProgress` gets two fields. The frame format, the codec and the C ABI do
not change.

```text
string node               # node name, unique in the domain
uint64 clock_nanos        # the /clock value the report answers
uint64 clock_sent_nanos   # host send time of the /clock sample the report answers
uint64 next_nanos         # earliest time of an event the node knows of and has not run;
                          # 2^64-1 when it knows of none
uint32 sent               # samples the node published since its previous report
```

`clock_nanos` always equals the sample's value: a report is never partial. `next_nanos`
is the lowest of: the next deadline of each rate cycle, the stamp of the oldest pending
trigger sample, and the next fallback time.

## 4. The scheduler

The scheduler keeps the participants as today (`hypha_runtime::clock_barrier`). For one
`/clock` value `T`:

1. Send `/clock = T`. Note the host time before the send as the floor of this round.
2. Wait until every participant has answered a sample sent at or after that floor. A
   participant that does not answer for `--timeout` stops the replay, as today.
3. If any answer has `sent > 0`, go to 1: a sample sent in this round may be due at `T`
   for another node.
4. The round is quiet. `T` is settled.

Then the scheduler picks the next value: the lowest `next_nanos` of the participants,
but not past the end of the data it has published. `hypha play` publishes its data one
chunk ahead, as today, and splits a chunk for the smallest subscriber queue, as today.
When the next value would pass the end of the published chunk, it publishes the next chunk
and sends the current value once more, so that the nodes report `next_nanos` for the new
data.

A loop with no delay shows as rounds at one value that never go quiet. After 1000 rounds
at one value the scheduler stops with an error that names the nodes that sent in the last
round. Today that case is a timeout.

## 5. What a step sees

A step at time `t` in the round of the `/clock` sample sent at `S` takes a sample when
both hold:

- its framework stamp passes the cut of the step, as today: `stamp < t` for a rate cycle,
  `stamp <= t` for a triggered cycle;
- its transport send time is before `S`.

The input history already stores the transport send time of each sample
(`CycleInputSource::drain`, `push_from`). The second condition is a consistent cut: every
sample of an earlier round was sent before `S`, because a node publishes before it reports
and the scheduler sends the next sample after all reports. Every sample of this round is
sent after `S`. So what a step reads does not depend on which node ran first, on the
host, or on the load.

The rule is the same for every edge: between nodes, between `WaitSet`s of one node,
between cycles of one `WaitSet`, and for a cycle that reads its own output. A sample sent
by a plain callback or a host-time node follows the same cut; when it was sent is still
the host's choice, so such a publisher stays outside the determinism claim, as today.

One host clock is assumed, as today: replay across hosts is not a goal.

## 6. What changes for an application

- A triggered step at `t` no longer waits for every upstream node to finish `t`. It reads
  what earlier rounds sent. Take three cycles at one instant: A triggers C and E, and E
  also feeds C. Today C's step at `t` waits for E and reads E's sample stamped `t`. In
  this design C's step runs in the round after A's, beside E's, and does not read E's
  sample stamped `t`. If E's output is a trigger of C, C steps again in the next round,
  at `t`. If it is a plain input, a later step of C reads it. The result is deterministic,
  and differs from today's for this shape. Section 9 lists it as an open question.
- Two samples that one step sends reach a reader in the same round, so a trigger and its
  partner stay together (#231).
- Two trigger samples stamped `t` from two upstream nodes of one round run in one round,
  in merge order (stamp, then port), as today.
- Simulated time advances event by event, not chunk by chunk. A plain callback still runs
  as its sample arrives, and sees the player's data up to one chunk ahead of the clock.

## 7. What is removed

- `hypha_runtime::upstream_hold` and `upstream_reports`, and the hold part of
  `trigger_schedule` (`TriggerClock::Sim { limit }`, `OutOfOrder`).
- `hypha_node`: `waitset/upstream.rs`, `waitset/local_edges.rs`, the progress input of a
  node (`Lockstep::reports`, `Lockstep::upstream`), the epoch of a rejoin, partial
  reports for a hold, the stall notice, the own-publisher warning. The slices of a long
  turn stay (section 9, item 7).
- `hypha play`: the resend for a missed sample stays; the wait for a partial report goes.
- `record_sync.rs`: the recorder becomes a participant with the same contract. It has no
  cycle, so it reports `next_nanos` none and `sent` 0, after draining what it follows.
- The limits of replay-flow-control.md 6.7 on queue sizes between cycle nodes: a round
  sends the outputs of one instant.

The open loop is not touched.

## 8. Cost

Measured on 2026-11-29, in a 4-core cloud container, release player, three C++ nodes in a
chain (rate 100 Hz, triggered, triggered), `--rate max`, today's lockstep:

| Chunk | Barriers per second of data | Wall time per second of data | Rate |
|---|---|---|---|
| 1 ms | 992 | 0.106 s | 9.4x |
| 10 ms | 101 | 0.044 s | 22.8x |
| 100 ms | 11 | fails: queue overflow | - |

One barrier of three nodes costs about 0.1 ms when no step runs (the 1 ms row). In this
design the same chain needs four rounds per 10 ms of data: one each for the head, the
middle and the tail, and one quiet round. That is an estimate of 0.4 to 0.8 ms per 10 ms,
or 12x to 25x real time, against today's 22.8x at a chunk of 10 ms. Today's design can go
faster with a larger chunk, where it does not overflow; this design cannot, because its
cost follows the number of event times and the depth of the chain, not the chunk. A
trigger topic at 1 kHz gives about 1x to 2.5x. These were estimates from one measurement
of round cost.

Stage 2, measured the same way, with the scheduler in the player and the nodes still holding as
before:

| Chunk | Settled values per second of data | Wall time per second of data | Rate |
|---|---|---|---|
| 1 ms | 1983 | 0.161 s | 6.1x |
| 10 ms | 201 | 0.062 s | 16.2x |
| 100 ms | 111 | 0.060 s | 16.7x |

The chain at a chunk of 100 ms no longer fails, and the rate no longer depends on the chunk above
the period of the nodes.

As built, with the node-side holds removed (stages 3 to 5):

| Chunk | Settled values per second of data | Wall time per second of data | Rate |
|---|---|---|---|
| 1 ms | 1983 | 0.111 s | 8.9x |
| 10 ms | 201 | 0.022 s | 44.7x |
| 100 ms | 111 | 0.021 s | 48.4x |

The nodes of a round run side by side and wait for no report of each other, so the chain is about
twice as fast as before the design at a chunk of 10 ms, where the estimate above expected it to be
slower. A trigger topic at 1 kHz and a system of more than three nodes were not measured.

## 9. What was decided

1. The same-instant shape of section 6 follows the new rule: a sample that a round sends is read
   from the next round on. The owner accepted it. execution-model/cycles.md §6.6 states it.
2. Services needed no rule of their own. A request and a response are cut strictly before a
   step's time, so they were sent at an earlier value, which is settled. A cycle still asks which
   of its service peers take part in the replay: the publishers of `/clock_progress`.
3. The clock driver settles its values by the same rules and announces the events of its
   participants between two of its own steps. Its C ABI did not change.
4. The quiet round stays: a round that sent only to topics no cycle reads costs one more round.
5. Rewind is unchanged. The epoch went, because a node keeps no report of another.
6. The visibility rule is applied where an input is drained, not in the capture: a frame sent at
   or after the round's `/clock` sample waits beside the history until a later round. The capture
   and its loss accounting are untouched.
7. A turn that no scheduler steps event by event, a forward jump of `/clock`, is not ordered:
   each cycle runs its periods in one turn. The slices of such a turn stay.

## 10. Stages, as they were built

1. The message and the node's reports.
2. The scheduler in `clock_barrier` and in `hypha play`; the recorder on the same contract.
3. The visibility rule at the drain.
4. The node-side holds removed: `upstream_hold`, `upstream_reports`, `waitset/upstream.rs`,
   `waitset/local_edges.rs`, the node's progress input, partial reports for a hold, the epoch.
5. The clock driver on the same rounds.

## 11. Tests that prove it

- The chain of three nodes over two topics at chunks of 50 and 200 ms: the same lines
  (`a_topic_chain_across_three_nodes_repeats_exactly`).
- Two rate stages that tie at every deadline and a cycle triggered by both, in either turn order
  and at three chunks: the same output, in port order (`lockstep_triggers.rs`).
- A loop of two triggered cycles: the player stops at the round bound and names them
  (`play_lockstep_waits.rs`); the driver's schedule does the same (`clock_barrier/tests.rs`).
- Two cycles of one `WaitSet` joined by a topic or a service: the same lines at two chunks
  (`service_lockstep.rs`).
- A driver, a participant that echoes it and a stage triggered by both: the same steps in either
  turn order (`hypha_node/tests/runtime/clock_driver.rs`).

Not tested: a topic between two `WaitSet`s of one node, a cycle triggered by its own output, and
chains longer than three nodes.
