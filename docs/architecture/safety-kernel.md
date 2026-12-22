# The safety kernel

The part of hypha that a future claim of SIL 1 would rest on, its size budget, and the tier of
every crate. The owner approved this boundary on 2026-12-12 (#646). hypha makes no such claim
today ([safety-manual.md](../safety-manual.md) §1).

Readers: an engineer who decides where new code belongs, and an assessor.

## 1. Tiers

| Tier | Rule |
|---|---|
| Kernel | Kept only if a safety requirement needs it. It has a line budget |
| SDK | One way to do each thing. A second way is merged or deleted |
| Tool | Kept if an operator or a verification activity uses it. It carries no claim |

Code that fits no tier is deleted, or moved to the repository Hypha-playground.

## 2. What the kernel holds

| Part | Crates |
|---|---|
| Transport | `hypha_shm` |
| Frame integrity | `hypha_wire`, and the frame checks of `hypha_core` |
| Time | `hypha_time` |
| Execution | `hypha_cycle`, `hypha_node` |
| The `unsafe` boundary to the operating system | `hypha_sys` |
| The C interface that reaches these parts | `hypha_ffi` |

The kernel is not the whole library. `hypha_log`, `hypha_msgdef`, `hypha_msgs` and the parser of
the parameter file are linked into `libhypha_ffi` and run in the same process. Nothing shows that
they are independent of the kernel. An assessment therefore covers them too
([safety-manual.md](../safety-manual.md) §2). The library is not split to separate them (owner,
2026-12-12, #646).

## 3. Budget

The target is under 15,000 production lines. About 20,000 is acceptable on the way (owner,
2026-12-12, #646). The kernel is over both figures, and it has grown since the first count.

A production line is a line of Rust under `src/` that is not blank, not a comment and not in a
test module. The counts are approximate. Count again before you rely on one.

| Crate | 2026-12-07 | 2026-12-22 |
|---|---:|---:|
| `hypha_wire` | 1,639 | 1,876 |
| `hypha_time` | 644 | 606 |
| `hypha_core` | 2,180 | 1,837 |
| `hypha_cycle` | 2,882 | 2,927 |
| `hypha_shm` | 3,317 | 5,849 |
| `hypha_sys` | 685 | 956 |
| `hypha_node` | 7,817 | 7,905 |
| `hypha_ffi` | 2,210 | 3,117 |
| Kernel | 21,374 | 25,073 |

Most of the growth is in `hypha_shm`: slot chunks, admission of subscribers and the reclaim of
dead nodes ([shm-transport.md](shm-transport.md) §6.5).

## 4. The other crates

| Crate | Tier | Role |
|---|---|---|
| `hypha_log` | SDK | The log engine |
| `hypha_msgdef` | SDK | The parser of `.msg` and `.srv` files, and the MD5 identity rule |
| `hypha_msgs` | SDK | The standard ROS 1 messages |
| `hypha_msggen` | SDK | Code generation at build time |
| `hypha_replay` | SDK | Simulated time and lockstep playback. Not in the vehicle build |
| `hypha_sdk` | SDK | The Rust SDK of the tools |
| `hypha-cxx` | SDK | The C++ SDK |
| `hypha_fieldbus` | Tool | The core of the fieldbus gateway |
| `hypha_testkit`, `hypha_testing_mcap` | Tool | Test helpers |
| `hypha_tools`, `hypha_ros_bridge`, `hypha_gateway`, `hypha_sovd` | Tool | The command-line tools, the ROS 1 bridge, the gateway and the SOVD diagnostics server |

The C++ SDK is part of the item, although it is not part of the kernel
([safety-manual.md](../safety-manual.md) §1).

## 5. The C functions

The C interface has no tiers of its own. [safety-manual.md](../safety-manual.md) §4 marks each
function `subset` or `not needed` for a safety function, and `scripts/check-features.sh` keeps
that list complete. The vehicle build exports the functions of
`crates/hypha_ffi/vehicle-symbols.txt` only.
