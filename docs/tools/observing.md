# Command-line tools: observing the bus

Part of [Command-line tools](../tools.md).

## Observing the bus

### `hypha topic` — what is being published

```text
hypha topic list [-v]                     every topic of the bus, one line per type; -v: publishers and subscribers, and those waiting for a publisher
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
                                          what a publisher's port maps and reserves
```

`pub` sends one message and exits 0, as `ros2 topic pub --once` does (#413):
`hypha topic pub /initialpose 'header.frame_id = "map"' 'pose.pose.position.x = 3.0'`.

- The type and its definition come from a stream of the topic on the bus, a publisher's or a
  subscriber's. `--type` picks one when the streams name several; streams of two definitions are
  refused with both named. A topic with no such stream needs `--type`; its definition is read from
  the message paths: those of `--msg-path` in order, then the SDK's `share/hypha/msg`
  (`<package>/<Name>.msg` or `<package>/msg/<Name>.msg`).
- The message is TOML (Messages as TOML, below). Several arguments are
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

`pool` joins no bus. `hypha topic pool --payload <bytes> --publishers N --subscribers N --depth N`
describes a topic's endpoints: its publishers (1 to 64), its subscribers (0 to 64) and each
subscriber's queue (1 to 256). The defaults are 1, 1 and 32. It prints, on the host's page size,
the slots and slot size of one publisher's port, the bytes of its slot chunks, what the publisher
maps, what each subscriber maps (and the stream's control segment once), what the port reserves of
`/dev/shm`, the port's `/dev/shm` while a growable publisher grows its slots to the next power of
two (both classes, until the old one drains), and the topic's `/dev/shm` when every publisher runs. The figures come from
`qos::port_bytes`, the function the transport sizes its chunks with, and equal what is mapped and
reserved in steady state (architecture/shm-transport.md §6.1). A count outside these ranges exits
1. `hypha topic pool --payload 5038896 --subscribers 2 --depth 2` is a 5 MP mono8 camera read by
two subscribers with queues of 2: 11 slots of 5038952 bytes (cpp-api.md §7.1).

`hypha topic list -v` adds, after the subscriber count, `(n waiting)` when a publisher of the stream
has not admitted `n` of them: their queues found no room in `/dev/shm` or a mapping was refused.

`list` reads the transport's service listing once and returns; it listens to nothing.

- A topic is listed once a publisher, or a subscriber that names its MD5, opened it, sent or not, so
  a node with silent topics shows them.
- A line names the topic and type, `/odom  [nav_msgs/Odometry]`. A topic with two types, or two
  versions of one, is two lines, each with the first eight hex digits of its MD5: `/odom
  [nav_msgs/Odometry (cd5e73d1)]` (cpp-api.md §5). A stream whose publisher gave no definition shows
  its schema hash, `[? (0123456789abcdef)]`.
- `-v` adds the endpoints the listing counts for free: `/odom  [nav_msgs/Odometry]  1 publisher, 2
  subscribers`. A crashed publisher counts until its node is reclaimed.
- An empty bus prints nothing on standard output and `no topics on the bus` on standard error.
- The listing reads the control segment of every stream of the domain, so a bus of many streams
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

Decoding: `echo` resolves the frame's compact hash against the schema record of its stream and prints
named fields. A publisher writes the record before its first frame. Without one, because no endpoint of
the stream gives a definition, `echo` says so instead of guessing, and a payload that does not match its
schema ends with a line that says so. The decoders follow at most 64 levels of nested
messages (`MAX_NESTING_DEPTH`, the limit `hypha_msgdef` also applies): a recursive or deeper
definition ends the same way instead of aborting, and so does one that expands to more than 65 536
nested messages (`MAX_EXPANDED_MESSAGES`), before any message is decoded.

Every tool that names a message type resolves the schema hash the same way
(`BusNode::resolve_schema_hash`): `hypha topic`, `hypha top`, `hypha record`, `hypha foxglove` and the ROS
bridge. There is no compiled-in fallback; a frame carries only the hash, so a tool that skips this step
cannot report a type name, MD5 or definition.

`hz`, `bw` and `hypha top` measure from the stamp each publisher wrote into the frame, not from when
this process read it, so a slow reader does not distort the rate. All three read one window of the
newest messages of a stream (`hypha_tools::figures::StampWindow`), so they show one rate for a steady
stream. The rate is the number of gaps over the time from the first stamp to the last.

- `hz` keeps the last `--window` gaps, however far apart.
- `bw` keeps the messages sent in the last 5 s.
- `hypha top` keeps the messages of the last second, at most 10 000. A stream that sent nothing for
  a second shows 0, and the bus rate and bandwidth are the sums over its streams.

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
The screen is redrawn ten times a second, and at once after a key or a resize; the rates change twice
a second. Each redraw sends only the changed cells, in the 256-colour palette and in one write, so it
stays light over SSH (about 3 KiB/s on a busy topics tab). The node
registry and the CPU and memory of each node are read once a second, and the registry also when the
graph changes.

- Nodes: the node registry lists them. A `/<node>/state` topic gives a node its state only if its
  frames carry the `hypha_msgs/NodeState` hash; a same-named topic of another type is ignored. A
  recording made before the state was slimmed (#553) carries the old hash, so its replay shows nodes
  without a state. CLI tool nodes (`_hyphacli_*`), this monitor included, are not listed.
- Node list: `PUBS` and `SUBS` count the topics the node publishes and subscribes, by the transport's
  listing of the ports. Node details: the health, the log counters, the required inputs (per input the
  verdict, its age, the word `STAGNANT` and the `DROP/REJ/UNDEC` counts) and the
  node's topics. Step times are not on the bus: `hypha topic delay` measures an input to an output.
- Application checks (`hypha::Check`, `NodeState.checks`) show under the health line:
  one `Check: <name>: <LEVEL> <message>` line per check that is not `OK`, `ERROR` and `STALE` first in
  red, `WARN` in yellow, and `... and n more` past four. All `OK` is one line, `Check: 3 OK`; a node that
  reports none shows no line. The badge is the state the step returned, with its reason
  (`DEGRADED: only 3 satellites`), and the node list shows it `DEGR` and `✖`.
- Streams: a topic of several streams is one row per stream, each with its type and MD5 start
  (`nav_msgs/Odometry (cd5e73d1)`); a stream that joins later is followed through the graph event. An
  input binding shows its type and MD5, is judged by its own stream, and shows in `OTHER SCHEMAS` the
  topic's other versions that a live publisher sends, as `hypha top`'s last listing of the bus found
  them (#333): `none`, or each version by type and MD5 start (`? (<schema hash>)` until `hypha top`
  has resolved its schema). A version that is published while the input has no publisher of its own is
  red, one published beside it yellow (a migration), and the node list's `INPUTS` column adds `1 OTHER
  VERSION` to the count.
- Keys: `1` to `4` select a view, `j`/`k` or the arrows move, `PgUp`/`PgDn` move a page, `Home`/`End`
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

### `hypha node` — what is running

```text
hypha node list           every process the node registry knows about, alive or dead
hypha node info <name>    detail for each node of that name
hypha node graph [--topics] [--infrastructure] [--filter <text>] [--window <s>]
                          the node graph in Graphviz DOT on standard output
```

It reads the transport's node registry within `HYPHA_DOMAIN`. The processes of one CLI tool share its
name, so `info _hyphacli_topic` can list several nodes. `info` shows the domain and the topics the node publishes and subscribes, as the transport lists
their ports. A C++ node's input health is on `/<node>/state` (watch it with `hypha topic echo`); Rust
app nodes do not publish that state. `info` shows no stream version: `hypha top` does. A detail the backend
cannot supply is printed as unavailable, never invented.

`graph` draws who publishes to whom, left to right as `rqt_graph` does, from the transport's listing
of the ports and the node that holds each one. Render it with `hypha node graph | dot -Tsvg -o
graph.svg`.

- Vertices: one box per node, filled by its health: green ok, khaki waiting for an input, pink
  degraded or silent (no `~/state` within `--window`, 2 s by default), grey dead, white no state (Rust
  nodes and tools such as `hypha play`). CLI tool nodes are not drawn.
- Edges: one edge per node pair, labelled with its topics. `--topics` draws each topic as an ellipse
  of its own instead. `/clock`, `/hypha/...` and the `~/state` topics are hidden unless
  `--infrastructure` is given. `--filter <text>` keeps the vertices whose name contains the text and
  their direct neighbours.
- Loops: nodes that reach each other through topics form a loop: two nodes that feed each other, a
  longer ring, or a node that reads its own output. A loop is a warning, not an error: it may be
  intended, but it can surprise. Its edges are orange, and each loop is listed as a `// loop:` comment.
  The bus does not say whether a rate cycle bounds the loop.
- Foxglove's Topic Graph panel draws the same graph live through `hypha foxglove`
  ([bridging.md](bridging.md)).

### `hypha doctor` — is the domain healthy

```text
hypha doctor [node ...] [--window <s>] [--wait <s>]    defaults: every node, 2 s, no wait
```

One check of the domain of `HYPHA_DOMAIN`, then an exit: 0 healthy, 2 unhealthy, 1 the check failed.
It reads the node registry and the listing, and follows the `/<node>/state` of each live node for at
most `--window` seconds; it ends as soon as each state arrived. Named nodes limit the check to them and
their topics. `--wait` checks again, every 250 ms after a round, until the domain is healthy or the time
is up; only the last round is printed. CLI tool nodes (`_hyphacli_*`) are not checked.

A node's verdict is the state its step returned: a node that is `WAITING` or `DEGRADED` is an error, with
the reason the step gave. Each line is one
finding, errors first: `ERROR` or `WARN`, a code, the node, topic or check it is about, and what was seen.
An input or a check is an error while its node is not `READY`, since it can be the cause. Beside a
`READY` node it is a warning: the node may be right, or its step forgot the input.

| Code | Severity | Means |
|---|---|---|
| `NODE_DEAD` | error or warning | the registry lists a node whose process is gone. While the listing names it on a topic, it is an error: the line names those topics, says what frees their shared memory and gives the bytes the domain holds. Once its ports are reclaimed, it is a warning: only its node file is left, until a node of its name starts or `hypha clean` runs with the domain stopped |
| `NODE_MISSING` | error | a named node is not in the registry |
| `STATE_SILENT` | error | the node publishes a `~/state` topic, and no state arrived within the window |
| `STATE_UNDECODABLE` | error | a state arrived that does not decode |
| `NODE_STATE_UNKNOWN`, `INPUT_VERDICT_UNKNOWN`, `CHECK_LEVEL_UNKNOWN` | error | a code this tool does not know |
| `NODE_WAITING`, `NODE_DEGRADED` | error | the state the step returned, with its reason |
| `CYCLE_OVERDUE` | warning | a cycle that has a period or a timed trigger made no step for more than three times its longest gap, and for more than 1 s. The node keeps the state its last step returned |
| `INPUT_NEVER_ARRIVED`, `INPUT_STALE`, `INPUT_STAGNANT` | error or warning | a required input as its cycle's last step judged it |
| `CHECK_ERROR`, `CHECK_STALE`, `CHECK_NOT_SET` | error or warning | a declared application check (`hypha::Check`); `CHECK_NOT_SET` is one never set, with its description |
| `CHECK_WARN` | warning | an application check at `WARN` |
| `INPUT_LOSS` | warning | a required input dropped, rejected or could not decode samples since the start |
| `LOG_LINES_DROPPED`, `LOG_WRITE_FAILED` | warning | the log engine lost lines |
| `NO_STATE` | warning | a live node publishes no `~/state`: Rust nodes and the tools do not |
| `SCHEMA_CONFLICT` | warning | one topic is published under several schemas |
| `NO_PUBLISHER` | warning | a topic is subscribed and nothing publishes it |
| `SUBSCRIBER_WAITING` | warning | a publisher has not admitted a subscriber of the topic yet (`hypha topic list -v` shows `(n waiting)`) |

The last line names the domain, its shared memory, the nodes checked and the verdict. The rules that make
a finding are the ones `hypha top` shows on a node card (`crates/hypha_sdk/src/health.rs`).

### Messages as TOML

`hypha topic pub` takes a message in TOML, the format of every hypha file. The keys are the message's
fields, and an omitted field takes its zero value. Several arguments are several lines of one document
(`'a = 1' 'b = 2'`); one argument may also hold several lines. The template and a decoded message print
in one form (nested messages as dotted keys, arrays inline), so either is a valid message of its type
again.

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
  naming the field: `data: expected true or false, found the string "true"`. `rostopic`'s YAML and
  JSON are not read: `"data: true"` is refused with the TOML reason and its line.
### Following streams

`hypha topic echo`, `hz`, `bw`, `hypha record`, `hypha top`, `hypha foxglove` and the ROS 1 bridge's
automatic mode read topics whose schema they were not told, so each reads the streams that exist when it
subscribes. To follow a topic name through a migration they share one follower
(`hypha_sdk::StreamFollower`): it opens one subscription per stream (a topic name and a schema hash)
that matches its patterns and the `--type`/`--md5` filters, and one for each stream that joins later.

- Learning of streams: the follower hears the graph event a node's housekeeping hears: every
  publisher and subscriber that is created or dropped notifies it. The tool opens the event listener
  before its first listing, so no stream falls in between. A thread of the tool's own (the SDK creates
  none) runs the SDK's listing loop (`hypha_sdk::ListingFeed`). The loop sleeps until the event and
  then lists the streams: at most once per 100 ms, at most one fifth of its time (the next listing
  waits four times as long as the last took), and after 2 s with no event in case a notification was
  lost (the sender logs a failed one).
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
- Slots: each followed stream takes one of its 64 subscriber slots per tool, as a node's subscriber
  does. A subscriber past the 64th is refused: `topic '<topic>' holds the 64 subscribers a topic
  admits`.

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
