# Command-line tools: testing and measuring

Part of [Command-line tools](../tools.md).

## Testing communication

### `hypha intercept` — rewrite fields between a producer and its consumers

```text
hypha intercept [--name <backend>] [--config <path>]    defaults: default, ./intercept.toml
```

A headless man-in-the-middle relay. Each interception reads its `input` topic, rewrites fields of each
frame, and publishes the result on its `output` topic under the input's type identity (`data_type`,
`md5`, definition), keeping the producer's framework send time. It needs no generated type: the schema
is resolved from the producer at run time. Point the consumers at `output`, or the producer at `input`, to
put the relay between them. The backend runs as node `hypha_intercept_<backend>`, with or without a
connected `hypha top`; the Intercept tab is a frontend for it. Inputs wake the relay on each sample.

The config file holds the desired state. The backend reloads it on change; `hypha top` writes it
atomically (temporary file, then rename). All values are text, parsed against the field type when
applied, so the file does not depend on a schema:

```toml
revision = 7                       # bumped by every writer; echoed once applied

[[interception]]
name   = "battery"                 # unique, [a-z0-9_]+
input  = "/battery/raw"
output = "/battery"
armed  = true                      # false = bypass: forward unchanged (default true)

[interception.overrides]
"cells[2].voltage" = { value = "0.0" }
"status"           = { set = "0x0002", clear = "0x0008" }   # either defaults to "0"
"serial_number"    = { value = "ZZZ\\x00" }                 # \xNN and \\ escapes
```

- Paths are `a.b`, `arr[3].c` and `data[2]`. Integers take decimal, `0x` or `0b`, with an optional `-`;
  `time` and `duration` take `sec.fraction`.
- A string override may lengthen the message: the output payload grows. No override changes an array
  length, and byte arrays (`uint8[]`, `byte[]`, `char[]`) cannot be overridden.
- A config that does not parse, or holds an invalid or duplicate name, an interception that reads its own
  output, two interceptions writing one output, or an override that does not parse, is not applied: the
  previous one stays, and `config_error` says why.

The applied state is a latched `std_msgs/String` on `/hypha/intercept/<backend>/state`, published on
every change and at least every 500 ms. Its `data` is a TOML document:

```toml
backend = "bench"
config_path = "/abs/path/intercept.toml"
applied_revision = 7
config_error = ""                  # non-empty: the last load failed

[[interception]]
name = "battery"
state = "live"                     # resolving | live | schema_changed | error
data_type = "sensor_msgs/BatteryState"
received = 50412                   # frames read
modified = 50410                   # frames with an override written
published = 50412
patch_failed = 0                   # frames with an override that could not be written
unresolved_dropped = 0             # frames before the schema resolved
last_error = ""
```

Nothing is invented and nothing is hidden:

- Frames that arrive before the input's schema resolves cannot be republished; they are dropped and
  counted.
- A frame whose payload does not match the schema is forwarded unchanged and counted in `patch_failed`.
- An override whose path one message lacks (`cells[5]` when `cells` has three elements) fails that path
  only; the other overrides apply.
- When the producer restarts with another schema, the interception stops forwarding (`schema_changed`)
  rather than patch at stale offsets. Any later change of the file rebuilds a stopped interception on the
  current schema (in `hypha top`, press `a` twice).

## Measuring the framework

### `hypha load` — latency, loss and memory under a defined load

```sh
hypha load examples/load/smoke.toml --report smoke.json [--recording smoke.mcap]
```

A workload file names worker processes, the topics each publishes and subscribes to, the run's times,
the recorder and the pass limits. `hypha load` starts one worker per `[[process]]` (this executable in a
hidden worker mode), leads them through the run, samples their memory, writes one JSON report and prints a
short summary.

- Workers are ordinary bus nodes, `load_<process>`, so the workload decides which publishers and
  subscribers share a process. They use the Rust SDK; the runtime below the C ABI is the one a C++ node
  uses, and the thin C++ layer is not in the measured path.
- Domain: the run uses its own domain, `load_<pid>` (`<HYPHA_DOMAIN>_ld<pid>` if the caller set
  one), so it cannot touch a running stack. It removes that domain's shared memory at the end and names a
  domain it had to keep.
- A killed coordinator: SIGKILL to the coordinator ends no child. On Linux each worker and the
  recorder get SIGTERM from the parent-death signal, and a worker also stops when its stdin closes; on
  macOS the recorder keeps running. Stop it by the pid the coordinator printed (`hypha load: the recorder
  runs as pid N`), then run `hypha clean --domain load_`.

Exit codes:

- `0`: every limit passed. `1`: a limit failed.
- `70`: the run itself failed: an invalid command line or workload, a worker that died, a worker silent
  for more than three sample intervals (at least 10 s), a start-up or end phase over 30 s, an interrupt,
  or a recorder that died, was ended by a signal, exited with a code other than 0 or 1, or left an
  unreadable recording.
- `hypha record` exits 1 when it lost samples. With a readable recording that is no failed run: the
  limit `max_unrecorded` judges the loss, and the report's `recorder.exit_code` says how it ended.

The report path is removed at the start, and the report is written beside it and renamed into place, so
the path holds this run's whole report or nothing. A failed run still writes its report when it can, with
`"outcome": "run_failed"` and the reason; an invalid workload writes none. The summary prints after the
report is written; if the report cannot be written, it prints `hypha load: RUN FAILED` and exits 70.

#### Workload

| Key | Required | Meaning |
|---|---|---|
| `[run] duration_s`, `warmup_s`, `cooldown_s` | yes | The measuring window; the time before it that no statistic counts; the time after it in which publishers keep sending, so a lost last frame of the window shows as a gap |
| `[run] sample_interval_s` | yes | The period of the time series and of the workers' heartbeat |
| `[recorder] enabled`, `compression` | no (off, `lz4`) | A real `hypha record` child that records every topic of the run |
| `[[process]] name` | yes | A worker, `[a-z][a-z0-9_]*`; `recorder` is the report's name for the recorder and is refused |
| `[[topic]] name`, `bytes`, `rate_hz`, `publisher`, `subscribers` | yes | One topic: message size (at least 20 bytes, the probe header), rate (messages per second, or `"max"` for back to back), publishing process, subscribers |
| `[[topic]] burst = { count, every_s }` | no (none) | `count` extra messages back to back every `every_s` seconds |
| subscriber `process` | yes | The process it runs in |
| subscriber `depth`, `work_us` | no (0, 0) | Queue depth (0: the default, 32; at most 256), and busy work per sample, to make a slow reader |
| subscriber `limits` | no (the run's) | Its own limits, replacing those of `[limits]` |

- Refused: an unknown key, a process with nothing to do, a topic with two subscribers in one process, and
  a topic with more than 64 subscribers counting the recorder (a topic admits 64 subscribers).
- A process is refused when 8 samples of each of its subscribers, times their `work_us`, reach the
  heartbeat bound: one `WaitSet` turn would hold its heartbeat, and the message names both numbers. A slow reader shares
  its process's `WaitSet` and holds up every other callback there, so give it a process of its own.
- Each message is a `hypha_load/Probe` (`uint64 sent_nanos`, `uint64 sequence`, `uint8[] fill`), so a
  recording of the run decodes like any other.

#### Limits

Every key is optional; an absent key is not checked. A limit whose value was not measured fails.

| Key | Checked on | Fails when |
|---|---|---|
| `latency_p99_us` | each subscriber | the 99th percentile over the window exceeds it |
| `max_interval_latency_p99_us` | each subscriber | the 99th percentile of any one sample interval of the window exceeds it, taken from every interval as it ends |
| `max_loss` | each subscriber | frames lost exceed it: the framework's missing sequences from the window's start to the stop (cool-down included), or the window's messages not received if that is more. A window message still queued at the stop counts as lost |
| `loss_accounted` | each subscriber | the framework's missing-sequence count differs from the harness's own count of skipped probe sequences, or a probe came out of order or was no probe; it reports that difference plus those probes, against a limit of 0 |
| `max_refused_publishes` | each publisher | more publishes than this were refused over the run |
| `max_publish_call_us` | each publisher | the window's longest publish call exceeds it |
| `max_missed_periods` | each periodic publisher | more of the window's deadlines than this were missed; a `"max"` topic has no periods and no result |
| `max_unrecorded` | each topic | more of the messages the run sent than this are missing from the recording; without the recorder it is not measured and fails |
| `max_rss_growth_bytes` | each process | its largest resident memory from the window's start to the end of publishing exceeds that at the window's start by more |
| `max_shm_growth_bytes` | the domain | its written shared memory grows by more over the same span |

#### How it measures

- Latency is send call to callback entry. The publisher reads `CLOCK_MONOTONIC` just before its
  publish call and writes it into the probe; the subscriber's `WaitSet` callback reads the same clock
  first. All processes of a host share that clock, and it never steps. A histogram of 3,776 fixed
  log-linear buckets (64 per power of two, at most 1/64 or about 1.6 % wide) keeps it; a quantile is its
  bucket's upper bound, clamped to the exact maximum, so it never reads low and at most about 1.6 % high.
  Each publisher also has a histogram of its publish call's duration.
- Loss is the subscriber's missing-sequence count (`RawSubscriber::counters`), read at the window's
  start and at the stop. Beside it the harness counts gaps in the probe's own sequence, and messages sent
  and received in the window by send stamp. A refused publish moves the probe's sequence like the
  framework's (the framework takes a sequence number for a publish its pool or send refused), so it is a
  gap for both.
- Missed periods: a publisher keeps absolute deadlines `start + k * period`. When it gets to send, it
  sends one message for the latest passed deadline and counts the earlier ones as missed, as a timer does;
  it does not catch up. A deadline counts when it lies in the window, whenever the publisher noticed it,
  including window deadlines never reached because publishing ended. A burst adds messages without
  deadlines of its own, but can make the next deadline late. A sleep that wakes a period late (a loaded
  host, macOS timer coalescing at 1 kHz) is a missed period of the host, not of the harness.
- Memory: the coordinator reads each process every sample interval. Linux gives `VmRSS` and
  `RssShmem` from `/proc/<pid>/status`, and the domain's written shared memory as the allocated blocks of
  its `/dev/shm` objects. macOS gives only the resident size from `ps`; the report marks shared-memory
  values `null` and says why under `not_measured`.
- The report holds the host (name, OS, kernel, CPUs, build profile, timer), the parsed workload and its MD5,
  the domain, each topic's publisher and subscriber results, each process's memory, the recorder's counts,
  a time series and every checked limit. The series keeps at most 512 points; when full, neighbouring
  points merge, keeping the larger values. Neither harness nor report grows with the run's length.

A latency figure is a property of the host that produced it: the report names the host, and the test
suite asserts no latency or speed (#64).

- The host's own timer: before it starts a worker, each run sleeps from deadline to deadline for 1 s at
  1 kHz and counts how late each wake-up came. No bus and no shared memory is involved, so this part of a
  latency or a missed period is the host's (scheduler, power states, timer coalescing) and not hypha's.
  `host.timer` holds it: the histogram of the lateness and the periods missed.
- `hypha load --timer-baseline <s>` measures only that, for `<s>` seconds, prints it and exits. Run it first
  on a new target, with the scheduling policy the nodes will have (for example under `chrt`).

#### The rated load

`examples/load/rated.toml` is the rated load of NFR-04 (46 topics, 72.5 MB/s, 9,960 messages/s, MB =
10^6 bytes) with the limits of NFR-03 (p99 below 500 µs, send call to callback entry) and NFR-04 (zero
loss for readers that keep pace, every loss accounted, no refused publish), and no missed period, so the
run offered the load it names. The requirement gives only totals; the file's per-topic split is
constructed, and `load_workload.rs` recomputes the totals from it.

```sh
./build.sh
scripts/rated-load.sh [report.json]    # default target/rated-load.json
```

The script runs `target/release/hypha` without building it and forwards the exit status of `hypha load`.
`scripts/qualify.sh` runs it after the C++ tests as the measurement `rated_load` of the qualification
report: failing limits turn nothing red, a failed run (exit 70, or no report) does, and no requirement
takes it as evidence.

A run counts for NFR-03 and NFR-04 only on the reference platform, which is not defined yet. Any other host is a development host, and its report
measures that host. Read it so:

- `host`: `os` and `os_release`, `arch` and `cpus` say which machine was measured. Other load on it (a
  running stack, a build) is not recorded and shows as latency and missed periods.
- `host.build`: `release` or `debug`. A debug build measures unoptimised code; its latency says nothing
  about a release.
- `not_measured`: what this host could not measure (on macOS the shared memory), each with its reason.
- A publisher's `missed_periods` above 0 means the rated load was not fully offered: that run's latency
  and loss belong to a lower load.

#### The overload run

`examples/load/overload.toml` is a sustained overload for NFR-05: a topic sent back to back to a slow
reader, a 1 MiB topic to a slower one, bursts into a short queue, and two 100 Hz control topics between
two processes that share nothing with the flood, for a 10 s warm-up and a 60 s window. Its limits are
counted or bounded facts, not speeds:

- `max_refused_publishes = 0`: a slow reader makes the publisher discard that reader's oldest sample and
  never empties its pool, so no publish is refused. A publish call cannot block; its duration is a speed
  and is not limited.
- `loss_accounted` on every subscriber, the flooded ones included, and `max_loss = 0` on the control
  readers, which keep pace (a queue of 32 at 100 Hz loses a sample only if its reader is not scheduled for
  320 ms).
- `max_rss_growth_bytes` per process and `max_shm_growth_bytes` for the domain, both 1 MiB: memory stays
  flat after the warm-up. Every publisher is bounded, the condition of NFR-05. The warm-up is long enough for every pool slot of every
  topic to be written once (the file's header has the arithmetic). The shared-memory limit is unverified on
  Linux.

`examples/load/isolation-latency.toml` is the same workload with a latency limit on the control topics
(p99 below 500 µs); `load_workload.rs` checks nothing else differs. Like the rated load, it measures the
host.

```sh
./build.sh
scripts/overload.sh overload [report.json]            # default target/overload.json
scripts/overload.sh isolation-latency [report.json]
```

`scripts/qualify.sh` runs both after the rated load, as the measurements `overload` and
`overload_latency`: failing limits turn nothing red, a failed run does. The overload run is no evidence of
NFR-05 until a Linux run confirms its limits; it then becomes the reference `run:overload`.

Only Linux measures written shared memory. On macOS that value is `null`, `not_measured` names it, and
`max_shm_growth_bytes` fails as not measured, so the run exits 1 by design there. Read the counted limits
from the report's `limits` list instead: every entry but `max_shm_growth_bytes` with `pass: true`. On
macOS resident memory includes shared pages, so `max_rss_growth_bytes` there also holds the shared memory a
process touched.
