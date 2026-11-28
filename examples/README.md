# Examples

Programs built on the hypha SDK. The C++ examples use the installed CMake package, never
the core's source files.

## Which example to copy

Two examples are references: copy their structure, entry point and tests. The others show
one feature or measure the framework; they are not templates for an application node.

| Example | Copy it for | What it is |
|---|---|---|
| [scan_cycle](scan_cycle/README.md) | a cycle node (`hypha::CycleNode`) | The reference cycle node: a `runNode` entry point, parameters checked in the constructor, the contract of each input stated, the stamp from `CycleTime`, and tests at three levels (logic, `StepHarness`, bus). |
| [sensor_pipeline](sensor_pipeline/README.md) | an event-driven node (`hypha::ApplicationNode`) | The reference application node: a `runNode` entry point, endpoints created in `setup()`, a worker thread started in `started()` and joined in the destructor, shared QoS policies, loss and timer counters, a start-up exit-code test, and a replay check on a recorded fixture. |
| `speed` | a second cycle node beside `scan_cycle` | A source and a monitor. The monitor tells never-arrived and stale apart with `verdict()` and withholds its Bool rather than send a false all-clear. No tests of its own. |
| `sensor_fusion` | composed `hypha::Cycle`s built from a `[[sensors]]` list | A feature demonstration with a generator and a probe. Its programs return 0 or 1 for its script; an application returns the codes of `hypha/application_node.h`. |
| [mrs](mrs/README.md) | nothing | A port of upstream ROS code behind a shim, kept close to the original. Its inputs are `unsupervised` with the upstream's own checks, so it reads `has()`; new code declares `silence_ms` and reads `usable()`. |
| [autoware](autoware/README.md) | nothing | A port of upstream Autoware (ROS 2) nodes on an rclcpp shim over a plain `hypha::Node`. The upstream sources are vendored unchanged; the port's edits are patch files. |
| `sim_twin`, `bench`, `large_payload` | nothing | Measurements of the framework, driven by scripts that read 0 or 1. |
| `load` | a workload file of `hypha load` | `smoke.toml`: three processes, a slow reader and the recorder; `hypha load examples/load/smoke.toml --report smoke.json` ([tools.md](../docs/tools.md)). |

What a reference shows, and where the rule is:

1. Entry point: a cycle node and an event-driven node are each one call of `hypha::runNode`,
   which brings the exit codes, `~/introspection`, `~/state` and the refusal of an unread key
   ([ros1-migration-guide.md](../docs/ros1-migration-guide.md) §10.2).
2. Input contracts: `Latest` for a snapshot, bounded `Arrivals` for work on each message,
   `optionalTopic` for wiring, `advisory` for health, and what never-arrived, silence,
   stagnation and recovery do to each output.
3. Time: `CycleTime` for the step's decisions and the stamps it writes; a source stamp stays
   data; `steadyNow()` for real elapsed time.
4. Tests at three levels: the logic alone; the step through `StepHarness` (and `McapReplay`
   for recorded fixtures); a small bus test. They assert output content and stamps, health and
   loss.

## Run the speed pair and the scan cycle

```sh
cmake -S examples -B build/examples -DCMAKE_PREFIX_PATH=/path/to/installed/hypha
cmake --build build/examples
```

Then, from the repository root, in separate terminals:

```sh
HYPHA_DOMAIN=demo build/examples/speed/hypha_speed_source examples/speed/config/source.toml
HYPHA_DOMAIN=demo build/examples/speed/hypha_speed_monitor examples/speed/config/monitor.toml
HYPHA_DOMAIN=demo build/examples/scan_cycle/hypha_scan_cycle examples/scan_cycle/config/control.toml
```

All three are `hypha::CycleNode` classes started with `hypha::runNode`, with their inputs
(`Latest`) and outputs (`Output`) as members. The runtime freezes every input before it calls
`step()`, and an output publishes only when `step()` calls `send()` on it.

- `scan_cycle` commands zero for missing or stale speed, and uses its fallback setpoint when
  the optional setpoint is switched off or not usable.
- The monitor withholds its Bool status when speed is unavailable: false must not mean an
  all-clear without a measurement. `debug_enabled = true` turns on its `~/debug` speed output,
  and the `topic` key of `[ports.outputs.debug]` can move it. Its warnings show a bitmask in
  hexadecimal: `0x1` over the limit, `0x2` stale input, `0x4` input never seen.
- Each program takes one TOML file. An input reads its topic from `[ports.inputs.<name>]`, an
  output from `[ports.outputs.<name>]`, and a missing `topic` fails the start. `topic = ""`
  switches off a port declared `optionalTopic`, on purpose; `scan_cycle` then uses its fallback
  setpoint.
- `[node].name` sets the instance name; `~/command`, `~/status` and `~/debug` resolve beneath it.
  Give simultaneous instances distinct names and topic mappings.
- Every process that talks, the observation tools included, uses the same `HYPHA_DOMAIN`; an
  independent system on the same host uses another.
- The `[log]` tables log to the console and to rotating files beside each TOML file.
  SIGINT and SIGTERM stop the run and release the node. Stopping the source leaves the control
  nodes with stale-input verdicts after their limits.

`sensor_pipeline` is an `hypha::ApplicationNode`: a 400 Hz IMU, 10 Hz point clouds, one timer,
and a worker thread that looks transforms up and publishes. It prints its loss, timer and
hand-over counters, and its `replay_check.sh` replays a recorded fixture on simulated time and
compares two runs by header stamp ([its README](sensor_pipeline/README.md)).

## Build and test

The examples ship in no image. `-DHYPHA_BUILD_EXAMPLES=ON` (the default) builds them with the
SDK in the repository's CMake tree. `./examples/check.sh` builds every C++ example against an
installed SDK, as an external consumer would, and runs the MRS scenarios; `./test.sh cpp` runs
it. Pass the prefix unless it is on CMake's default search path:
`./examples/check.sh --prefix /path/to/installed/hypha`.
