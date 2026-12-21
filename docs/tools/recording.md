# Command-line tools: recording and replay

Part of [Command-line tools](../tools.md).

## Recording and replay

### `hypha record` — capture to MCAP

```text
hypha record [--topics <pattern>...]
           [--output <file.mcap>] [--compression <lz4|zstd|none>]
           [--sync] [--nodes <name>...]
           [--ring <s> [--after <s>] [--ring-memory <MiB>] [--trigger-topic <topic>...]]
```

It follows every topic that matches a `--topics` name or pattern (`*` is one segment, a trailing `**`
the rest; default `**`) and writes an MCAP file with chunk compression `lz4` (default), `zstd` or `none`.
Each topic's schema is recorded with the data, so a recording decodes later without the node that sent
it. The recorder writes no `hypha.qos.*` channel metadata; the player ignores those keys in an older
recording.

Losses without `--sync`: the recorder is an ordinary subscriber with the default queue of 32 samples
on each topic. When a
topic overruns that queue, its oldest samples are lost; the subscriber counts the missed sequence numbers,
so a loss is not a sample the recorder dropped.

- Every 10 s and at the end it reads each topic's cumulative count, and when it grew prints `hypha record:
  <topic>: <n> samples lost: ...` on standard error, naming the remedy (`--sync` beside `hypha play
  --clock`).
- Under `Recorded messages:` it lists each such topic as `  <topic> lost <n> samples` and exits 1: the
  recording is incomplete.
- A sample that cannot be recorded is dropped with one warning per topic. That is not a loss and does not
  change the exit code.
- To record a fast topic completely, run `hypha record --sync` beside `hypha play --clock`.

`--sync` makes the recorder a participant of a `/clock` replay (`replay-flow-control.md` §6.3).

- It reports under the node name `hypha_record` (the name `hypha play --nodes` takes), so one runs per
  domain. It holds each chunk until it is written, so the recording holds every output of the replay.
- It stops with an error when a followed topic loses a sample in one chunk, or a sample cannot be
  recorded. The recording is then finished, and the player stops naming the recorder. Lower `hypha play
  --chunk` when a topic bursts more than 32 samples in one chunk.
- `--nodes <name>...` (needs `--sync`) makes the first chunk wait until each named node has reported, so
  none is missed. Without it, the first chunk may be acknowledged before a slow node is heard.
- The recorder announces itself to the player, and with `--topics` it answers no chunk before every topic
  named without a wildcard has a publisher, so any start order of player, recorder and nodes records every
  output.

`--ring <s>` keeps the newest seconds of frames in memory and writes them only on a trigger, so a fault
can be seen and replayed without recording the whole stack all the time.

- Triggers: `SIGUSR1` (the recorder prints its process id), or a sample of a `--trigger-topic`. A trigger
  topic is followed even when `--topics` does not match it.
- The trigger's time `T` is the framework send stamp of the newest frame received when it came, so a
  ring on a replay follows the replayed timeline. A trigger before any frame writes nothing and says so.
- Each trigger writes `<output stem>_<n>.mcap`, `n` from 1, with every kept frame stamped from
  `T - ring` to `T + --after` (default 0 s). The file is written once a frame stamped after
  `T + --after` arrives, or at the stop, which cuts the window short and says so.
- A trigger while a window is open is merged into it and counted: `<n> more trigger(s) fell into this
  window`.
- `--ring-memory` (default 512 MiB) bounds the payload held. A frame it pushes out of an open window is
  counted, named under the file, and makes the exit code 1.
- A frame without a framework send stamp cannot be placed in time and is not kept; the count is printed
  at the end. `--ring` does not combine with `--sync`. A window file replays under `hypha play`.

Times: MCAP `log_time` and `publish_time` are both the frame's framework send stamp, in nanoseconds
since 1970-01-01: the time its publisher gave it. On host time that is the sender's UTC (a cycle output
carries its step's time, the wall time when the step started, not its trigger sample's stamp); in a
simulated-time replay it is the replayed timeline. A vehicle recording replayed in simulation and
recorded again therefore keeps the vehicle's times: inputs exactly, cycle outputs as their simulated step
time, which differs from the vehicle's by the vehicle step's wake-up delay. A recording of a looping replay holds each pass with the same times, in
receive order; replay one pass with `--start-utc`/`--end-utc`. A pass that starts after the recording does first sends the last `/tf_static` before its start, stamped at the start, since a recording holds it once. Payload sensor stamps are unchanged.

A frame sent before the first `/clock` by a node on simulated time (a latched `/map` sent at start)
has no framework stamp. An observing recorder holds such frames, up to 64 MiB of payload, and writes them
at the stamp of the first frame that has one, before that frame, in arrival order. That stamp is the
recording's start on the framework timeline: a replay publishes them first, and a `McapReplay` delivers
them in the first step. Name `/clock` in `--topics` (or record `**`) so that the first stamp is the first
`/clock`; otherwise it is the first frame of any recorded topic. Frames that no stamp ever follows are not
written: one warning per stream at the end, `no frame with a framework send time was recorded`. A `--sync`
recording holds nothing: a frame without a stamp fails it, since a chunk must hold every frame.

One channel per stream. The recorder follows streams, not names.

- A topic with two types, or two versions, is two MCAP channels of one topic, each with its stream's
  schema and its `md5sum` metadata. A stream that joins later (a second version during a migration) is
  recorded from when it was followed, and the recording says how much it sent before ("What a late stream
  sent before it was followed", above). The recorder says `hypha record: following <n> more stream(s), <m>
  in all` on standard error.
- With several channels the MCAP library writes its
  summary records in hash-map order, so runs differ in record order, not content.
- Counts under `Recorded messages:` and loss lines are per stream: `<topic> [<type> (<md5 start>)]` for a
  topic of several streams, `<topic>` for one.
- Under `--sync` a second stream is no failure, since each stream is its own channel: the recorder follows
  a stream that came before a chunk's data before it answers the chunk. A stream that appears during a
  chunk is followed when the chunk is answered, so its first samples are missing: `--sync` fails, naming
  the stream and the count. A stream that refuses the recorder's subscription (it holds its 64
  subscribers) fails a `--sync` recording at once, naming stream and limit; without `--sync` the
  recorder says so on standard error and records its other streams.
- By name: `--topics <name>` and `--sync`'s wait for "every `--topics` entry has a publisher" are met by a
  stream of any schema.
- A sample that cannot be recorded (schema unresolved, no framework stamp in a `--sync` recording) is dropped and reported once
  per stream, and fails a `--sync` recording. The recorder never silently writes a stream without a
  definition.

### `hypha play` — replay a recording

```text
hypha play [--input <file.mcap>] [--rate <factor|max>] [--loop] [--clock]
           [--nodes <name>...] [--settle <s>] [--chunk <ms>] [--timeout <s>]
           [--topics <t>...] [--start-utc <timestamp>] [--end-utc <timestamp>]
```

It replays in recorded timestamp order, paced on the recording's timeline scaled by `--rate` (a factor,
or `max` for no pacing). Every replayed topic notifies, so a callback subscriber wakes per sample.

- Start order: every topic has one shape (cpp-api.md §7), so player and nodes start in any order. Each
  subscriber keeps its own queue, independent of a node's per-step budget and of the player.
- Several streams: two channels of one topic (two types or versions) replay on two streams: one
  publisher per topic and MD5 (two channels of one MD5 share it), so a typed subscriber receives exactly
  its version's frames, in order. Under `--clock` chunk and queue rules count each stream alone: a chunk
  is split before the message that would overflow the smallest subscriber queue of its stream (`hypha
  play: chunks shortened on '<topic>' [<type> (<md5 start>)]`), and published counts are per stream. By
  name, on the cautious side: `--topics` selects every stream of a name; the recording's own `/clock` is
  skipped under `--clock` whatever its schema; `/clock` already published by any process, and a replayed
  name another process publishes in any schema, are refused or reported as below.
- Start checks. A topic that cannot be published (a type with no resolvable MD5, a refused publisher)
  refuses the start: each is listed on standard output as `'<topic>' cannot be published: <reason>`,
  nothing is published, and the player exits 1. A replayed topic another process already publishes is
  reported once on standard error, `hypha play: <topic> already has a live publisher; replayed data will
  mix with it`, and the replay goes on; this check runs once, at start.
- Read errors. A read error stops the replay where it occurs and exits 1, naming the recording and,
  when the reader gives one, the file offset of the chunk it was reading. A recording that cannot be read
  in full does not open.
- Complete files only: the player maps the file into memory, so never replay a recording `hypha
  record` is still writing, and let nothing change or truncate a file during a replay.
- No skipping. Every message is published; a replay that cannot keep its schedule runs late, and the
  effective-rate line says what set the rate (`replay-flow-control.md` §6.2). The player serves its
  executor while it waits, so the schema records (republished as hypha schema servers) answer through the
  replay, and late subscribers and the ROS 1 bridge resolve each frame.

`--clock` also publishes `/clock`, so nodes started with `HYPHA_USE_SIM_TIME=1` follow the
recording's time. One player per domain: it refuses to start while another process publishes `/clock`
(a ROS clock bridged onto the bus counts).

- Chunks: the player sends the recording in chunks of `--chunk <ms>` of data time (default 100): the
  chunk's messages, then `/clock` for its end, then a wait until every participant reported on
  `/clock_progress` that it ran that chunk's deadlines. A participant is a node that publishes progress,
  or a `hypha record --sync` recorder.
- Start. `--settle <s>` (default 2) starts the replay once no new node has reported for that long.
  `--nodes <name>...` adds required nodes: the start waits for them too and fails after 30 s if one is
  missing. Unnamed nodes that report take part too. A wait over 1 s prints the awaited nodes.
- Stalls: a participant whose clock does not rise for `--timeout <s>` (default 5), quiet or not, stops
  the replay with exit 1, and the error names every awaited node and what it did
  (`replay-flow-control.md` §6.1).
- Pacing: `--rate` paces each message on the wall clock; `max` waits only for the participants. A
  report wakes the player at once (no fixed poll); an unanswered `/clock` is resent every 200 ms.
  In the lockstep, a barrier that ends after its chunk was due moves the schedule to that moment: the
  wait shows as a pause, and the next chunks go out at `--rate`, not faster. An open-loop playback
  catches up instead, since its nodes follow the schedule.
- Loop and restart: `--loop` and the restart key start a pass again from the window's start, which
  sends `/clock` back and restarts the participants: no node rewinds in place. The player sends the first
  `/clock` value once, waits until every participant has left the bus (a C++ node on `hypha::runNode`
  builds its node and application again in the same process), reopens its publishers, and waits for the same
  participants to rejoin before sending data. A `--sync` recorder stays through it. A participant still on
  the bus, or not rejoined after 30 s, stops the replay; a node with its own `main`, or a Rust node, does
  not restart itself (`replay-flow-control.md` §4.4).
- Effective rate: at the end the player prints the data time over the wall time and the participant
  that set it: `effective rate 0.98x: 12.300 s of data in 12.550 s; set by '<node>' (last to answer
  ...)`, or says that `--rate` set it.

A time window: to investigate a report at 12:00 UTC, select a surrounding window:

```sh
hypha play --input incident.mcap --clock \
  --start-utc 2026-10-08T11:59:30Z --end-utc 2026-10-08T12:00:30Z
```

Start is inclusive, end exclusive. Timestamps need `Z` or an explicit offset; offsets are normalized to
UTC. The reader uses the MCAP index to select the window. An MCAP viewer such as Foxglove Studio can also
search a recording by UTC. With `--clock`, playback starts `/clock` at the selected UTC start, advances it
at each chunk boundary, and sets each message's UTC before publishing its payload. Recorded `/clock`
payloads are left out so they cannot replace that timeline. Select enough data before the incident to
initialize application state, with the required input topics. Payload bytes are preserved.

Two modes, one rule. For a system rerun, start the nodes with `HYPHA_USE_SIM_TIME=1`. The
deterministic lockstep is the default. For a playback that waits for no node, set
`HYPHA_OPEN_LOOP=1` for the whole launch.

- With `HYPHA_OPEN_LOOP=1` the replay is an open-loop playback like `ros2 bag play`. With
  `--clock` the player prints `hypha play: open loop: /clock and the data follow --rate, and no
  node is waited for (HYPHA_OPEN_LOOP=1); without it the whole launch plays in the lockstep`,
  publishes each chunk on the `--rate` schedule and `/clock` once per boundary, and reads no `/clock_progress`: no start barrier, no
  acknowledgement, no resend, no chunk split for a subscriber queue, no wait for a restart after
  `--loop`.
- `--rate max` is refused in the open loop, since nothing would pace it, and so are `--nodes`, `--settle`
  and `--timeout`. The nodes follow `/clock` and warn of a lost sample instead of failing; a node is still
  built again when `/clock` goes back. The result depends on the host and its load, as a ROS playback's does
  (`replay-flow-control.md` §4.6).
- Any value other than `1`, `true`, `0` or `false` refuses the start.

What a node sees. Every frame carries its recorded time as its framework send stamp
(`framework_sent_nanos`), `/clock` included, so a subscriber sees the recording's time. `/clock = T`
goes out only after every message stamped at or before T, and the player waits until every participant
ran the deadlines up to T; the rule and its one exception (the first instant of a pass) are in
`replay-flow-control.md` §4.3.

A cycle node on simulated time replays faithfully at any `--rate` the host keeps up with: its steps run
on the recording's deadlines, with the samples recorded before each, and ages are in recorded time. A
step that loses a queued sample (transport overflow or history eviction) fails with `SequenceGap` and
logs `replay not faithful`. A node drains its inputs on every `/clock`, so a queue holds one chunk, which
the player splits to fit. A queued input needs a `perStep` of at least the cycle's period times the
topic's rate; a `Latest` input on a topic only the player publishes needs nothing more
(`replay-flow-control.md` §6.7). Another publisher on the topic is not split into chunks, and one that
keeps sending while the node drains can leave samples queued after the node's report. Rules:
execution-model.md section 11.1.

Observers, such as a recorder or the bridge, are not waited for: a message sent before one connects is
lost to it.

Keys while playing: pause (`<Space>`), step one chunk (`<s>`), speed up and slow down (`<+>`, `<->`),
restart (`<r>`), quit (`<q>`). Keys and the progress line need a terminal on stdin and stdout in the
foreground process group. As a background job or a `hypha launch` unit the player takes no keys and
prints plain lines.

### `hypha convert` — a ROS 2 bag into a recording

Turns a ROS 2 bag in rosbag2's SQLite storage (`.db3`) into an MCAP recording that `hypha play` replays,
without ROS (#46). Uncompress a `.db3.zstd` bag with `zstd -d` first.

```bash
hypha convert run.db3 -o run.mcap --msg-path <dir>    # every topic it has a definition for
hypha convert run.db3 -o run.mcap --topic /imu --topic /lidar/points --xyzirc /lidar/points
```

- Serialization: each topic's CDR messages become ROS 1 serialization through its type's ROS 1
  definition, which the recording carries with its MD5, as `hypha record` writes them. Bags recorded
  before rosbag2 embedded definitions hold none, so definitions come from the message paths: each
  `--msg-path` in order, then the SDK's `share/hypha/msg`. A path holds `<package>/<Name>.msg` or
  `<package>/msg/<Name>.msg`.
- ROS 2 types: `std_msgs/Header` has no `seq` in ROS 2, so the converter writes the message's index
  on its topic. `builtin_interfaces/Time` becomes `time`, and a negative second fails the conversion
  (ROS 1 `time` is unsigned); `Duration` becomes `duration`.
- Times: a message's log and publish time is the bag's receive time.
- Left out: a topic with no definition for its type, or not CDR, is left out and listed with its
  reason; one named with `--topic` fails the conversion instead. A message that does not decode fails it,
  naming topic and message.
- Point layouts: `--xyzirc <topic>` rewrites an XYZI `sensor_msgs/PointCloud2` (four `float32`) into
  the XYZIRC Autoware 2.1.0 reads: `intensity` and `return_type` as `uint8`, `channel` as `uint16`, still
  16 bytes a point. Intensities are rounded and held to 0 to 255, return type and channel are 0, and
  `row_step` is recomputed. The tool reports the highest intensity seen; if every intensity rounds to 0,
  it says the recording holds no intensity on that scale.
