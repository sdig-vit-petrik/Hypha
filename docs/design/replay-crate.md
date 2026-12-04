# Replay crate and vehicle build

Status: proposed (#579). Needs the owner's yes: it adds a crate, `hypha_replay`, and two
cargo features on `hypha_ffi`. It adds no C symbol and changes no header.

## 1. Why

`libhypha_ffi` holds three things that no deployed robot runs. They are simulated time
with the replay lockstep, the `/clock` driver for simulators, and the headless step
harness. Each piece still has to be read, argued and tested in any assessment of the
shipped library. Measured on f59dc0b8 (production lines, no comments, tests or blanks):

| Code | Where today | Lines |
|---|---|---|
| `/clock` input, progress reports, rewind restart, replay steps, clock driver | `hypha_node`: `waitset/{sim_clock,replay,clock_driver}.rs`, `node_progress.rs`, `replay_restart.rs`, `subscriber/framework.rs` | 690 |
| Lockstep rules: barrier, driver schedule, progress, step windows, rewind marker | `hypha_cycle`: `clock_barrier*`, `replay_progress`, `replay_steps`, `process_restart` | 925 |
| Headless step harness | `hypha_node/src/cycle/step_cycle.rs`, `hypha_cycle/src/runtime/headless.rs` | 491 |
| Its C wrappers | `hypha_ffi/src/step_cycle.rs` | ~300 |

The goal is two builds from one source tree. The default build keeps everything, and
every test, tool and `hypha play` session uses it. The vehicle build
(`--no-default-features`) has none of the code above in its crate graph. So the compiler
proves that nothing in the live runtime reaches it.

A plain `#[cfg(feature = "replay")]` on each of the about 19 call sites would do the same.
It would scatter the replay rules through the WaitSet, the cycle tick and the input drain.
This design puts them behind two traits that `hypha_node` owns. Then `hypha_node` never
names the replay code at all.

## 2. The abstraction: the node's timeline

Framework time comes from a *timeline*. Every replay call site in `hypha_node` asks one of
six questions:

1. Where does this node's time come from: the host clocks, or its own `/clock`?
2. What must happen before a WaitSet turn? (Read `/clock`, refuse a rewind.)
3. What must happen after a turn? (Drain replay inputs, offer progress.)
4. Which samples may a step see? (Only those sent before this round's `/clock`.)
5. What do lost samples do to a step? (Fail in the lockstep, warn in open loop.)
6. When is a timer cycle due, and with which step calls? (Host deadline, `/clock` grid,
   or a driver that publishes `/clock` itself.)

Questions 1 to 5 belong to the node. Question 6 belongs to each timer cycle. So there
are two traits, both in a new module `hypha_node::timeline`, both object safe.

```rust
/// Where a node's framework time comes from, and how the node takes part in a replay.
pub trait Timeline: Send + Sync {
    fn mode(&self) -> TimeMode;                              // Host | Lockstep | OpenLoop
    fn attach(&self, set: &HyphaWaitSet) -> Result<(), Error>;  // wake on /clock
    fn begin_turn(&self, turn: &mut Turn<'_>) -> Result<(), Error>; // read /clock
    fn end_turn(&self, turn: &mut Turn<'_>, now: Time);      // drain, offer progress
    fn leave(&self, waitset: WaitSetKey);                    // WaitSet dropped or stopped
    fn commit(&self, node: &HyphaNode) -> Result<(), Error>; // before a node's first cycle
    fn visible_before(&self) -> u64;                         // round bound, 0 = none
}

/// When one timer cycle steps. The dispatcher observes every clock of a turn first,
/// then runs the due ones in registration order, as today.
pub trait CycleClock: Send {
    fn wake(&self) -> Trigger;                               // the native wake it needs
    fn observe(&mut self, now: Time) -> Result<bool, Error>; // due this turn?
    fn run(&mut self, steps: &mut dyn StepRunner) -> Progression;
    fn host_deadline(&self) -> Option<i64>;                  // for the wait
    fn next_event(&self) -> Option<i64>;                     // for the progress report
    fn pending(&self) -> bool;                               // a sliced turn goes on at once
}
```

`Turn` and `StepRunner` are small structs that `hypha_node` owns. They show a timeline or
a clock only what it needs: draining a framework input in one batch, the WaitSet's next
event, draining a cycle's inputs, running one step with a `StepCall`, and detach checks.
No internal type of the WaitSet or the cycle becomes public.

The node gets its timeline and its timer clocks from a *source*. Each process has one
source, passed to `node_create`:

```rust
pub trait TimelineSource: Sync {
    fn open(&self, setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error>;
    fn cycle_clock(&self, cycle: CycleId, period: Duration, sim: bool)
        -> Result<Box<dyn CycleClock>, Error>;
    fn driver_clock(&self, set: &HyphaWaitSet, cycle: &Cycle, setup: &DriverSetup)
        -> Result<Box<dyn CycleClock>, Error>;
}
```

| Implementation | Crate | Behaviour |
|---|---|---|
| `HostTime` (`Timeline`) | `hypha_node` | Zero-sized. Mode `Host`; each hook does nothing. |
| `HostRate` (`CycleClock`) | `hypha_node` | Today's `rate_due` and `invoke_rate`. |
| `HostOnly` (`TimelineSource`) | `hypha_node` | Host timeline and host rate clocks. Refuses `HYPHA_USE_SIM_TIME=1`, a cycle on simulated time and a clock driver with `NotAvailable`, and says why. |
| `SimTimeline` | `hypha_replay` | Today's `SimSession`, `NodeProgress`, `drain_sim_clock`, `publish_progress`, `rejoin`. |
| `GridClock` | `hypha_replay` | Today's `grid_due` and `run_replay` with slicing. |
| `DriverClock` | `hypha_replay` | Today's `DriverCycle` and `driver_turn`. |
| `Replay` (`TimelineSource`) | `hypha_replay` | Sim timeline when the environment asks for one; grid clocks on simulated time; `HostRate` otherwise. |

The WaitSet's `Target::{RateCycle, ReplayCycle, Driver, SimClock}` become one
`Target::Cycle { cycle, clock: Box<dyn CycleClock> }` and one `Target::FrameworkWake`.
The `Due::{Rate, Replay, Driver}` arms become `Due::Cycle`. The four predicates on
`HyphaNode` (`on_sim_time`, `uses_sim_time`, `open_loop`, `in_lockstep`) become
`node.timeline.mode()`, plus `hypha_time::is_sim_time()` for a process clock set through
the C ABI. The `sim`, `progress`, `visible_before` and `drives_clock` fields leave
`HyphaNode`. `sent_samples` stays: it is one atomic add per send, and `~/state` can show
it too.

The dynamic calls stay off the sample path. They run once per WaitSet turn, per due
cycle and per input drain. Publish and receive call no trait.

## 3. Crates

```text
hypha_ffi ──► hypha_replay ──► hypha_node ──► hypha_cycle, hypha_iceoryx2, ...
    │                              ▲
    └──────────────────────────────┘
hypha_sdk ──► hypha_replay, hypha_node        (tools need the player's rules)
```

- `hypha_node` defines the traits and the host side. `check-deps.sh` forbids it to depend
  on `hypha_replay`, so the inversion cannot erode.
- `hypha_replay` depends on `hypha_node`, `hypha_core`, `hypha_cycle`, `hypha_msgs`,
  `hypha_time` and `hypha_wire`. It does not depend on `hypha_iceoryx2`: it reaches the
  bus only through `hypha_node`'s framework endpoints. Milestone 17 then has nothing to
  port in it.
- `hypha_replay::rules` takes the pure lockstep rules out of `hypha_cycle`:
  `clock_barrier`, `replay_progress`, `replay_steps` and `process_restart`. Their unit
  tests move with them. `hypha play` and `hypha record` keep using them through
  `hypha_sdk`.
- `hypha_ffi` passes `&hypha_replay::Replay` under the `replay` feature, and
  `&hypha_node::timeline::HostOnly` without it. That is the only `cfg` on replay
  outside the stubs.

## 4. What stays in the core, and why

| Item | Reason |
|---|---|
| Cut capture (`CaptureClock::Replay`, `StepCall::Replay`) | A triggered step under simulated time and the step harness cut too. It is a rule of the capture, not of the replay. |
| `hypha_time`'s process sim clock | It sits below `hypha_node`, and C++ `now()` reads it. In the vehicle build nothing can turn it on. |
| `replay_fidelity` and the per-input loss ledger | They count history evictions inside the capture. They can move later behind a seventh `Timeline` hook (`judge_losses`). Step 1 keeps them, to keep the PRs bounded. |
| Step harness | It runs the real cycle internals (`image`, `registration`, `tick`). A separate crate would force those `pub(crate)` items to become `pub`. It stays as one `#[cfg(feature = "testing")] mod step_cycle;` in `hypha_node` and one in `hypha_cycle`. |
| `clean.rs` | It uses `hypha_iceoryx2`, which only `hypha_node` may use. The linker already drops it from the library. |

## 5. Build profiles

```toml
# crates/hypha_ffi/Cargo.toml
[features]
default = ["replay", "testing"]
replay  = ["dep:hypha_replay"]
testing = ["hypha_node/testing", "hypha_cycle/testing"]
```

- The header is generated from the default build, and it stays the same. A feature that
  is off leaves each of its C functions in place as a stub that returns
  `HYPHA_STATUS_NOT_AVAILABLE` (11). The stubs live in one file per feature:
  `hypha_ffi/src/off/{replay,testing}.rs`. So `abi.revision` does not change, and a C++
  application links against both builds.
- The stubbed functions are `hypha_clock_{enable,disable,set,advance}_sim_time`,
  `hypha_cycle_set_clock_driver`, `hypha_cycle_expect_participant` and the ten
  `hypha_step_cycle_*`. `hypha_clock_now_nanos`, `hypha_clock_steady_now_nanos` and
  `hypha_clock_is_sim_time` stay live.
- In a vehicle build, `HYPHA_USE_SIM_TIME=1` makes `node_create` fail with
  `NotAvailable`. The log line says that this library has no simulated time.
- `scripts/check-vehicle.sh` runs `cargo build -p hypha_ffi --no-default-features`. It
  fails if the library exports a symbol it should not have: a `hypha_replay` or
  `step_cycle` item, or a `hypha_step_cycle_*` function that is not a stub. It then links
  one C++ example against that library. `check.sh` and `scripts/affected.py` run it.
- Today the C++ port headers call `hypha_step_cycle_bind_*` from `bindHeadless` without
  a guard. So an application that uses ports probably fails to link against today's
  `--no-default-features` build. The stubs fix that. `docs/features.md:109` already
  promises such a build; this design makes the promise true and checks it.

## 6. Decision for the owner

A vehicle library cannot take part in `hypha play`, in lockstep or open loop. Replay runs
the default build of the same sources: on a developer machine, in CI, or in the vehicle
image for a debug session. Lockstep stays the default mode of `hypha play`. Nothing
changes for any build that has the `replay` feature.

## 7. Pull requests

Each one is a separate PR on its own branch, in this order. The line counts are net
production lines. A move counts as zero.

| # | Change | Net | New structure |
|---|---|---|---|
| 1 | `timeline` module: `Timeline`, `TimelineSource`, `HostTime`, `HostOnly`, and `SimTimeline` still inside `hypha_node`. The four predicates and the replay fields of `HyphaNode` go behind it. No change in behaviour. | +120 | module |
| 2 | `CycleClock`: merge `RateCycle`, `ReplayCycle` and `Driver` into `Target::Cycle`, with `HostRate`, `GridClock` and `DriverClock`. No change in behaviour. | −40 | none |
| 3 | Create `hypha_replay`. Move `SimTimeline`, `GridClock`, `DriverClock` and the framework endpoints, and move the lockstep rules out of `hypha_cycle`. Wire the source through `hypha_ffi` and `hypha_sdk`. Add the dependency rules to `check-deps.sh`. | ~0 (move) | crate |
| 4 | Features `replay` and `testing`, the stub files, `check-vehicle.sh`, and the `HostOnly` refusal. | +90 | 2 features |
| 5 | Docs: the owner map in `AGENTS.md`, `architecture.md` §2, `features.md` rows, the profiles in `interface-specification`. Delete this note. | docs | none |

Each of PRs 1 and 2 is proven by the existing lockstep, open-loop, rewind and driver
tests (`hypha_node/tests`, `hypha_sdk/tests/{replay_open_loop,sim_clock_rewind}.rs`,
`apps/hypha_tools/tests/play_*`, the C++ cycle tests). They must pass unchanged. PR 4 adds
the vehicle check, and a test that `node_create` refuses sim time with `HostOnly`.

The vehicle library loses about 2,400 production lines: 690 + 925 + 491 + ~300, minus
the ~120 lines of the traits and the host side.

## 8. Order against milestone 17

Do PRs 1–3 before #575. After PR 3 the replay code reaches the bus only through
`hypha_node`'s endpoints. #575 then swaps the transport under a smaller `hypha_node`, and
the replay crate needs no change. #572–#574 build `hypha_shm` in its own crate and do
not touch `hypha_node`, so they can run in parallel.

## 9. Risks

- Turn order: the dispatcher must keep its two phases. Each `CycleClock::observe`
  runs at one `now` before any `run`. The `/clock` snapshot is taken before
  `scheduling_now()`. PR 2 keeps the existing `Due` vector and changes only its items.
- Process sim time: about 30 C++ tests turn on simulated time through
  `hypha_clock_enable_sim_time`, with no `/clock`. They need `Replay::cycle_clock` to
  give a grid clock whenever `hypha_time::is_sim_time()` holds at attach, as
  `registrations.rs:297` does today. They run in the default build only.
- Dynamic calls in the turn: about four indirect calls per turn per cycle. That is
  small next to a transport receive. The cycle benchmark of `hypha_ffi` measures it
  before and after PR 2.
