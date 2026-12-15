# hypha documentation

hypha is SIL 0 shared-memory middleware for one host, built on its own transport `hypha_shm` on
Linux and macOS, with ROS 1 message
serialization. A Rust core is exposed through one C ABI (`libhypha_ffi`), used by the C++23 SDK
(`hypha-cxx`) and the CLI tools. Network traffic (ROS 1 XML-RPC and TCPROS, Foxglove) runs in
separate bridge processes ([apps/hypha_ros_bridge/README.md](../apps/hypha_ros_bridge/README.md)).

IEC 61508-3:2010 and IEC 61784-3 are background references; hypha claims compliance with neither.

## Start here

| I want to | Read |
|---|---|
| Build hypha and use it from CMake | [getting-started.md](getting-started.md) |
| Write a node | the decision below, then [cpp-api.md](cpp-api.md) §1 |
| Port a ROS 1 node | [ros1-migration-guide.md](ros1-migration-guide.md) |
| Know when my callback or step runs, and with which data | [execution-model.md](execution-model.md) |
| Decide which inputs are optional, advisory or untimed | [cpp-api.md](cpp-api.md) §5.3 |
| Size a queue or the shared memory of a large message | [cpp-api.md](cpp-api.md) §7, §7.1 |
| Replay a recording, deterministically or not | [replay-flow-control.md](replay-flow-control.md), [tools.md](tools.md) (`hypha play`) |
| See what runs on the bus | [tools.md](tools.md) (`hypha top`, `hypha topic`) |
| Use hypha in a safety function | [safety-manual.md](safety-manual.md) |
| Change the C ABI or the transport | [architecture.md](architecture.md), [interface-specification.md](interface-specification.md), [engineering-traps.md](engineering-traps.md) |
| Fix a failure I do not understand | [engineering-traps.md](engineering-traps.md), [getting-started.md](getting-started.md) ("When something goes wrong") |

Which kind of node to write:

```text
Every node is a hypha::Node (cpp-api.md §1, §5.4). Its step runs:
├─ at a fixed rate ──────────────────────────────────────── rate_hz in [cycle], or setRate()
├─ on each sample of some inputs ────────────────────────── setTrigger(port), once per input
├─ when its own thread asks (a driver, a vendor SDK) ────── addBell(); the thread calls ring() (cpp-api.md §2.5, §2.6)
└─ a second, slower rate inside the step ────────────────── polled by the step (cpp-api.md §5.4)

Are its ports known at compile time, in one class?
├─ yes ──────────────────────────────────────────────────── ports as members of the Node
└─ no: built from a parameter list, or two rates on one state ─ hypha::Cycle (cpp-api.md §5.5)

A test or probe that feeds a node with plain publishers and subscribers ─ hypha::testing::Bus (cpp-api.md §2.8)
```

A node gives each input a verdict, holds its outputs until the step succeeds, and replays
deterministically, except a node that a bell steps, which a playback replaces with its
recorded topics ([execution-model.md](execution-model.md) §6.6).

## 1. Developer guides

| Document | Topic |
|---|---|
| [getting-started.md](getting-started.md) | Build, install, CMake integration, shared-memory cleanup |
| [cpp-api.md](cpp-api.md) | The C++23 SDK by task: `Node`, ports, loans, bells, parameters, TF, services |
| [execution-model.md](execution-model.md) | `WaitSet`, cycles, callbacks, timers, simulated time |
| [ros1-migration-guide.md](ros1-migration-guide.md) | Porting a ROS 1 C++ node |
| [tools.md](tools.md) | The CLI tools (`hypha topic`, `top`, `record`, `play`, `launch`, `intercept`, `clean`, `load`, ...) |
| [replay-flow-control.md](replay-flow-control.md) | Lockstep and open-loop replay on `/clock` |
| [containerized-deployment.md](containerized-deployment.md) | Docker and Compose: `/dev/shm`, UIDs, domains, restarts |
| [features.md](features.md) | The public capabilities, the surface rules, triage |
| [engineering-traps.md](engineering-traps.md) | Known transport, execution and integration pitfalls |
| [rust-style.md](rust-style.md) | Rust house rules and lint policy |
| [cpp-style.md](cpp-style.md) | The coding standard of the C++ SDK and its clang-tidy checks |
| [Doxyfile](Doxyfile) | Optional C++ header docs (`doxygen docs/Doxyfile`, into `target/cpp-doc/`) |
| [../AGENTS.md](../AGENTS.md) | The architecture map and rules for coding agents |

Rust crate docs: `cargo doc --workspace --no-deps --open`.

## 2. Specifications and evidence

| Document | Topic |
|---|---|
| [requirements-specification.md](requirements-specification.md) | The requirements (FSR, NFR) and their class |
| [traceability.md](traceability.md) | Each requirement and the tests that verify it (generated from `traceability.toml`) |
| [architecture.md](architecture.md) | Layers and the C ABI boundary |
| [architecture/shm-transport.md](architecture/shm-transport.md) | The shared-memory transport (`hypha_shm`): layout, invariants, wake-ups, unsafe boundary and ordering evidence |
| [architecture/safety-kernel.md](architecture/safety-kernel.md) | The safety kernel, its line budget, and a keep, change or remove verdict for every crate and C function (draft) |
| [interface-specification.md](interface-specification.md) | The C ABI contract: status codes, ownership, stream limits, the wire frame |
| [communication-integrity.md](communication-integrity.md) | The frame checks, the faults they cover, and the application's part |
| [failure-analysis.md](failure-analysis.md) | Failure modes, kernel services and freedom from interference |
| [safety-manual.md](safety-manual.md) | How to use hypha in a safety function: scope, safety subset, reactions, assumptions of use, evidence |
| [tool-qualification.md](tool-qualification.md) | The build, generation, test and analysis tools, their class (T1 to T3), version and evidence |
| [verification-plan.md](verification-plan.md) | The verification techniques, their pass criteria and the qualification report |
| [safety-plan.md](safety-plan.md) | How the work is managed: lifecycle, roles and independence, modification, configuration, open items |
| [dependency-assessment.md](dependency-assessment.md) | What hypha requires of its dependencies, and what shows it |
| [usage-evidence.md](usage-evidence.md) | How much of hypha the playground's ports use: the census, its limits, and the sizes before and after the pruning |
| [release-policy.md](release-policy.md) | Versions, what a release line freezes, upgrade and rollback, branches |
| [releases/](releases/) | Release notes |

## 3. Operating constraints

Details: [architecture.md](architecture.md), [execution-model.md](execution-model.md),
[interface-specification.md](interface-specification.md),
[containerized-deployment.md](containerized-deployment.md).

| Area | Constraint |
|---|---|
| Host and IPC | One host (shared memory, little-endian). Processes that talk share a UID and GID with read-write access to `/dev/shm` (`/tmp` on macOS). |
| Domains and names | `HYPHA_DOMAIN` separates systems (`[a-z][a-z0-9_]`, up to 32 characters). Node names (`[a-z][a-z0-9_]`, up to 64) are unique per domain; CLI tools share `_hyphacli_<tool>`. |
| Dead nodes | A crashed node keeps its slots until a node of the same name starts and reclaims them, or `hypha clean` wipes the stopped domain. On Linux, a node that adds a port to a stream also frees the slots of every dead node of that stream. Clear shared memory after a capacity change. |
| ABI and wire | `abi.revision` versions `libhypha_ffi`; the C++ SDK refuses another revision at start. Wire frames carry a format version and a CRC-32C. |
| Threads | The library creates no thread and sets no scheduling or affinity. Nothing runs unless the application runs a `WaitSet`; a change of its attachments takes effect at the next work item. |
| Signals and logging | The first node installs the process-wide SIGINT and SIGTERM stop handler and fixes the one `[log]` configuration (each node keeps its own `slow_callback_ms`). Logging is synchronous. |
| Freshness | Missing, stale or invalid inputs reach the step as verdicts, never as invented values. Every enabled cycle input states `silence_ms`, or is tagged `unsupervised`. |
| Queues and loans | A queued input drops its oldest samples beyond its per-step share. A subscriber keeps one received sample past its callback; one slot stays free for the next delivery. A wildcard subscription joins topics created later, when the registry epoch moves. |
| Clocks and counters | Transport ages use host monotonic time; timers and cycles follow `/clock` on simulated time. Every counter is a 64-bit unsigned integer that wraps. |
| Build and tools | The root CMake needs an explicit `CMAKE_BUILD_TYPE`. `hypha launch` needs tmux 3.0 or newer; `./clean-shm.sh` needs `lsof`, unless `--force` removes without a holder check. |
