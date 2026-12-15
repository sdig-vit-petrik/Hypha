---
name: ros1-to-hypha-node
description: Migrate one ROS 1 (noetic) C++ node to a production-ready hypha node. Keeps the node logic, its formatting, its comments and its tests. Replaces only the ROS glue with a cycle that reads its topics and parameters from one TOML file.
---

# Migrate a ROS 1 node to a hypha node

This guide is a procedure for a coding agent. Do the steps in order. Each step has a check; do not
start the next step before it passes.

The result is a hypha node that:

- runs its work in a node (a class derived from `hypha::Node`) whose step is its work;
- reads every topic name from its `[ports.inputs.<name>]` and `[ports.outputs.<name>]` tables, and every
  tuning value from one TOML file;
- keeps the original logic, formatting, comments and tests;
- reports missing and stale inputs explicitly;
- passes the checks of [section 9](ros1-migration-guide/reference.md#9-production-ready-checklist).

Read first: [cpp-api.md](cpp-api.md) §2, §5.4 (the node), §9 (parameters), §11 (logging), and
[execution-model.md](execution-model.md) §2 and §3. The reference cycle node is
[examples/scan_cycle](../examples/scan_cycle/README.md): its entry point, the contract of each input,
and a test at each of three levels. The reference node with a driver thread is
[examples/sensor_pipeline](../examples/sensor_pipeline/README.md) (section 10).

A node is a `hypha::Node` with its ports as members, started by `hypha::runNode<App>()`
([cpp-api.md](cpp-api.md) §5.4). It is the only node type: its step runs at a rate, on the samples of
its inputs, or on the rings of a bell that a driver thread rings
([section 10.1](ros1-migration-guide/application-node.md#101-which-target)). A node whose ports are
built at run time uses `hypha::Cycle` ([cpp-api.md](cpp-api.md) §5.5).

## 1. When to use this guide

Use it for one ROS 1 C++ node that subscribes, computes and publishes, with or without timers,
parameters and services. The procedure ends in a `Node`:

- A node whose work runs from a timer becomes a rate node (`rate_hz`).
- A node whose work runs on each sample of one or several inputs becomes a triggered cycle:
  `setTrigger(port)` on the `Arrivals` port of each such input, one step per sample at the sample's time
  ([Step 2](ros1-migration-guide/procedure.md#step-2-design-the-cycle)).
- A node that owns worker threads (a driver) keeps its thread, and the thread rings a bell that runs the
  step ([section 10](ros1-migration-guide/application-node.md#10-porting-an-event-driven-node-a-node-with-a-bell)).

Do not use it, and ask the user first, when the node needs an item of [section 7](ros1-migration-guide/reference.md#7-stop-and-ask):
hypha has no equivalent for them.

Migrate one node at a time. The other nodes stay in ROS 1 and connect through `hypha_ros_bridge`
(`apps/`) until they are migrated.

## 2. Rules

These rules apply to every step.

### 2.1 Small diff: replace the glue, keep the logic

Sort every line of the ROS node into one of three classes:

| Class | What it is | What you do |
|---|---|---|
| Logic | Computation, state, algorithms, checks, and the classes that hold them. | Keep each line as it is. A check that decides whether an input may be used is supervision, not logic (Step 2). |
| Glue | `ros::init`, `NodeHandle`, `subscribe`, `advertise`, `publish`, `createTimer`, `param`, `spin`, `ROS_*` log macros, ROS includes, catkin. | Replace it with the hypha equivalent. |
| Tests | gtest, rostest, test data, launch files used by tests. | Keep each test case. Port only the harness. |

- Do not reformat. Do not run a formatter on a file you only touched, and do not change
  indentation, brace style, line breaks, names or function order. Format only new files, and only the
  changed lines of old files (for example `git clang-format` on them), with the configuration of the
  repository that owns the node.
- Keep every comment. When the line under a comment changes, keep the comment; change its text only
  when it now states a false fact (it names a ROS call that is gone). A comment on removed glue moves to
  the code that replaces that glue when that code does what the comment says (Step 5 does this for
  `speedCallback`). A comment no remaining code matches goes with its glue, and the change description
  lists it.
- Do not refactor the logic. No renames, extractions, inlining or clean-up. Change a logic line only
  when it does not compile against hypha types ([section 5](ros1-migration-guide/reference.md#5-message-types-and-the-minimal-logic-edits)),
  and then change only the failing token.
- Do not delete a test. If a test cannot run under hypha, keep it and report it to the user with the
  reason.
- Supervision or logic: a check whose result decides whether an input may be used (`now - stamp >
  timeout`, then ignore, hold or expire) is supervision: replace it with the port's `silence_ms`. A use of
  the source time as data (interpolation, latency compensation, sample ordering, a computed delay) is
  logic: keep it.
- Small, but not smaller than correct. The diff must still use the cycle, the port tables, the
  ports' `silence_ms` limits and the `~/state` report that `runNode` publishes. A diff that keeps a
  ROS-style timer and a hand-written age check to save lines is not a migration.

### 2.2 TOML is the one source of configuration

- Every topic the node reads is a `[ports.inputs.<name>]` table with a `topic` key, and every topic it
  writes a `[ports.outputs.<name>]` table. Code reads it through the port: `hypha::Latest<T>
  speed{*this, "speed"}` reads `[ports.inputs.speed]`. A port has no code fallback: a missing entry stops
  the cycle commit with a message.
- Every tuning value is a top-level key, read with `hypha::config().required<T>("<key>")`. Use
  `hypha::config().optional<T>(key, fallback)` only for a value whose fallback is safe in every
  deployment. The cycle rate is `rate_hz` in `[cycle]`.
- The node instance name is `[node].name`; its own topics are `~/<name>`.
- Logging is the `[log]` table, with no other file and no environment variable.
- `HYPHA_USE_SIM_TIME=1` in the node's environment replaces the ROS parameter `use_sim_time`. It holds
  `1`, `true`, `0` or `false`; another value stops node creation. A `use_sim_time` key in the file is an
  ordinary key, which a C++ node refuses at start when nothing reads it.

### 2.3 Fail restrictive

- A missing or stale input reaches the step as an explicit verdict, and the step chooses the response.
  hypha never invents a safe output, and neither may you: ask the user which output is safe when the ROS
  node had no rule for it.
- An out-of-range value stops the node: the constructor or `setup()` throws, or `required<T>(key,
  constraint)` refuses it (`hypha::constraints::positive()`, `finite()`, `range(a, b)`).
  `hypha::runNode()` logs it. A `hypha::ParameterError` or `hypha::ConfigError` returns 78, the
  configuration code a supervisor does not restart; any other exception returns 70.
- A parameter key nothing read stops the node at start.
- More than one command-line argument stops the node.

### 2.4 Code style

The C++ you write uses explicit control flow, named complex conditions, `this->` for members, no `auto`
where the type matters, and named functors instead of stored lambdas. These rules apply to new code, not
to the logic you keep.

## Parts

| File | Holds |
|---|---|
| [the procedure](ros1-migration-guide/procedure.md) | 3. Procedure |
| [map, messages, traps and checks](ros1-migration-guide/reference.md) | 4. ROS 1 to hypha map; 5. Message types and the minimal logic edits; 6. Traps; 7. Stop and ask; 8. Report hypha gaps and blockers; 9. Production-ready checklist |
| [a node with a bell](ros1-migration-guide/application-node.md) | 10. Porting an event-driven node: a `Node` with a bell |
