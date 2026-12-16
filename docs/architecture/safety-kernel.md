# The safety kernel

Status: draft, awaiting the owner's approval (#646).

This document draws the line between the kernel, which carries the SIL 1 claim (milestone 18), and the code around it. It gives a verdict for every crate and every C function. It replaces the milestone-16 census ([usage-evidence.md](../usage-evidence.md)). Later issues cite it instead of arguing scope again: #647 to #656.

The counts are snapshots of 2026-12-07 and approximate. A line is a production line of Rust under `src/`: not blank, not a comment, and not in a test module. Count again before you rely on a figure.

The tiers follow the keep rule proposed in #657:

- Kernel: kept only if a SIL 1 safety requirement needs it. It has a line budget.
- SDK: exactly one way to do each thing. A second way is merged or deleted.
- Tool: kept if an operator or a verification activity uses it. It uses the SDK and carries no claim.

Code that fits no tier is deleted or moved to Hypha-playground.

## The kernel and its budget

The kernel is the transport (`hypha_shm`), frame integrity (`hypha_wire`, the frame checks of `hypha_core`), time (`hypha_time`), the executor (`hypha_cycle`, `hypha_node`), the `unsafe` boundary (`hypha_sys`) and the C ABI that reaches them (`hypha_ffi`). Today it holds about 21,400 lines. The budget in #646 is under 15,000.

The verdicts below do not reach it. Two files leave the kernel by verdict: `hypha_node/src/cycle/step_cycle.rs` (495 lines, #663) and `hypha_node/src/fieldbus.rs` (356 lines, a tool, deleted by #847). That gives about 20,600. The rest of the gap has to come from code that #647, #649, #655 and #659 delete. Each of those issues reports its net production lines against this budget.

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
| `hypha_node` | kernel | 7,817 | change | Run loop as owned state (#665). No C types and no reentrancy machinery (#670). A `Context` in place of globals (#656). The step-cycle driver leaves (#663). The fieldbus binding is gone (#847). |
| `hypha_ffi` | kernel | 2,210 | change | The pull-based C ABI (#649, #665 to #670). One state record (#659). |
| `hypha_log` | SDK | 1,083 | keep | The log engine. `hypha_node`, `hypha_shm` and `hypha_ffi` link it. |
| `hypha_msgdef` | SDK | 1,378 | keep | The only `.msg` parser and the MD5 identity rule. The round-constant fallback of `md5.rs` goes (#652). |
| `hypha_msgs` | SDK | 7 | keep | The canonical ROS 1 messages. |
| `hypha_msggen` | SDK | 1,314 | keep | Build-time codegen. #653 may change what it emits; the owner has not decided. |
| `hypha_replay` | SDK | 1,396 | change | Lockstep playback stays (owner decision on #647). The timeline becomes a value owned by the node (#647, #656). |
| `hypha_sdk` | SDK | 1,257 | change | Calls the same functions as `hypha_ffi`, which closes #523 (#649, #666). |
| `hypha-cxx` | SDK | C++ | change | One node type, `hypha::Node`, and one way to read and send (#661, #662, #930). The plain endpoints, the raw API and the `WaitSet` facade moved to `hypha::testing::Bus` and are gone from production. See [C++ headers](#c-headers). |
| `hypha_fieldbus` | tool | 1,790 | keep | Gateway core. Outside the kernel and outside `libhypha_ffi`: the Rust gateway `apps/hypha_gateway` uses it directly (#847). |
| `hypha_testing_mcap` | tool | 583 | change | Test only. One MCAP reader for the harness and the tools (#663). |
| `hypha_testkit` | tool | 42 | keep | Test helpers. |
| `hypha_tools` | tool | 17,785 | change | `foxglove` and `convert` move out, the tmux mode and the `hy` aliases go (#664, owner question open). Scalar rules move to the shared codec (#658). |
| `hypha_ros_bridge` | tool | 1,855 | change | Uses the shared codec (#658). |
| `hypha_gateway` | tool | Rust | change | Rust over `hypha_sdk` and `hypha_fieldbus`, with a C plugin interface for adapters (#847). Uses the shared codec (#658, #631, #633). |

## C functions

`hypha_ffi.h` declares 106 functions at `abi.revision` 42. `scripts/check-features.sh` already marks each as `subset` or `not needed` for a safety function ([safety-manual.md](../safety-manual.md) §4). That mark says what a safety function may call. The verdict here says what happens to the function. The families below add up to 106.

| Family | Count | Tier | Verdict | Issue |
|---|---:|---|---|---|
| `hypha_abi_revision`, `hypha_last_error` | 2 | kernel | keep | |
| `hypha_clock_now_nanos`, `_steady_now_nanos`, `_is_sim_time` | 3 | kernel | keep | #647 injects the clock behind them; bridge functions `clock_*` since #939 |
| `hypha_clock_enable_sim_time`, `_disable_`, `_set_`, `_advance_` | 4 | SDK | keep | owner decision on #647; #656 may move them onto a `Context`; not in the vehicle build (#905); bridge functions `clock_*_sim_time` since #939 |
| `hypha_config_*`, `hypha_node_config`, `hypha_param_*` | 13 | SDK | keep | #660 closed, not planned; bridge functions `config_*`, `node_config`, `param_*` since #939 |
| `hypha_cycle_create`, `_bind_*`, `_set_trigger`, `_commit`, `_destroy` | 7 | kernel | keep | #661 may reshape the registration |
| `hypha_cycle_set_clock_driver`, `_expect_participant`, `_set_class_based` | 3 | SDK | keep | owner decision on #647; the first two are not in the vehicle build (#905) |
| `hypha_cycle_image_*` | 5 | kernel | keep | #659 step 2b-2: `_binding` and `_reject_sample` fill a `HyphaInputState` |
| `hypha_cycle_emission_*` | 6 | kernel | keep | #662 may merge `reserve` and `commit` with `lend`, `send` and `return`; undecided |
| `hypha_cycle_state` | 1 | kernel | keep | #659 step 2b-1: it replaced the health and binding reads |
| `hypha_input_source_*` | 2 | kernel | keep | |
| `hypha_fieldbus_*` | 12 | tool | remove | #847: the Rust gateway uses `hypha_fieldbus` directly |
| `hypha_publisher_loan_frame`, `_reserve_frame`, `hypha_loan_*` | 5 | kernel | keep | `_reserve_frame` and `hypha_loan_shrink` are declared only under `HYPHA_FEATURE_TESTING` (#930, `abi.revision` 50) |
| `hypha_log_*` | 3 | SDK | keep | bridge functions `log_*` since #939 |
| `hypha_node_create`, `_destroy`, `_name`, `_ok`, `_shutdown`, `_set_checks`, `_state`, `hypha_publish`, `hypha_publisher_destroy`, `_subscriber_count`, `hypha_topic_validate_public_name` | 11 | kernel | keep | #650 replaced `hypha_publish_with_qos` and its QoS options; the node functions and `topic_validate_public_name` are bridge functions since #939 (`node_*`, `hypha_lifecycle_end` as `lifecycle_end`) |
| `hypha_graph_*` | 5 | SDK | keep | #668 replaced `hypha_list_nodes` and `hypha_list_topics`; not in the vehicle build (#905) |
| `hypha_step_cycle_*` | 12 | test | remove | #663, #669; not in the vehicle build (#905) |
| `hypha_subscribe_typed`, `hypha_subscriber_*` | 4 | kernel | keep | #659 step 2a: `hypha_subscriber_state` replaced the counters and the missing-sequences read. `hypha_subscriber_state` and `hypha_subscriber_topic` are declared only under `HYPHA_FEATURE_TESTING` (#930) |
| `hypha_node_default_waitset`, `hypha_waitset_*` | 8 | kernel | keep | #666 replaced `hypha_waitset_attach` and `hypha_waitset_run`. All but `hypha_waitset_attach_subscription` are bridge functions since #939 (`node_default_waitset`, `waitset_*`); it is declared only under `HYPHA_FEATURE_TESTING` (#930) |

The exceptions, one by one:

| Function | Verdict | Why |
|---|---|---|
| `param_topic` | change | Where topics are bound is an open owner question (#650); a bridge function since #939 |

`config_ignore` and `config_create` stay: the owner kept `ignore()` for keys a run-time choice skips, and closed #660 (2026-12-12).

No function of `hypha_ffi.h` takes a callback, and the header has no function-pointer type.

The verdicts leave 82 of today's 106 functions: they remove the 12 `hypha_step_cycle_*` functions and the 12 `hypha_fieldbus_*` functions. That is against the target of #649 of under 40. The kernel-tier functions are 54 of them, and the cycle calls (19) are the largest group. #661 and #662 decide how far that group shrinks. The five functions that #930 put under `HYPHA_FEATURE_TESTING` stay in the default build and leave the vehicle build; the table lists them in their families. The state report of every node lives in `hypha_node` (#939 step 3) and needs none of them. After that step the library exports 59 C functions, the vehicle build 35; the rest of #939 moves the others to the bridge.

## C++ headers

Every public header of `crates/hypha-cxx/include/hypha/`. A header "testing only" is declared under `HYPHA_FEATURE_TESTING`: the default SDK installs it, and the vehicle build (`-DHYPHA_VEHICLE=ON`) does not. `hypha/hypha.h` includes none of them.

| Header | Verdict | Holds |
|---|---|---|
| `node.h` | keep | `Node`, `runNode`, `ok`, `nodeName`, `requestStop`, `endLifecycle`, the exit codes. The old session-handle `Node` (`advertise`, `subscribe`, `timer`, `run`) is removed; `testing::Bus` is its test form |
| `cycle.h`, `cycle_runtime.h`, `cycle_latest.h`, `cycle_arrivals.h`, `cycle_arrivals_merge.h`, `cycle_output.h`, `cycle_input.h`, `cycle_port.h`, `cycle_supervision.h`, `cycle_clock_driver.h` | keep | The cycle, its ports, supervision, `Bell` and the clock driver |
| `run_result.h`, `input_state.h`, `graph.h`, `introspection.h` | keep | `RunResult`, `InputState`, `listNodes` and `listTopics`, `nodeState` and `reportChecks` |
| `topic.h`, `options.h`, `loan.h`, `view.h`, `callback.h`, `message_size.h`, `message_stamp.h`, `source.h`, `constraints.h`, `status.h` | keep | Topics and option tags, loans, views, sizes, stamps, status types |
| `config.h`, `config_file.h`, `config_list.h` | keep | The parameter file |
| `hypha.h` | keep | The umbrella header |
| `testing.h` | testing only | `testing::StepHarness`, `testing::McapReplay` |
| `testing/bus.h` | testing only | `testing::Bus`, `testing::Timer` |
| `testing/publisher.h`, `testing/subscriber.h` | testing only | `testing::Publisher`, `testing::Subscriber`, `testing::MessagePtr` |
| `testing/raw.h`, `testing/raw_api.h`, `testing/raw_publisher.h` | testing only | The raw API: `RawSample`, `RawType`, `RawSubscriber`, `subscribeRawOfType`, `RawPublisher`, `rawPublisher`, `LoanedBuffer` |
| `testing/mcap_file.h`, `testing/mcap_replay.h` | testing only | The MCAP reader and the replay into a harness |
| `application_node.h` | removed | `ApplicationNode` is gone; its lifecycle is in `node.h` |
| `cycle_node.h` | removed | `CycleNode` is `Node` in `node.h` |
| `publisher.h`, `subscriber.h` | removed | Moved to `testing/` |
| `raw.h`, `raw_api.h`, `raw_publisher.h` | removed | Moved to `testing/`; `InputState` and the graph listing went to `input_state.h` and `graph.h` |

`backend/*.h` and `detail/*.h` are internal. `backend/session.h` holds `SessionLease`, which joins and leaves the process session for `runNode` and `testing::Bus`.
