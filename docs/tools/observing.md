# Command-line tools: observing the bus

Part of [Command-line tools](../tools.md).

## Observing the bus

### `hypha topic` — what is being published

```text
hypha topic list [-v]                     every topic of the bus, one line per type; -v: publishers and subscribers
hypha topic echo <topic> [-p] [--full] [--count <n>] [--type <type>] [--md5 <prefix>]
                                          print each message, decoded
hypha topic hz <topic> [--window <n>] [--type <type>] [--md5 <prefix>]
                                          publish rate of each stream
hypha topic delay <input> <output> [--window <n>]
                                          time from an input topic to an output topic
hypha topic bw <topic> [--type <type>] [--md5 <prefix>]
                                          bandwidth and mean message size of each stream
hypha topic pub <topic> ['<toml>'...] [--type <package/Name>] [--msg-path <dir>]... [--latched] [--rate <hz>] [--wait <s>]
                                          send a message given as TOML
hypha topic pool --payload <bytes> [--publishers <n>] [--subscribers <n>] [--depth <n>] [--loans <n>]
                                          what a publisher's pool reserves
```

`pub` sends one message and exits 0, as `ros2 topic pub --once` does (#413):
`hypha topic pub /initialpose 'header.frame_id = "map"' 'pose.pose.position.x = 3.0'`.

- The type and its definition come from a stream of the topic on the bus, a publisher's or a
  subscriber's. `--type` picks one when the streams name several; streams of two definitions are
  refused with both named. A topic with no such stream needs `--type`; its definition is read from
  the message paths: those of `--msg-path` in order, then the SDK's `share/hypha/msg`
  (`<package>/<Name>.msg` or `<package>/msg/<Name>.msg`).
- The message is TOML in the form of a `hypha service call` request (below). Several arguments are
  several lines. A field left out is zero, a header's `stamp` and `seq` included. Without a message
  it prints the type's template and sends nothing.
- It waits up to `--wait` seconds (default 1) for a subscriber before it sends. With none, it sends
  anyway.
- A one-shot sends on a latched publisher and holds it for 3 seconds, as `rostopic pub -1` does.
  A message that grows (one with a string or an array) lives in a segment of the publisher; a
  subscriber that has not mapped it when the publisher exits loses the sample. The hold lets a
  subscriber that is still starting get it too. When no subscriber came in that time, `pub` says on
  standard error that the message reached nobody.
- `--rate <hz>` sends again at that rate until SIGINT or SIGTERM.
- `--latched` sends on a latched publisher and holds it until SIGINT or SIGTERM, so a subscriber that
  joins later receives the message. A latched message lives as long as its publisher: once `pub`
  ends, a later subscriber gets nothing.
- It exits 1 for a type it cannot find, a message that does not fit the type, or a refused send.

`pool` joins no bus. It prints the slots, slot size and shared memory of a publisher whose
messages are at most `--payload` serialized bytes under a policy of these limits (an omitted limit is
the `default` policy's: 8, 16, 32), from the rule the transport sizes with. `hypha topic pool
--payload 5038896 --publishers 1 --subscribers 2 --depth 2` is a 5 MP mono8 camera on
the `imageQos` of `sensor_msgs/Image`: 23 samples of 5039000 bytes, 115897000 bytes (cpp-api.md §7.1).

`list` reads the transport's service listing once and returns; it listens to nothing.

- A topic is listed once a publisher, or a subscriber that declared its policy, opened it, sent or
  not, so a node with silent topics shows them.
- A line names the topic and type, `/odom  [nav_msgs/Odometry]`. A topic with two types, or two
  versions of one, is two lines, each with the first eight hex digits of its MD5: `/odom
  [nav_msgs/Odometry (cd5e73d1)]` (cpp-api.md §5). A stream whose publisher gave no definition shows
  its schema hash, `[? (0123456789abcdef)]`.
- `-v` adds the endpoints the listing counts for free: `/odom  [nav_msgs/Odometry]  1 publisher, 2
  subscribers`. A crashed publisher counts until its node is reclaimed.
- An empty bus prints nothing on standard output and `no topics on the bus` on standard error.
- The listing opens each stream for an instant, taking one node slot of it meanwhile
  (interface-specification.md), and reads every service of the domain, so a bus of many streams
  takes longer.

`hz` and `bw` cannot measure a topic that is not publishing now.

A topic of several streams. A topic carries one stream per schema, and `echo`, `hz` and `bw` read
all of them, each on its own. A stream that joins after the tool started (a second version during a
migration) is followed once the tool hears the graph event of its publisher or subscriber ("Following
streams" below), and the tool says on standard error how many samples it had already sent. A tool
started before any publisher waits, says so once, and follows the first stream that appears. With one
stream the output is plain; with more, each stream says which it is:

- `echo` prints a `# <type> (<md5 start>)` comment after each message's `---`. `echo -p` prints one
  table, so with several streams it prints nothing, names them with type and MD5 start, says to pick
  one with `--type` or `--md5`, and exits 1.
- `hz` and `bw` keep one window per stream and print a title line, `<topic> [<type> (<md5 start>)]:`,
  before each stream's figures.

`--type <type>` follows only streams of that type; `--md5 <prefix>` only streams whose MD5 starts with
those hex digits (case-insensitive); together, both. A filter needs the stream's schema: a stream
whose publisher gave no definition matches none until a publisher with one joins. When no stream
matches, the tool lists the name's streams (one without a definition by its hash) and waits. One
selected stream prints as a single-stream topic. The flags are the same on all three subcommands.

`echo -p` prints one CSV row per message, as `rostopic echo -p` does.

- The first line is the header: `%time` and the column names, taken from the first message and not
  printed again.
- `%time` is the frame's framework send stamp in nanoseconds: the time its publisher gave it, UTC on
  host time. For a cycle output that is the step's time: on host time the wall time at the step's
  start (so a triggered step's output is stamped later than its trigger sample, and does not carry
  the trigger's stamp); on simulated time the step's time, which for a triggered step is the trigger
  stamp T. For a replayed message it is the recorded time.
- A nested field is `outer.inner`, an array element `field0`, `field1`, a `time` `field.secs` and
  `field.nsecs`. A `bool` is `1` or `0`. A float keeps its full precision.
- A string is written as is, unquoted, so a colour escape code reaches the terminal, and a comma or
  line break breaks the row.
- A message that cannot print (schema not resolved, payload does not match) is reported on stderr and
  gives no row. `echo` refuses an unknown option or a `--count` without a number.

`echo` prints the first 16 elements of each array and `... (<n> total)`. `--full` prints every
element of every array, so one message can be piped into a script (#462). `-p` is not affected: it
always writes every element.

To publish a debug string only while someone reads it, check the publisher's `subscriberCount()` first
(C++, `docs/cpp-api.md` section 4).

Decoding: `echo` resolves the frame's compact hash against the publisher's retained schema record
and prints named fields. The record can reach a new reader a moment after the first frame, so `echo`
waits briefly and retries. Without a schema it says so instead of guessing, and a payload that does not
match its schema ends with a line that says so. The decoders follow at most 64 levels of nested
messages (`MAX_NESTING_DEPTH`, the limit `hypha_msgdef` also applies): a recursive or deeper
definition ends the same way instead of aborting, and so does one that expands to more than 65 536
nested messages (`MAX_EXPANDED_MESSAGES`), before any message is decoded.

Every tool that names a message type resolves the schema hash the same way
(`hypha::SchemaIdentityCache`): `hypha topic`, `hypha top`, `hypha record`, `hypha foxglove` and the ROS
bridge. There is no compiled-in fallback; a frame carries only the hash, so a tool that skips this step
cannot report a type name, MD5 or definition.

`hz` measures the cadence from the stamp each publisher wrote into the frame, not from when this
process read it, so a slow reader does not distort the rate.

`delay`: how long a node takes from an input to its output. `hypha topic delay <input> <output>` is
the `rostopic delay` of a node that has no header to compare. It follows both topics and, for each
output frame, takes the time since the newest input frame sent at or before it. Both times are the host
monotonic send stamps in the frame headers, so it needs nothing from the node, decodes no payload (a
1.6 MB cloud costs what an `Int32` costs) and does not depend on the reader's speed. Once a second it
prints the last `--window` outputs (default 100):

```text
$ hypha topic delay /points /points_filtered
delay: median 1.412 ms, p99 2.903 ms, max 3.104 ms (min 0.912 ms) over 100 outputs
```

- For a triggered node it is the time from the trigger sample to the output, including the step: a
  cycle output takes its transport stamp when the step sends it. For a rate node it is the newest
  input's age when the output leaves, so it includes the wait for the next step (half a period at the
  median).
- A node with several inputs has one delay per input: name the input you want.
- The tool keeps the input stamps of the last 5 s (at most 65 536). An output sent before all of them
  has no delay and is counted in the line: `, 3 outputs had no input before them`.
- Every stream of a topic name counts, and `<input>` and `<output>` must differ. Both topics must be
  sent on this host: two hosts' stamps are not one clock. A replay measures the real time the node
  takes, not the recorded one.
- A node's step times alone, without a second topic, are in `~/state`; `hypha top` shows them.

### `hypha top` — live bus monitor

```
hypha top [--intercept-dir <dir>]
```

`--intercept-dir <dir>` names the directory the Intercept tab may read and write config files under
(default: the working directory at start). A config path the backend names on the bus is used only if,
with `..` and symbolic links resolved, it lies inside that directory. Any other path, relative ones
included, is refused: the tab neither reads nor writes it, and the status bar shows `refused: <path> is
outside <dir>`.

An interactive terminal view of topic rates and bandwidth, a node registry, and a message inspector.
It resolves frame hashes against each publisher's schema record before showing type and fields.

- Nodes: a `/<node>/state` or `/<node>/introspection` topic makes a node entry only if its frames
  carry that `hypha_msgs` type's hash; a same-named topic of another type is ignored. A recording made
  before `hypha_msgs/NodeState` gained its cycle and counter fields carries the old hash, so its replay
  shows nodes without a state. CLI tool nodes (`_hyphacli_*`), this monitor included, are not listed.
- Node details: one line per cycle: steps, missed periods, step time in ms (median, 99th percentile
  and maximum since start and over the last 10 to 20 s), the last step, overruns, output drops. Then the
  log counters, and per input the words `STAGNANT` and `IGNORED` and the `DROP/REJ/UNDEC` counts.
- Application checks (`hypha::DiagnosticUpdater`, `NodeState.checks`) show under the health line:
  one `Check: <name>: <LEVEL> <message>` line per check that is not `OK`, `ERROR` and `STALE` first in
  red, `WARN` in yellow, and `... and n more` past four. All `OK` is one line, `Check: 3 OK`; a node that
  reports none shows no line. A node degraded by a check says so in its badge (`DEGRADED / FAILED
  CHECK`, or `STALE INPUTS, FAILED CHECK` when an input is also not usable), and the node list and Graph
  tab show it `DEGR` and `✖`. A `WARN` check changes neither.
- Streams: a topic of several streams is one row per stream, each with its type and MD5 start
  (`nav_msgs/Odometry (cd5e73d1)`); a stream that joins later is followed through the graph event. An
  input binding shows its type and MD5, is judged by its own stream, and shows in `OTHER SCHEMAS` the
  topic's other versions that a live publisher sends, as `hypha top`'s last listing of the bus found
  them (#333): `none`, or each version by type and MD5 start (`? (<schema hash>)` until `hypha top`
  has resolved its schema). A version that is published while the input has no publisher of its own is
  red, one published beside it yellow (a migration), and the node list's `INPUTS` column adds `1 OTHER
  VERSION` to the count.
- Keys: `1` to `5` select a view, `j`/`k` or the arrows move, `PgUp`/`PgDn` move a page, `Home`/`End`
  jump to the ends, `Enter` opens the inspector, `/` searches, `s` changes the sort (name, then
  bandwidth, rate, messages), `Space` pauses, `q` quits. A long list scrolls to keep the selection
  visible.
- Exit: 0 after a normal quit. When its loop fails (for example, the node registry cannot be
  listed) it restores the terminal, prints `hypha top: <error>` on standard error and exits 1.
- CPU and memory: the node list shows each process's CPU over the last second (100 % is one core, as
  in `htop`, to a tenth of a percent) and its resident memory. On Linux it reads the process CPU clock
  and `/proc`; elsewhere `ps`, whose CPU time counts in 10 ms steps. A process it cannot read shows `-`.
- Cost: the monitor is one node (`_hyphacli_top`) and starts no thread. Topics and traffic appear at
  once; schema identities fill in later, one lookup per render turn, which reads the record once and
  never waits. A missing record is asked for again after 100 ms, and the topic shows no type meanwhile.

The Intercept tab (`3`) drives a running
[`hypha intercept`](testing-and-measuring.md#hypha-intercept--rewrite-fields-between-a-producer-and-its-consumers). It finds the
backend by its state topic, edits the backend's config file, and shows each field's In and Out values
from traffic it already receives; it needs no type of the intercepted topic.

- Layout: the left column holds the interceptions and the selected one's details (input and output
  with rates, message type, armed or bypass, relay state, frame counters, newest error). The right
  column holds the selected input's field tree above the override editor: dec/hex/bin and a tri-state
  bit grid for an integer, the value and its bit pattern for a float, a toggle for a bool, `\xNN`
  escapes for a string, `sec.nsec` for time. The tree's `ovr` column shows `V` for a value override,
  `B` for bits, `S` for an override below that row, and `–` for a path the output lacks.
- Config files stay inside the intercept directory (above).
- Status bar: `● ARMED` or `○ BYPASS`, the newest error, `◌ pending` until the backend applied the
  written revision, `⚠ backend offline` when no state arrived for 2 s. The footer lists the focused
  pane's keys.
- Width: from 110 columns both columns show; from 80 a one-row selector (with the input's type)
  replaces the left column; from 60 one pane shows at a time with a breadcrumb; below 60×12 the tab
  shows only the size it needs. A resize keeps the selection and any text being typed.
- New: `n` opens the new-interception modal. Type input, output and name in that order; output
  (`<input>/intercepted`) and name (`/battery/raw` → `battery_raw`) follow the input until typed. Under
  a topic field the matching bus topics are listed with their type, prefix matches first: `↑↓`
  highlights one, `Enter` or `Tab` takes it. The input's type and rate show under it. `Enter` with no
  highlight adds the interception; `Esc` drops a highlight, then the modal.
- Delete. `d` (or `Del`) asks in a modal: `y` deletes the interception with its overrides, any other
  key keeps it.

| Key | Interceptions | Fields | Override |
|---|---|---|---|
| `↑↓` `j k` | select | move | – |
| `←→` `h l` | – | collapse / expand (`h` on a leaf: parent) | move the cursor, or the bit of an integer |
| `Tab` / `Shift-Tab` | next / previous pane | next / previous pane | next / previous pane |
| `Enter` | to the fields | edit the field | apply the value |
| `Esc` | – | back to the list | cancel the edit |
| `Space` | (pause) | (pause) | bit: keep → set → clear; bool: toggle |
| `x` / `X` | – | clear the field / all overrides | (types `x`) |
| `Ctrl-x` | – | – | clear the field |
| `a` | arm / bypass | arm / bypass | (types `a`) |
| `n` | new (modal) | – | – |
| `d` / `Del` | delete (`y` confirms) | delete (`y` confirms) | (types `d`) |

In the Override pane every printable key is text, so `q` and the digits do not switch tabs; `Esc` leaves
the pane.

The Graph tab (`5`) draws who publishes to whom, left to right as `rqt_graph` does, from the latched
`/<node>/introspection` manifests.

- Health: `●` ok, `▲` waiting for an input, `✖` degraded, `◌` silent (no `~/state` for 3 s), `○`
  dead, `?` no state. `∅` marks a node without a manifest (Rust and Python nodes, tools such as `hypha
  play`), drawn without edges. CLI tool nodes are not drawn.
- Keys: `g` switches between nodes only (one edge per node pair) and nodes with topics (rounded
  boxes; a topic with no publisher or no subscriber is grey). `i` shows `/clock`, `/hypha/...` and the
  `~/state` and `~/introspection` topics, hidden by default. `/` keeps the matching nodes and topics and
  their direct neighbours. `↑↓` select, `←→` and `PgUp`/`PgDn` pan, `Enter` opens the selection in its
  tab, `e` writes `hypha_graph.dot` in the working directory for Graphviz.
- A wildcard subscription is drawn to every bus topic it matches. The manifest is sent once, after
  setup, so an endpoint created later is not drawn.
- Loops: nodes that reach each other through topics form a loop: two nodes that feed each other, a
  longer ring, or a node that reads its own output (`↻`). A loop is a warning, not an error: it may be
  intended, but it can surprise. Loops are listed under the graph in the warning colour, and the edge
  that closes one points back (`◀`). A *feedback* loop passes through a rate cycle, so it runs at a
  bounded rate, like a controller and its plant. A *triggered* loop is closed between triggered cycles
  and callbacks only, so one message can circulate without bound. A publisher that no cycle output owns
  counts as fed by every cycle and callback of its node, so a loop may be called triggered when a rate
  cycle in fact bounds it.

### `hypha node` — what is running

```text
hypha node list           every process the node registry knows about, alive or dead
hypha node info <name>    detail for each node of that name
```

It reads the transport's node registry within `HYPHA_DOMAIN`. The processes of one CLI tool share its
name, so `info _hyphacli_topic` can list several nodes. `info` shows the domain and the `/<node>/state`
topic for C++ cycle input health (watch it with `hypha topic echo`); Rust app nodes do not publish that
state. `info` lists no inputs, so it shows no stream or version: `hypha top` does. A detail the backend
cannot supply is printed as unavailable, never invented.

### `hypha service` — call a service

```text
hypha service list                               one line per service: name, type, MD5, server, clients
hypha service info <service>                     its type, server, clients, policy, call log and definitions
hypha service call <service> '<toml>' ...        call it and print the response
hypha service call <service>                     print the request's template
```

`call` is `rosservice call` with the request in TOML, the format of every hypha file. The keys are the
request's fields, and an omitted field takes its zero value. Several arguments are several lines of one
document (`'a = 1' 'b = 2'`); one argument may also hold several lines.

```text
$ hypha service call /camera/set_enabled 'data = true'
success = true
message = "streaming"
$ hypha service call /camera/set_exposure 'target_exposure = 20000'
reached_exposure = 10000.0
success = false
$ hypha service call /camera/set_enabled 'data = false'
hypha service: refused: not armed                      (exit 2)
$ hypha service call /camera/set_exposure
target_exposure = 0.0
$ hypha service call /move_to 'goal = { x = 1.0, y = 2.0 }' 'speed = 0.5'
$ hypha service call /move_to 'goal.x = 1.0' 'goal.y = 2.0'
```

| Field | TOML | Example |
|---|---|---|
| `bool` | a boolean | `data = true` |
| an integer type | an integer, range-checked (`_`, `0x` allowed); a `uint64` above 2^63 - 1 cannot be written | `count = 3` |
| `float32`, `float64` | a float or an integer; `nan`, `inf` | `gain = 0.5` |
| `string` | a quoted string, TOML escapes | `name = "left \"cam\""` |
| `time`, `duration` | `{ secs, nsecs }`, an omitted part 0 | `stamp = { secs = 7, nsecs = 500 }` |
| a nested message | an inline table or dotted keys | `goal = { x = 1.0 }`, `goal.x = 1.0` |
| an array, `T[N]` | an array; a fixed one of exactly N values | `ids = [1, 2]` |
| an array of messages | an array of inline tables, or `[[field]]` tables | `path = [{ x = 1.0 }, { x = 2.0 }]` |
| `uint8[]`, `byte[]`, `char[]` | an array of integers, or a string of its bytes | `blob = [104, 105]`, `blob = "hi"` |

- Types are strict: a TOML type other than the field's (`data = "true"`, `count = 1.5`) is refused,
  naming the field: `data: expected true or false, found the string "true"`. `rosservice`'s YAML and
  JSON are not read: `"data: true"` is refused with the TOML reason and its line.
- Definitions: the tool encodes with the definition the server registered when it started (a C++
  server registers both halves of its `.srv`), so it calls types it was never built with. A request of
  no fields (`std_srvs/Trigger`, `std_srvs/Empty`) needs no body, and a response of no fields prints `#
  answered: <type> has no fields`. A half of no fields is registered as an empty definition, so it is not
  a server that registered none.
- Output: the response and the template print as TOML in one form (nested messages as dotted keys,
  arrays and arrays of messages inline, every element), so either is a valid request of its type again.
  Anything else goes to standard error with its reason.
- `--timeout <s>` sets the wait (default: the service policy's, 1 s under `defaultService`): that
  long for a server to appear, then that long for the answer. The seconds are host time, also under
  `HYPHA_USE_SIM_TIME=1`: a call ends even when no `/clock` comes.
- Slots: the tool's client belongs to a CLI tool node, so it takes one of a service's three observer
  slots, never a declared client's; the server logs the call at INFO with the tool's name.
- `info` and `list` read the transport's listing of the domain. `list` names the server's node and
  pid (`dead` for one that crashed and is not reclaimed yet) and counts the clients other than the tool.

| Exit | Outcome |
|---|---|
| 0 | answered |
| 1 | the tool failed: an argument, a request that does not fit the type (the message names the field), a server that registered no definitions |
| 2 | refused, with the server's reason |
| 3 | no server: none appeared within the timeout |
| 4 | not sent |
| 5 | server lost: it crashed, left, or failed while it handled the call |
| 6 | timeout |

Not yet: per-service counts of answered, refused and timed-out calls (they come with the `~/state` rows
of stage 2), and a notice that a server on simulated time waits for a paused `/clock`.

The call log: each client publishes a `hypha_msgs/ServiceCall` on `<service>/calls` as each call
ends: service, type and MD5, the client's node and port, the request's sequence, the outcome and reason,
the sent and done stamps, and the request and response bytes.

- A record is encoded only while the topic has a subscriber (one subscriber-count read per call). It
  never holds a call up: a record that finds no free sample is dropped, counted and logged, and readers
  see the gap in the frame sequence.
- It carries the first 16 KiB of request and response, whatever the policy allows, so the log costs no
  payload bound. `request_len` and `response_len` are the lengths before the cut; `truncated` is set
  when a half was cut (a cut half is not a decodable message).
- Size: at most 2 KiB plus the two halves as the policy bounds them or 16 KiB each (10 KiB under
  `defaultService`, 34 KiB under a policy of 4 MiB each way). A reader queues at most 4 records, and each
  client's log holds 26 in shared memory: 260 KiB under `defaultService`, 884 KiB under that 4 MiB policy.
- Read it with `hypha topic echo /camera/set_enabled/calls`. `hypha record` records it like any topic;
  `hypha play` never publishes it again, so a recording never calls a live server. The services
  themselves are not recorded.

### Following streams

`hypha topic echo`, `hz`, `bw`, `hypha record`, `hypha top`, `hypha foxglove` and the ROS 1 bridge's
automatic mode read topics whose schema they were not told, so each reads the streams that exist when it
subscribes. To follow a topic name through a migration they share one follower
(`hypha_sdk::StreamFollower`): it opens one subscription per stream (a topic name and a schema hash)
that matches its patterns and the `--type`/`--md5` filters, and one for each stream that joins later.

- Learning of streams: the follower hears the graph event a node's housekeeping hears: every
  publisher and subscriber that is created or dropped notifies it. The tool opens the event listener
  before its first listing, so no stream falls in between. A thread of the tool's own (the SDK creates
  none) sleeps until the event and then lists the streams: at most once per 100 ms, at most one fifth of
  its time (the next listing waits four times as long as the last took), and after 2 s with no event in
  case a notification was lost (the sender logs a failed one).
- Subscribing: the tool's loop takes what the thread found and subscribes to new streams by schema
  hash, with no listing of its own, so a stream without a definition is read too. Its type is looked up
  only for a `--type` or `--md5` filter and for a label. A `--sync` recorder lists on its own thread
  before it answers a chunk, because it must have every stream.
- Cost (release build, loaded machine at load average 15): a loop pass with nothing to learn takes 1
  µs (4 to 13 µs in debug); a listing, which reads every service of the domain, takes 70 ms with one
  stream and 120 ms with 100, on the helper thread; the first listing that follows 100 streams, with
  their subscriptions, 170 ms. A 1 kHz topic recorded for 6 s on a quiet graph lost 165 to 168 samples to
  the backstop listings when the loop listed itself, and 0 with the helper thread (5 runs of 8; 7, 14 and
  124 in the others, with a build running beside).
- Slots: each followed stream takes one observer slot of its service per tool
  (`RESERVED_OBSERVER_SUBSCRIBERS`, 3). A fourth tool on one stream is refused: `all 3 observer slots of
  '<stream>' are taken by other tools`.

What a late stream sent before it was followed. A publisher's first frame has sequence 1, so the
first sequence a subscriber accepts from it, less one, is the number of its frames the tool never saw.

- The tools count them for publishers known to have come after them: every publisher of a stream that a
  later listing than the first showed, and publishers that joined a followed stream since a listing
  showed one more publisher on it. They do not count a publisher that ran when the tool started (its
  history is not the tool's to record) or a latched publisher's replayed sample (a latched stream is not
  judged). A second publisher joining a stream that had one is told from a quiet one by the listing's
  count alone.
- A publisher whose port registered after the tool subscribed owed it every frame, so what it sent before
  the tool's first accepted frame is a loss: reported as `lost`, failing the recording
  (`communication-integrity.md` §3).
- `hypha record` prints `hypha record: <stream>: <n> samples were sent before it was followed` as it
  finds them, and `<stream> sent <n> samples before it was followed` under `Recorded messages:`; the
  recording is not failed for it, since a node starting mid-recording cannot be avoided. `echo` and `hz`
  print one such line on standard error. `--sync` fails the recording on them.
- A stream is followed after the listing that shows it, and listings are spaced: at 100 Hz the recorder
  counted 17 to 73 samples before it, at 1 kHz 135 to 599, and the recording began at the counter it
  named (`record_late_streams.rs`, loaded machine; before the count existed the same late streams began
  at 22 to 55 and at 1397, with no word).

Not followers. `hypha topic list` lists the streams that exist when it runs, once. `hypha intercept`
relays one named input of one type, subscribing to the streams that exist at its start; a type change is
the configuration's. Neither follows a stream that joins later.
