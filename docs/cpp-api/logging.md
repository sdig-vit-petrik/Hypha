# C++ API: Logging

Part of the [C++ API guide](../cpp-api.md) (sections 11). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 11. Logging

Log with the `HYPHA_LOG_*` macros of `<hypha_log/hypha_log.h>`, one `HYPHA_LOG_MODULE_INIT("name")` per
translation unit, and set levels and files in the `[log]` table.
`examples/scan_cycle/inc/scan_cycle/scan_cycle.h` uses the throttled and `_WHEN` forms;
`examples/scan_cycle/config/control.toml` has a rotating file sink. The macro families and their evaluation rules are in the comment of `hypha_log/hypha_log.h`.

The engine is in `libhypha_ffi`. It is synchronous, with no thread and no buffer, so a slow disk delays
the logging thread and nothing needs cleaning up. Rust code logs through the `log` crate, which node
creation routes to the same engine; a record of another crate arrives at `Warn` and above, under
its module path with `::` written as `/`. The write failures and dropped console lines are in `~/state` (`log_write_failures`, `log_lines_dropped`).

```toml
[log]
level = "info"                 # modules without an entry; default "debug"
console = true                 # standard error; default true
console_level = "info"         # default "trace"
slow_callback_ms = 50          # 0 to 3600000; default: the period of a timer or a cycle, 10 for a subscription
[log.sink.main]                # any number of named file sinks
path = "log/scan_cycle.log"    # required; relative to this file
level = "debug"                # default "info"
rotation_mb = 5                # 1 to 1024 MiB, default 5
rotation_count = 3             # 1 to 100 kept files, default 3
enabled = true                 # default true
[log.module."localisation"]
level = "debug"                # default log.level; enabled = false is "off"
```

`slow_callback_ms` belongs to the node, not the process, whatever the first table says: how long a
callback may take before the node warns. The line names the callback, its time and the budget, at most
once a second per callback: `hypha: callback of topic '/sensing/lidar/points' took 46 ms, budget 10 ms,
9 warnings suppressed` (`timer 100 ms` and `cycle 'ekf'` for the others). Without the key a timer or
cycle is judged against its own period (a 10 Hz callback that takes 45 ms logs nothing) and a
subscription against 10 ms; a value replaces that for every callback of the node, and 0 writes no line.
The `slow_callbacks` of a run's report counts either way. An invalid value refuses the file at load (exit
78), like the rest of the table. Node creation reads it; it needs no C function. Rules:
execution-model.md section 5.

Levels are `trace`, `debug`, `info`, `warn`, `error`, `fatal`, `off`. A line reaches a target at or
above both its module level and the target level. The parameter file is the only configuration (no
environment variable). Node creation applies it before the transport starts, and an invalid table fails
creation with `InvalidArgument`. One process has one logging configuration, set by the first table
([engineering-traps.md](../engineering-traps.md)).

A line reads `[2026-10-06T12:00:05.123Z] [sim 412.250000] [WARN] [scan_cycle] text`: UTC wall time,
then, on simulated time only, framework time (in a step, the step's time). A file rolls to `<path>.1`
and on after the line that passed `rotation_mb`. Logging never stops a node; on Linux the console never
blocks a step and counts the lines nobody read. Validation, rotation and console rules:
[interface-specification.md](../interface-specification/runtime.md#logging-engine).
