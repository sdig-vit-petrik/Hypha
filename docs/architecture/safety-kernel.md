# The safety kernel

Status: draft, awaiting the owner's approval (#646).

This document draws the line between the kernel, which carries the SIL 1 claim (milestone 18), and the code around it. It gives a verdict for every crate and every C function. It replaces the milestone-16 census ([usage-evidence.md](../usage-evidence.md)). Later issues cite it instead of arguing scope again: #531 and #647 to #656.

The counts are snapshots of 2026-12-07 and approximate. A line is a production line of Rust under `src/`: not blank, not a comment, and not in a test module. Count again before you rely on a figure.

The tiers follow the keep rule proposed in #657:

- Kernel: kept only if a SIL 1 safety requirement needs it. It has a line budget.
- SDK: exactly one way to do each thing. A second way is merged or deleted.
- Tool: kept if an operator or a verification activity uses it. It uses the SDK and carries no claim.

Code that fits no tier is deleted or moved to Hypha-playground.

## The kernel and its budget

The kernel is the transport (`hypha_shm`), frame integrity (`hypha_wire`, the frame checks of `hypha_core`), time (`hypha_time`), the executor (`hypha_cycle`, `hypha_node`), the `unsafe` boundary (`hypha_sys`) and the C ABI that reaches them (`hypha_ffi`). Today it holds about 21,400 lines. The budget in #646 is under 15,000.

The verdicts below do not reach it. Two files leave the kernel by verdict: `hypha_node/src/cycle/step_cycle.rs` (395 lines, #663) and `hypha_node/src/fieldbus.rs` (356 lines, a tool). That gives about 20,600. The rest of the gap has to come from code that #647, #649, #655 and #659 delete. Each of those issues reports its net production lines against this budget.

A module-level cut may also move code out. These are candidates, not verdicts: the parameter-file reader of `hypha_core` (`parameters.rs`, `parameters_load.rs`, about 860 lines) and the replay-fidelity and schema-cache modules of `hypha_cycle` (about 280 lines). Stagnation detection (`stagnation_ms`, `setAlive()`) stays whatever its tier: `ports/autoware_gnss_poser` and `ports/safety_watchdog` use it. It lives in `hypha_cycle` today.

## Crates

| Crate | Tier | Lines | Verdict | Reason |
|---|---|---:|---|---|
| `hypha_wire` | kernel | 1,639 | change | Frame and CRC. Header CRC always, payload CRC by topic profile (#651). The shared codec goes beside it (#658). |
| `hypha_time` | kernel | 644 | keep | Time types, pacing and clocks. Every read goes through one injected clock (#647). |
| `hypha_core` | kernel | 2,180 | change | Frame validation loses its lock and the `Future` check (#651). Port rules shrink when one transport is left (#654). |
| `hypha_cycle` | kernel | 2,882 | change | Timer and trigger schedules merge (#647). The `unwrap_or(0)` of `runtime.rs` goes (#652). Counters move to the state record (#659). |
| `hypha_shm` | kernel | 3,317 | change | Shared-memory registry, futex wake-ups, dynamic endpoints (#655). A macOS port (#654). `Sample::payload` stops returning an empty payload (#652). |
| `hypha_sys` | kernel | 685 | keep | The one `unsafe` boundary stays. It gains `fail_stop` (#652) and the macOS wake-up (#654). |
| `hypha_node` | kernel | 7,817 | change | Run loop as owned state (#665). No C types and no reentrancy machinery (#670). A `Context` in place of globals (#656). The step-cycle driver leaves (#663). The fieldbus binding is tool tier. |
| `hypha_ffi` | kernel | 2,210 | change | The pull-based C ABI (#649, #665 to #670). One state record (#659). |
| `hypha_log` | SDK | 1,083 | keep | The log engine. `hypha_node`, `hypha_shm` and `hypha_ffi` link it. |
| `hypha_msgdef` | SDK | 1,378 | keep | The only `.msg` parser and the MD5 identity rule. The round-constant fallback of `md5.rs` goes (#652). |
| `hypha_msgs` | SDK | 7 | keep | The canonical ROS 1 messages. |
| `hypha_msggen` | SDK | 1,314 | keep | Build-time codegen. #653 may change what it emits; the owner has not decided. |
| `hypha_replay` | SDK | 1,396 | change | Lockstep playback stays (owner decision on #647). The timeline becomes a value owned by the node (#647, #656). |
| `hypha_sdk` | SDK | 1,257 | change | Calls the same functions as `hypha_ffi`, which closes #523 (#649, #666). |
| `hypha-cxx` | SDK | C++ | change | The C++ SDK owns its callback loop (#649). One component type and one way to read and send (#661, #662). |
| `hypha_fieldbus` | tool | 1,790 | keep | Gateway core. Outside the kernel, bound to the node in `hypha_node::fieldbus`. |
| `hypha_iceoryx2` | none | 3,278 | remove | Second transport, outside the claim (#654). |
| `hypha_testing_mcap` | tool | 583 | change | Test only. One MCAP reader for the harness and the tools (#663). |
| `hypha_testkit` | tool | 42 | keep | Test helpers. |
| `hypha_tools` | tool | 17,785 | change | `foxglove` and `convert` move out, the tmux mode and the `hy` aliases go (#664, owner question open). Scalar rules move to the shared codec (#658). |
| `hypha_ros_bridge` | tool | 1,855 | change | Uses the shared codec (#658). |
| `hypha_gateway` | tool | C++ | change | Uses the shared codec (#658, #631, #633). |

## C functions

`hypha_ffi.h` declares 101 functions at `abi.revision` 32. `scripts/check-features.sh` already marks each as `subset` or `not needed` for a safety function ([safety-manual.md](../safety-manual.md) §4). That mark says what a safety function may call. The verdict here says what happens to the function. The families below add up to 101.

| Family | Count | Tier | Verdict | Issue |
|---|---:|---|---|---|
| `hypha_abi_revision`, `hypha_last_error` | 2 | kernel | keep | |
| `hypha_clock_now_nanos`, `_steady_now_nanos`, `_is_sim_time` | 3 | kernel | keep | #647 injects the clock behind them |
| `hypha_clock_enable_sim_time`, `_disable_`, `_set_`, `_advance_` | 4 | SDK | keep | owner decision on #647; #656 may move them onto a `Context` |
| `hypha_config_*`, `hypha_node_config`, `hypha_param_*` | 13 | SDK | keep, three exceptions | #660 |
| `hypha_cycle_create`, `_bind_*`, `_set_trigger`, `_commit`, `_destroy` | 7 | kernel | keep, one exception | #661 may reshape the registration |
| `hypha_cycle_set_clock_driver`, `_expect_participant`, `_set_class_based` | 3 | SDK | keep | owner decision on #647 |
| `hypha_cycle_image_*` | 5 | kernel | keep | |
| `hypha_cycle_emission_*` | 6 | kernel | keep | #662 may merge `reserve` and `commit` with `lend`, `send` and `return`; undecided |
| `hypha_cycle_health`, `hypha_cycle_binding` | 2 | kernel | change, remove | #659 |
| `hypha_input_source_*` | 2 | kernel | keep | |
| `hypha_fieldbus_*` | 12 | tool | keep | gateway; they leave `libhypha_ffi` only if #531 step 2 splits it |
| `hypha_publisher_loan_frame`, `_reserve_frame`, `hypha_loan_*` | 5 | kernel | keep | |
| `hypha_log_*` | 3 | SDK | keep | |
| `hypha_node_create`, `_destroy`, `_name`, `_ok`, `_shutdown`, `_set_checks`, `_state`, `hypha_publish_with_qos`, `hypha_publisher_destroy`, `_subscriber_count`, `hypha_topic_validate_public_name` | 11 | kernel | keep | #650 may change the QoS options; needs the owner's approval |
| `hypha_list_nodes`, `hypha_list_topics` | 2 | SDK | remove | #668 |
| `hypha_step_cycle_*` | 10 | test | remove | #663, #669 |
| `hypha_subscribe_typed`, `hypha_subscriber_*` | 5 | kernel | keep, two exceptions | #659 |
| `hypha_node_default_waitset`, `hypha_waitset_*` | 6 | kernel | keep, two exceptions | #666 |

Exceptions, one by one:

| Function | Verdict | Why |
|---|---|---|
| `hypha_config_ignore` | remove | One way to mark a key unused: `unused = [...]` in the file (#660) |
| `hypha_config_create` | change | One way to open a file, with or without a node (#660) |
| `hypha_param_topic` | change | Where topics are bound is an open owner question (#660, #650) |
| `hypha_cycle_create` | change | Loses the step callback and its release function (#667) |
| `hypha_cycle_binding` | remove | The state record replaces it (#659) |
| `hypha_cycle_health` | change | Its record merges into the state record (#659) |
| `hypha_subscriber_counters` | remove | The state record replaces it (#659) |
| `hypha_subscriber_missing_sequences` | change | One loss count per input, with a cause (#659) |
| `hypha_waitset_attach` | remove | Typed attach calls with no callback replace it (#666) |
| `hypha_waitset_run` | remove | C++ loops over `hypha_waitset_next` and `hypha_waitset_done`. #666 does not name it; with no callback left it has nothing to run |

The callback-taking functions are `hypha_waitset_attach` (#666), `hypha_cycle_create` (#667), `hypha_list_nodes` and `hypha_list_topics` (#668), and `hypha_step_cycle_step` and `hypha_step_cycle_sent_outputs` (#669). With them gone, `hypha_ffi.h` has no function-pointer type.

The verdicts leave 84 of today's functions. #666 and #668 add eight: `hypha_waitset_next`, `_done`, `_attach_subscription`, `_attach_timer`, `hypha_graph_snapshot`, `_node`, `_topic` and `_destroy`. That is 92 in all, against the target of #649 of under 40. The kernel-tier functions are about 54 of them, and the cycle calls (19) are the largest group. #661 and #662 decide how far that group shrinks. This section does not judge the 67 public C++ headers.
