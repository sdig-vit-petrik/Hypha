# Examples

Programs built on the hypha SDK. The C++ examples use the installed CMake package, never
the core's source files.

## Which example to copy

Two examples are references: copy their structure, entry point and tests. `large_payload`
measures the framework; it is not a template for an application node.

| Example | Copy it for | What it is |
|---|---|---|
| [scan_cycle](scan_cycle/README.md) | a node with a rate (`hypha::Node`) | The reference rate node: a `runNode` entry point, parameters checked in the constructor, the contract of each input stated, the stamp from `CycleTime`, and tests at three levels (logic, `StepHarness`, bus). |
| [sensor_pipeline](sensor_pipeline/README.md) | a node whose own thread rings a bell | The reference event-driven node: a trigger and a bell instead of a rate, a worker thread started in `started()` that rings the bell and is joined in the destructor, payload bounds, loss and hand-over counters, a start-up exit-code test, and a replay check on a recorded fixture. Its source is a rate node. |
| `large_payload` | nothing | A measurement of large samples and loans, driven by scripts that read 0 or 1; the evidence of NFR-12. |
| `load` | a workload file of `hypha load` | `smoke.toml`: three processes, a slow reader and the recorder; `hypha load examples/load/smoke.toml --report smoke.json` ([tools.md](../docs/tools.md)). |

What a reference shows, and where the rule is:

1. Entry point: every node is one call of `hypha::runNode`, which brings the exit codes, `~/state` and the refusal of an unread key
   ([ros1-migration-guide.md](../docs/ros1-migration-guide.md) §10.2).
2. Input contracts: `Latest` for a snapshot, bounded `Arrivals` for work on each message,
   `optionalTopic` for wiring, `advisory` for health, and what never-arrived, silence,
   stagnation and recovery do to each output.
3. Time: `CycleTime` for the step's decisions and the stamps it writes; a source stamp stays
   data; `steadyNow()` for real elapsed time.
4. Tests at three levels: the logic alone; the step through `StepHarness` (and `McapReplay`
   for recorded fixtures); a small bus test. They assert output content and stamps, health and
   loss.

## Run the scan cycle

```sh
cmake -S examples -B build/examples -DCMAKE_PREFIX_PATH=/path/to/installed/hypha
cmake --build build/examples
```

Then, from the repository root, in separate terminals:

```sh
HYPHA_DOMAIN=demo build/examples/scan_cycle/hypha_scan_cycle examples/scan_cycle/config/control.toml
HYPHA_DOMAIN=demo hypha topic pub /odom_speed 'data = 5.0' --type std_msgs/Float64 --rate 20
```

`scan_cycle` is a `hypha::Node` class started with `hypha::runNode`, with its inputs
(`Latest`) and output (`Output`) as members. The runtime freezes every input before it calls
`step()`, and an output publishes only when `step()` calls `send()` on it.

- `scan_cycle` commands zero for missing or stale speed, and uses its fallback setpoint when
  the optional setpoint is switched off or not usable.
- The program takes one TOML file. An input reads its topic from `[ports.inputs.<name>]`, an
  output from `[ports.outputs.<name>]`, and a missing `topic` fails the start. `topic = ""`
  switches off a port declared `optionalTopic`, on purpose; `scan_cycle` then uses its fallback
  setpoint.
- `[node].name` sets the instance name; `~/command` resolves beneath it. Give simultaneous
  instances distinct names and topic mappings.
- Every process that talks, the observation tools included, uses the same `HYPHA_DOMAIN`; an
  independent system on the same host uses another.
- The `[log]` table logs to the console and to rotating files beside the TOML file.
  SIGINT and SIGTERM stop the run and release the node. Stopping the publisher leaves the node
  with a stale-input verdict after its limit.

`sensor_pipeline` is two `hypha::Node` classes: a source with a 400 Hz IMU and 10 Hz point
clouds, and a processor whose step runs on each cloud and each ring of a bell. A worker thread
takes each cloud from a bounded queue, computes its centroid and rings the bell; the step sends the
centroid. The processor prints its loss and hand-over counters, and its `replay_check.sh` replays a
recorded fixture on simulated time and compares two runs by header stamp
([its README](sensor_pipeline/README.md)).

## Build and test

The examples ship in no image. `-DHYPHA_BUILD_EXAMPLES=ON` (the default) builds them with the
SDK in the repository's CMake tree. `./examples/check.sh` builds every C++ example against an
installed SDK, as an external consumer would; `./test.sh cpp` runs
it. Pass the prefix unless it is on CMake's default search path:
`./examples/check.sh --prefix /path/to/installed/hypha`.
