# Sensor pipeline: a node with a bell, and a replay check

Two programs and one header of payload bounds, in the shape of a ported ROS 1 LiDAR node. Both are
`hypha::Node` classes started by `hypha::runNode`:

- `hypha_sensor_source` is a rate node. Its one cycle runs at `tick_hz`, and each step sends the
  IMU sample, every `tf_every_ticks`-th step the `/tf` message, and every `cloud_every_ticks`-th
  step a point cloud. It sends a synthetic IMU, LiDAR and odometry stream.
- `hypha_cloud_processor` is a node with no rate. Its step runs on each cloud (an `Arrivals`
  trigger) and on each ring of its bell. A worker thread takes each cloud from a bounded queue,
  computes its centroid, queues the result and rings the bell. The step sends the centroid of the
  cloud in the cloud's frame. It also counts the IMU samples (an `Arrivals` that does not trigger).
- `inc/sensor_pipeline_bounds.h` holds the payload bounds of the source's topics.

Both programs publish `~/state` and exit 78 for a missing or malformed parameter file or a missing
`[ports.*]` table; `startup_exit_code.cmake` checks the exit code. `sensor_pipeline_compare` and
`replay_check.sh` are the replay recipe: they replay a recorded fixture into the processor
on simulated time and compare two outputs by header stamp. The porting rules behind the code are in
[ros1-migration-guide.md §10](../../docs/ros1-migration-guide/application-node.md#10-porting-an-event-driven-node-a-node-with-a-bell).

| File | Holds |
|---|---|
| `src/sensor_source.cpp` | the source: one rate cycle at `tick_hz` sends every output |
| `src/cloud_processor.cpp` | the processor: step thread, hand-over queue, worker, result queue, bell |
| `startup_exit_code.cmake` | the start-up check: a missing or malformed parameter file, or no `[ports.*]` table, gives exit 78; ctest runs it for each node |
| `src/compare_by_stamp.cpp` | the comparison of two recordings by header stamp |
| `inc/sensor_pipeline_bounds.h` | the payload bounds of `imu`, `cloud` and `/tf`, passed as `hypha::maxPayloadDynamic()` |
| `config/source.toml`, `config/processor.toml` | the live parameters, and the `[ports.*]` tables of each node |
| `config/source_fixture.toml` | the source as it recorded the fixture |
| `config/processor_slow.toml` | the processor in slow mode |
| `fixture/sensor_inputs.mcap` | the recorded inputs, 98296 bytes |
| `replay_check.sh` | the recipe; ctest runs it as `sensor_pipeline_replay_check` |

## The numbers

| Stream | Live (`source.toml`) | Fixture (`source_fixture.toml`) |
|---|---|---|
| `/imu`, `sensor_msgs/Imu` | 400 Hz | 200 Hz |
| `/tf`, odom to base_link | 100 Hz | 100 Hz |
| `/lidar/points`, `sensor_msgs/PointCloud2` | 10 Hz, 16 x 1024 points, 262144 bytes of data | 10 Hz, 8 x 16 points, 2048 bytes of data |

A point is four `float32` fields: x, y, z, intensity (16 bytes). A cloud's header stamp
equals the stamp of the `/tf` message the source sends just before it, in the same tick.

## Build

`./build.sh --tests` builds the example in the repository's CMake tree (it is part of
`-DHYPHA_BUILD_EXAMPLES=ON`, the default). The programs are in
`build/examples/sensor_pipeline/`, and the tools in `target/release/hypha`.
Against an installed SDK the example builds as the others do:

```sh
cmake -S examples -B build/examples -DCMAKE_PREFIX_PATH=/path/to/installed/hypha
cmake --build build/examples
```

`sensor_pipeline_compare` links `hypha::testing_mcap`, the test-only MCAP reader; an SDK
built with `-DHYPHA_BUILD_TESTING_MCAP=OFF` has none, and then only the two programs build.
The programs themselves use the production API only.

## Run it live

From the repository root, in two terminals with the same `HYPHA_DOMAIN`:

```sh
HYPHA_DOMAIN=demo build/examples/sensor_pipeline/hypha_sensor_source examples/sensor_pipeline/config/source.toml
HYPHA_DOMAIN=demo build/examples/sensor_pipeline/hypha_cloud_processor examples/sensor_pipeline/config/processor.toml
```

Either may start first. `Ctrl-C` (SIGINT) or SIGTERM
stops each one; the processor then prints its `final` lines. A parameter key that nothing
read stops the processor with exit code 78 (`unread parameter(s): <key>`), as does a
missing or malformed parameter file, and a second argument stops it with exit code 2.

## Threads and ownership

The framework creates no thread ([execution-model.md §3](../../docs/execution-model.md#3-the-framework-creates-no-thread)).
The source has one thread, the one that calls `runNode`. The processor has two:

| Thread | Runs |
|---|---|
| the step thread (`runNode`) | `step()`: queues each cloud for the worker, sends the results the worker left, counts, prints the report |
| the worker (`CloudWorker`) | takes a cloud from the hand-over queue, computes its centroid, queues the result, `Bell::ring()` |

The rules the headers give, and how the code follows them:

- Only the step thread calls hypha. The worker does no I/O of its own here: it works on a copy of
  the cloud, never on a port. Its one hypha call is `Bell::ring()`, which any thread may call; it
  never blocks and returns an error when the node is gone.
- The bell is the worker's way to run the step. `setup()` creates it (`addBell()`, before the
  start), and `started()` starts the worker once `runNode` has checked that no parameter is
  unread. The worker owns a copy of the `Bell`.
- `Output<M>::send()` is for a step only, so a result that the worker computed waits in the
  result queue until the step sends it. A result that is still queued when the run stops is not
  sent; the `final` line counts it as `pending`.
- `failRun()` may be called from any thread, `requestStop()` too. The worker calls neither.

A step has one of three causes, and `CycleTime::atBell` tells a ring from the others:

| Step | Has | Does |
|---|---|---|
| a cloud arrived | one cloud in `clouds.samples()` | copies the cloud into the hand-over queue, sends the results that are ready, reports when due |
| the worker rang | no cloud, `atBell` true | sends the results that are ready, reports when due |
| no cloud and no ring for `report_period_ms` | no cloud, `atBell` false | reports (the bell's silence limit is `report_period_ms`) |

The hand-over is the example's `CloudQueue` (`handover_depth` clouds): a mutex, a
`std::deque` and a `std::condition_variable_any` that waits on the node's `stopToken()`. The
step thread never waits on it: when it is full, the oldest cloud is dropped and counted
(`dropped()`, a warning in the log). The way back is the `ResultQueue`: at most 16 results, the
`perStep()` bound of the `centroid` output, and the oldest result is dropped and counted when
it is full. At SIGINT or SIGTERM `runNode` stops the token before
the application's destructor runs; the worker's `pop()` returns what is queued, then empty,
and the destructor joins it before the ports are destroyed. The worker's
pauses wait on the same token, so the stop ends them. Hypha-playground's
`ports/hypha_companions` has a general one, `hypha::Handover<Kinds...>`.

## Diagnostics

The step prints three lines every `report_period_ms` (500 ms) of step time, and the destructor
prints them once more at exit with `final` in place of `report`:

```text
report t=<s> imu received=<n> missing=<n> overflow=<n> not_newer=<n> invalid_frame=<n> corrupt_payload=<n> schema_mismatch=<n> loan_budget=<n> loan_held=<n> loan_refused=<n>
report t=<s> cloud received=<n> missing=<n> overflow=<n> ... (the same fields)
report t=<s> node steps=<n> handover_dropped=<n> result_dropped=<n> processed=<n> published=<n> pending=<n> bad_cloud=<n>
```

- `t` is framework time, `hypha::now()`: host UTC live, the replayed `/clock` under
  simulated time.
- `received` of `cloud` counts the clouds the step took. `received` of `imu` is `received()` of
  its port. `missing` is `loss.sequence` of the port's `state()`: frames lost before the port read
  them, so a queue overflow. `overflow` is `loss.overflow`: samples the port's history overwrote
  before a step read them. The other fields are `state().transport`, a `hypha::InputTransport`
  ([cpp-api.md §7](../../docs/cpp-api/qos.md#7-queues-and-payload-bounds)). A port's state is not
  readable after the run, so the input lines show the state of the last step.
- `steps` counts the steps of the node.
- `handover_dropped` counts the clouds the hand-over queue dropped. `result_dropped` counts the
  results the result queue dropped.
- `processed` counts the clouds the worker finished; `bad_cloud` of them had no centroid.
  `published` counts the centroids the step sent. `pending` is the results still queued: at
  `final` it is the results the run stopped before sending.
- A refused send is not a counter: a step whose `send()` fails fails the run (exit 70).

Normal mode (`processor.toml`). `missing`, `overflow`, `handover_dropped`, `result_dropped`,
`pending` and `bad_cloud` stay at 0, and `published` equals `processed`, the clouds received. A live
run of 5 s with the source at its default rates: `imu received=2088 missing=0`, `cloud received=53
missing=0`, `handover_dropped=0 processed=53 published=53`. The `steps` are about twice the clouds:
one for each cloud and one for each ring.

Slow mode (`processor_slow.toml`, `[slow] enabled = true`). The worker waits
`worker_delay_ms` (300 ms) per cloud, three cloud periods, and each report blocks
the step thread for `stall_ms` (1500 ms). `imu missing`, `cloud missing` and
`handover_dropped` grow; `published` stays below `cloud received`. The framework also warns
that the input's samples were copied to free a slot. The IMU port queues 200 samples,
0.5 s at 400 Hz, so a stall of 1.5 s loses samples. A run of 5 s live:

```text
final t=1797373177.408 imu received=201 missing=404 overflow=0 ...
final t=1797373177.408 cloud received=3 missing=7 overflow=0 ...
final t=1797373177.408 node steps=6 handover_dropped=0 result_dropped=0 processed=3 published=2 pending=1 bad_cloud=0
```

## Payload bounds and start order

`sensor_pipeline_bounds.h` bounds an `imu` sample to 512 bytes, a cloud to 270000 bytes and
a `/tf` message to 16384 bytes, each as `maxPayloadDynamic()` of the source's `Output`; the
processor bounds `centroid` to 256 bytes. A subscriber
may open a topic before its publisher, so the source, the processor and a player may start
in any order. The processor's `imu` port queues 200 samples (`perStep(200)`), the
`queue_size` of the ROS node; its `cloud` port has the default 8. Both are `unsupervised`: the
processor does not judge their age. `replay_check.sh` starts the processor first, so its
subscribers are ready before the player sends.

## The replay recipe

`replay_check.sh` replays `fixture/sensor_inputs.mcap` into the processor twice and
records the processor's output each time. It needs nothing installed:

```sh
./build.sh --tests
examples/sensor_pipeline/replay_check.sh          # or: ctest --test-dir build -R sensor_pipeline
```

One replay, as the script runs it:

The script runs every process in the replay lockstep, the default, so the player waits
for the recorder.

1. The processor first, on simulated time:
   `HYPHA_USE_SIM_TIME=1 hypha_cloud_processor config/processor.toml`. The script waits
   for its line `cloud_processor: ready`. Its subscribers are then ready.
2. The recorder, on the output only:
   `hypha record --sync --topics /cloud_processor/centroid --compression none -o run_a.mcap`.
   The script waits for its line `Following`. With `--sync` the recorder takes part in
   the replay: it holds each chunk until it is written
   ([tools.md](../../docs/tools/recording.md#hypha-record--capture-to-mcap)).
3. The player, in the foreground, with the input topics only:
   `hypha play --input fixture/sensor_inputs.mcap --clock --rate 1 --settle 0.5 --nodes hypha_record --topics /imu /lidar/points`.
   `--clock` publishes `/clock` from the recording's time, and every replayed frame
   carries its recorded time; the payload, and so each header stamp, is replayed
   unchanged. `--nodes hypha_record` makes the start wait for the recorder, and the
   player waits for it at every chunk. The processor's cycle steps in the replay lockstep, on
   each cloud; its worker thread and its bell do not (below).
4. SIGTERM to the processor, which prints its `final` lines, then SIGTERM to the
   recorder, which finishes its file.

The script then checks:

- each normal run accounts for every cloud it received: processed or dropped at the
  hand-over, every processed cloud published or still pending, none dropped from the result
  queue or bad;
- the two normal runs match: when neither lost a cloud, every centroid pairs by stamp
  (`sensor_pipeline_compare compare run_a.mcap run_b.mcap /cloud_processor/centroid
  1e-9`, the fixture's 39 on a quiet host); otherwise every centroid both runs published
  is the same (`sensor_pipeline_compare common`). The replay does not pace the
  worker, so a loaded host can make the hand-over drop a cloud.

It stops only the processes it started, uses its own domain `sp_<pid>`, and at the end
removes only that domain's files in `/dev/shm` (`/tmp` on macOS), after `lsof` shows
that no process holds them. The script takes about 10 s; ctest gives it 120 s.

The output of one run, shortened:

```text
replay_check: run_a: hypha play --clock --rate 1 --nodes hypha_record
hypha play: effective rate 0.99x: 4.000 s of data in 4.037 s; set by --rate 1.00x
final t=1795038798.954 imu received=780 missing=0 overflow=0 not_newer=0 ...
final t=1795038798.954 cloud received=39 missing=0 overflow=0 not_newer=0 ...
final t=1795038798.954 node steps=78 handover_dropped=0 result_dropped=0 processed=39 published=39 pending=0 bad_cloud=0
compare: 39 messages of /cloud_processor/centroid match by stamp; largest difference 0 m, tolerance 1e-09 m
replay_check: passed
```

What the lines show:

- Source stamps: `t` is the replayed time, a time of the recording, and the compared
  stamps are those of the recorded clouds. A centroid carries its cloud's
  `header.stamp`, never the host time.
- Loss: none on a quiet host at `--rate 1`: the processor keeps up. Nothing waits
  for the worker, so a stalled worker loses clouds at the hand-over as it does live.

### What the replay paces

The recorder, and the processor's cycle. The cycle is triggered, so each cloud steps in the
replay lockstep ([execution-model.md §6.6](../../docs/execution-model/cycles.md)), and the
player waits for it. The worker thread and the bell are not paced: a bell is not
recorded, and the worker answers when it has finished, whatever the replayed clock says. A
result is therefore sent in a later step than its cloud, on the replayed clock of that step.
The centroid carries its cloud's `header.stamp`, never the step's time, so the comparison by
stamp holds, and two runs match when the worker keeps up, which `--rate 1` leaves room for. A
node that needs a deterministic replay at any rate does its work in the step.

### Compare against a ROS golden

The comparison of two hypha runs shows that the node is deterministic on one fixture.
To compare with the ROS node:

1. Record the ROS node's inputs and its output in one bag, and convert it:
   `mcap convert golden.bag golden.mcap` (Step 6 of the migration guide).
2. Use the bag's inputs as the fixture: `replay_check.sh --fixture golden.mcap` replays
   only the input topics, so the golden output never reaches the live output topic.
3. Compare one hypha output with the golden, by stamp. When the ROS node published under
   another name, give it last:
   `sensor_pipeline_compare compare golden.mcap run_a.mcap /cloud_processor/centroid 1e-6 /locator/centroid`.

The program pairs the messages in stamp order and fails on the first stamp, frame or
coordinate that differs beyond the tolerance, and on a different count, printing the
stamp:

```text
compare: message 0: the stamps differ
compare: expected stamp 1795038795.035044277
compare: actual   stamp 1795038797.335266161
```

Exit codes: 0 match, 1 differ, 2 a file or topic that cannot be read. Choose the
tolerance from the ROS node's own arithmetic; two hypha runs differ by 0 m.

## Re-record the fixture

From the repository root, after `./build.sh`:

```sh
export HYPHA_DOMAIN=fixture
target/release/hypha record --topics /imu /lidar/points /tf --compression zstd \
    -o examples/sensor_pipeline/fixture/sensor_inputs.mcap &
# when the recorder prints "Following":
build/examples/sensor_pipeline/hypha_sensor_source examples/sensor_pipeline/config/source_fixture.toml
# the source stops after 4.4 s (880 ticks, 44 clouds); then stop the recorder:
kill -INT %1
```

The recorder follows a topic once its publisher exists, so it misses the first samples:
the committed file holds 796 `/imu`, 397 `/tf` and 39 `/lidar/points` messages, 4.5 s of
data, and 1 `/tf_static` of the source before #550, which the replay does not play. `replay_check.sh` reads the cloud count from the file, so a new
recording needs no edit of the script.
