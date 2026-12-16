# Execution model: notifications and callbacks

Part of [Execution model](../execution-model.md).

## 7. Notifications: every publisher notifies, the reader decides

Shared memory wakes nobody, so every publisher also signals its topic's event service after
each send. How the topic is read decides whether that wakes anything:

| Reader | Wakes on a sample? |
|---|---|
| Callback subscription (Rust `WaitSet::attach_subscription`; C++ `testing::Bus::subscribe` and `testing::subscribeRawOfType`, in tests) | Yes: the `WaitSet` opens a listener. |
| A triggered cycle's triggers | Yes: the `WaitSet` listens on each trigger topic. |
| A rate cycle's inputs | No: drained at the tick, with no listener. |
| A wildcard pattern | No event service spans a pattern; it is polled (section 8). |

A publisher with no listening reader signals nobody; each topic costs one small event
service. A wake never disturbs a rate cycle's schedule.

### 7.1 How a notification reaches your callback

The `WaitSet` opens one listener per callback subscription at attach, attaches it once at
run entry, and never rebuilds it during the run. A subscriber read on a schedule owns no
listener. When a listener fires, the run marks the subscription ready, consumes the pending
notifications (so an unread event cannot spin the loop) and takes a bounded batch. A
notification is a wake hint, not a count: the queue is authoritative. Nothing polls, so a
sample whose notification was lost waits for the next one; the failure is logged. There is no relay thread: the thread in `run()` waits on
the listener.

## 8. Wildcard subscriptions

A wildcard pattern has no single event service, so its callback subscription is polled
every 1 ms: about 1000 wakes a second and up to 1 ms latency. A literal topic does not wake
an idle run, so nodes that must stay idle subscribe to literal topics. A node of rate cycles
wakes only at its rates and timers; with nothing due, a wait lasts at most 1 s.

The poll also joins topics created after the subscription: when the registry epoch has
moved since the last poll, it matches the pattern again (`docs/engineering-traps.md`). A poll
whose epoch stood still reads one word and matches nothing.

## 9. Waiting

The C++ SDK has no blocking read. The `WaitSet` is the wait.

## 10. Callback rules

These rules are for plain callbacks: the Rust SDK, the C ABI and C++ `testing::Bus`. A C++ node has
a step, not a callback, and no thread of its own calls hypha except the step thread: a driver's
thread rings a bell ([cpp-api.md](../cpp-api.md) §2.5).

### 10.1 Which thread runs it

The thread in `run()` or `runFor()` (C++: `Bus::run()`, `Bus::runFor()`; `runNode` for a step). Callbacks of one `WaitSet` never run at the same time.
Two `WaitSet`s on two threads do, so state they share needs your own locking.

### 10.2 What a callback may do

It may publish, read a subscriber that no `WaitSet` drives, read the schema caches, attach
and detach, and ask for a stop. It may **not**:

- Attach or detach from another thread: a call that names the `WaitSet` from another thread
  during a run is refused with `InvalidState`. A registration attached by a callback joins
  at the next work item. A registration it detaches is never dispatched again, and its
  context is released at once; an item of it that is already out stays valid until it is
  done.
- Block on a reply. A service call is `call(request, onResult)`, answered at a later
  turn; a blocking call is refused (section 5.1).

Detach a registration before you destroy the object its context points to. The endpoint
stays alive until the detach, but the context is only borrowed: a callback on a freed
context is a use-after-free. After a detach from a callback, keep the context valid until
its `release` runs.

### 10.2.1 What a callback returns

| Action | Effect |
|---|---|
| continue | Keep running (the default). |
| continue, with a nonzero status | Keep running; node health counts the failure. |
| stop | End the run; a normal stop. |
| fail | End the run with the callback's status. |

### 10.3 How long the data lives

| Callback | Receives | May you keep it? |
|---|---|---|
| Typed (`testing::Subscriber<T>`) | a decoded message in a shared pointer | Yes: an owned copy. |
| View (`testing::Subscriber<View<M>>`) | a `ViewPtr<M>` over the received bytes, valid inside the callback | Yes: a copy held at the return owns a copy of the bytes, made once and logged (cpp-api.md §5.0). |
| Raw (`testing::subscribeRawOfType`) | `RawSample.bytes`, a span over shared memory | No: copy the bytes during the call. |

A raw span lives only for the call, unlike a ROS 1 `ConstPtr`.

### 10.4 Exceptions

An exception from a subscription or timer callback does not propagate. The C++ SDK catches
it at the C ABI and returns continue with the status `Panic`: the run goes on. It logs the first failure of each callback, then at most one line every 10 s.
A cycle's own count is `Cycle::health()`; a subscription or timer callback has none. Handle your own
errors; do not rely on an exception reaching `main`.

### 10.5 A frame that does not parse

A sample that is not a hypha frame is still delivered, with `payload` null and only the
topic set, so a node that counts foreign traffic sees it.
