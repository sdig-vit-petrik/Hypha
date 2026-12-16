# Execution model: delivery styles and troubleshooting

Part of [Execution model](../execution-model.md).

## 12. One subscriber, one delivery style

The type you create decides the style.

| Style | Type | How you get data |
|---|---|---|
| Callback | `testing::Subscriber<M>` with a callback (tests; Rust: `WaitSet::attach_subscription`) | The run calls you once per sample. |
| Latest value | `Latest<M>` port of a cycle | The step reads the newest usable value. A callback that wants the newest value stores it. |

A `testing::Subscriber<M>` attaches to the bus's `WaitSet` when created. Below the C++ SDK the first
claim decides: an owning receive (Rust SDK only; the C ABI has none) or a `WaitSet`
attachment. Every other style then returns `InvalidOperation` and takes no sample, and so
does a wait by hand on a subscriber a `WaitSet` drives. One `WaitSet` drives a subscriber at a
time: a second attach returns `InvalidState` until the first is detached or its `WaitSet`
destroyed.

## 13. What will surprise you

- Nothing runs until a `WaitSet` runs, including latched delivery to a late subscriber.
- A subscription, timer or cycle created from a callback joins at the next work item, not in
  the one that created it.
- A wildcard subscription wakes about 1000 times a second (section 8).
- A publisher or output writes `header.seq` and nothing else. hypha neither writes nor checks
  `header.stamp`; the convention is framework time on simulated time, Unix wall time otherwise
  ([cpp-api.md](../cpp-api.md) §3).
- A raw callback's bytes (`testing::RawSubscriber`) are gone when the callback returns.
- A timer that fell behind does not burst. A cycle on simulated time runs each expired
  deadline (section 11.1); a plain timer does not (section 11.2).
- A loop of triggered cycles alone fails with `Timeout` on simulated time. Put a rate cycle in
  the loop (section 6.6).
- A callback that throws does not reach `main`: the run counts `Panic` and goes on
  (logged; a cycle's count is `Cycle::health()`).
- `Bus::run()` returns a result; ignoring it is a compiler diagnostic.
- `subscriberCount()` shows a connected subscriber, not a delivered sample.

## 14. When a callback never runs

Check in order:

1. Is a `WaitSet` running? Callbacks run only inside `run()` or `runFor()`, which a test's `Bus` calls and `runNode` calls for a node.
2. Is the callback attached on the thread that runs the `WaitSet`? A call from another
   thread during a run is refused with `InvalidState`.
3. Is the subscriber alive? When the `testing::Subscriber` goes out of scope, so does its
   registration.
4. Do the topic names match? There is no master. A subscriber with no publisher logs one
   warning after 5 s, naming the topic and domain, or, if the topic has publishers of other
   schemas, its own type and MD5 and the published ones. It warns again when the published
   schemas change, and 5 s after its publisher left.
5. Callback or cycle input? A cycle input is read at the tick, never on arrival (section 7).
6. Same message type on both sides? A topic has one stream per type and MD5; a subscriber
   of another MD5 receives nothing. The warning of item 4 names both.
7. Did the run fail? Check `RunResult::reason()` and `status()`. A setup failure runs no
   callback and names the attachment that refused.
8. Do you read a `WaitSet`-driven subscriber by hand? Read it in its callback. At the C ABI
   a receive or wait on an attached subscriber returns `InvalidOperation` (section 12).

`hypha topic list`, `hypha topic echo <topic>` and `hypha topic hz <topic>` show what is on the
bus; compare `hz` (the publish rate) with how often your callback runs.

### 14.1 Worked examples

| Example | What it shows |
|---|---|
| [`scan_cycle`](../../examples/scan_cycle/README.md) | One `Node` with a required and an optional input: the ordinary shape. |

A slow callback gets no extra thread: the framework counts it and reports it in the run
result. Move the work to a thread you own, behind a queue with a bound you chose, and keep the
discards visible.

## 15. Related documents

| Document | What it adds |
|---|---|
| [cpp-api.md](../cpp-api.md) | The C++ SDK task guide, endpoints and queues. The reference is the header comments. |
| [interface-specification.md](../interface-specification.md) | The C ABI contract, return codes and threading rules. |
| [tools.md](../tools.md) | `hypha topic` and the other CLI tools. |
