# Usage evidence: the playground oracle

This document answers one question: how much of hypha does real application code use?
It states what was measured, when, and what the numbers do not show.

The keep, change or remove verdict for every crate and C function is in [architecture/safety-kernel.md](architecture/safety-kernel.md), which succeeds the census here (#646).

## 1. The oracle

The oracle is the repository `sdig-vit-petrik/Hypha-playground`.
It holds ports of real robotics nodes to hypha, and systems built from them.
It is a separate repository, so no hypha test or example counts as a user.

| What | Count |
|---|---|
| Port directories | 47 |
| Systems | 3 (`nav2d`, `arm6dof`, `autoware`) |
| Units that define a node | 39: 34 `CycleNode`, 5 `ApplicationNode` (all drivers); both are `hypha::Node` since #930 |
| Tests | 412 |

Among the ports are the ROS navigation stack, Autoware perception and localization nodes, robot_localization, MRS UAV controllers and trackers, and sensor drivers.

An item of hypha has a user when one of these names it:

1. a port, a system or a test of the playground,
2. a CLI tool or the ROS bridge under `apps/`,
3. a requirement in [requirements-specification.md](requirements-specification.md).

## 2. What was measured

The census of issue #350 measured hypha `f2fd3af` (`abi.revision` 25) on 2026-12-02.
The playground was pinned to the same commit.
It used three proofs.

| Proof | Method |
|---|---|
| Static | Every declared name of the 105 SDK headers was counted in the playground sources and tests. |
| Link time | `nm -u` on the 177 playground binaries that link `libhypha_ffi`. |
| Execution time | `libhypha_ffi` built with `-C instrument-coverage` ran all 412 playground tests and two live systems, `nav2d` and `arm6dof`, for 59,099 cycle steps. |

## 3. Results at `f2fd3af`

### 3.1 The C ABI

| Class | C functions | Share of 118 |
|---|---|---|
| Executed by a playground test or live system | 93 | 79 % |
| Linked by a playground binary, never executed | 7 | 6 % |
| Linked by no playground binary | 18 | 15 % |

### 3.2 The Rust code of the library

The table gives the lines that the 412 playground tests executed, through the C ABI alone.

| Crate | Lines executed |
|---|---|
| `hypha_ffi` | 79 % |
| `hypha_core` | 72 % |
| `hypha_node` | 70 % |
| `hypha_time` | 66 % |
| `hypha_cycle` | 65 % |
| `hypha_wire` | 65 % |
| The transport crate of that commit (since replaced by `hypha_shm`) | 60 % |
| `hypha_runtime` | 53 % |
| `hypha_log` | 50 % |

Counted by function, over the tests and both live systems:
4,608 of 22,635 instrumented lines are in a function that never ran.
So 80 % of the lines are in a function that application code ran at least once.

The live systems add the whole lockstep path, which no playground test runs:
`hypha_replay/src/`, with its rules in `hypha_replay::rules`.

### 3.3 What a zero means

A line with no execution is not unused code. The measurement has these limits.

- A fault path has no execution by nature. A node that decodes every sample never runs the rejection path.
- The tools link `hypha_node` through `hypha_sdk`, not through the C library. They were not measured. This affects the transport crate, `hypha_runtime` and `hypha_log` most: discovery, listing, schema lookup and file logging serve the tools.
- The host was macOS. Two driver nodes and `map_server` do not build there.
- The Autoware system was not run under coverage. Paths for samples of 64 KiB and more show zero.

Each item that was removed later was read at its call sites first. No item was removed on a zero alone.

## 4. What the pruning removed

Issues #351 to #353 and #527 acted on the census. The work merged as #532, at `9bcb622`.
[releases/0.4.0.md](releases/0.4.0.md) names every removed symbol.

| Measure | Before (`f2fd3af`) | After (`9bcb622`) |
|---|---|---|
| C ABI functions | 118 | 103 |
| Rust code lines in `libhypha_ffi` | 29,754 | 28,278 |
| C++ code lines every node compiles (core SDK) | 12,249 | 10,031 |
| C++ code lines of the companions (opt-in) | 2,107 | 3,017 |
| C++ code lines of `hypha/testing/` | 1,377 | 1,436 |
| Test lines of `hypha_ffi` per source line | 5.54 | 2.21 |

A code line is a line that is neither blank nor a comment. Tests, generated code, vendored headers and third-party crates are not counted.
The companions grew because `Handover`, `worker.h`, `camera_info.h`, `Sequence` and `Task` moved there from the core.

The library lost 1,476 code lines, 5 % of its own source.
That is the measure of how much unused code the library held: little.
The larger removals were tests, examples and C++ surface.

A second census read the code at the pruned state against the playground sources.
Of the 103 C functions, two have no caller that a playground source reaches: `hypha_client_status` and `hypha_cycle_unread_results`.
Both are a few lines, and each had a reader in the SDK. Both went with services (#552).

At `abi.revision` 42 `libhypha_ffi` exports 106 functions (`crates/hypha_ffi/exported-symbols.txt`).

## 5. What is kept without a playground user

Use by the oracle is evidence, not the only rule. These stay with no port that uses them:

- the shipped ROS message definitions, which are the base set a port expects to find,
- the logging macros and the `[log]` keys,
- the fault paths of §3.3,
- what a requirement names, such as the subscriber counters (FSR-05),
- the CLI tools and what they call through `hypha_sdk`.

An item is removed when it has no user and it costs something: work at run time, state, C ABI surface, or a second copy of a rule.

## 6. What was not measured

- The coverage figures of §3 were not measured again after the pruning. The pruning removed code that never ran, so the shares are likely higher now. That is not shown.
- The full playground was not built against `9bcb622`. Nine projects were built on Linux against the pruned SDK and passed their 47 tests: `amcl`, `hello_cycle`, `imu_filter_madgwick`, `move_base`, `nav2d_sim`, `nmea_comms`, `safety_watchdog`, `twist_mux` and the `nav2d` system. The others need system libraries that host lacked.
- Coverage of the C++ SDK headers was not measured. The static count of §2 is the only evidence for them.

## 7. How to repeat the measurement

1. Build `libhypha_ffi` with `RUSTFLAGS="-C instrument-coverage"`.
2. Load it in place of the installed library of the playground.
3. Run every ctest of the playground with `LLVM_PROFILE_FILE=<dir>/oracle-%p-%m.profraw`. Run the live systems in a private `t_` bus domain.
4. Merge with `llvm-profdata merge` and export per-function counts with `llvm-cov`.
5. Count the lines with the rule of §4, over the normal dependencies of `hypha_ffi` that `cargo metadata` lists.

Repeat it before a release line, and after a change of the playground's pinned commit.
