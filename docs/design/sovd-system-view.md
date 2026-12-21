# System data for the medkit clients

Status: approved by the owner on 2026-12-21, nothing built. The plan of step 1 is
[sovd-system-view-plan.md](sovd-system-view-plan.md). It continues [sovd.md](sovd.md): it replaces the
order of its §5 for logs and parameters and the wire rule of its §6. Fold it into
[tools/diagnostics.md](../tools/diagnostics.md) and delete it once the work lands.

## 1. Intent

The ros2_medkit web UI and the medkit extension of Foxglove are the technician's screens. Today they
connect and are mostly empty: an app shows topic names and nothing of its health, its inputs, its
load, its settings or its log.

`hypha_sovd` already receives most of this. Every node sends its state, its required inputs and
its checks once a second; the server keeps the failing checks and drops the rest.

Users: technicians first, then the developers and maintainers who use the same screen.

## 2. Goals

- An app answers: is it healthy, what is it waiting for, what does it read and write, what does it
  cost, how is it set up, what did it log.
- The host answers: how loaded is this computer, how many nodes are in which state.
- Both clients show it. The web UI is "the viewer" below; §8 says where Foxglove differs.
- A node needs no change, and the server needs no configuration file.

Not goals, now:

- Strict SOVD conformance. No client needs it. The docs say "medkit-compatible, based on SOVD".
- Writing a parameter, starting an operation, changing a log level.
- The fault page: snapshots, recordings, history after a clear, fault titles. It is the next design.
- Grouping nodes into areas. hypha records no group today; it is a decision of its own.
- Hosting a viewer, such as the web UI in an iframe on a tram's computer. That is a later topic.
- A web page of our own, or a fork of a client.
- False `NODE_DEAD` under a replay that stalls. It is a bug with its own issue and fix.

It fails even if it works when: a value is shown that the node does not use and nothing says so; or
the server adds load a node can feel.

## 3. Approaches

| Way | Trade-off | |
|---|---|---|
| medkit's shape on `/api/v1`, extended with what hypha knows | Fills the screen that exists. medkit is young and may change its API, so one version is pinned | Picked by the owner, 2026-12-21 |
| Strict SOVD on `/sovd/v1`, medkit as a translation beside it | A standard interface, but a second form of faults, logs, errors and version info with no client | Later, when a client asks |
| A page of our own | Free layout; a second frontend to maintain | Rejected |

The owner also picked the scope: system data, then parameters, then logs, all read-only.

## 4. Wire rules

1. Use a field medkit defines. If it has none, use one of SOVD. If neither has one, use a name with
   the prefix `x-hypha`.
2. Where medkit leaves a choice open, follow SOVD. Load is category `sysInfo`.
3. The fault memory and the system data hold no wire format. Only `api.rs`, and modules split from
   it, know medkit. A later `/sovd/v1` is one more mapping.
4. The pinned versions are ros2_medkit_clients `0245d2c0` (`spec/openapi.yaml`) and
   ros2_medkit_web_ui `c3ec5c65`, and ros2_medkit_foxglove_extension `00e5372e`. A test checks that the answers hold the fields that specification
   requires, with their types. The test keeps the few schemas it needs as a fixture, with the commit
   named; it reads no network. The viewer also reads two fields that specification does not name,
   and the server sends both: `value` in a data list item, and `x-medkit.access`.
5. Every data item has `x-medkit.access: "read"`. Without it the viewer offers a form to publish.

## 5. Step 1: system data

### An app's Data tab

`GET /apps/{id}/data` lists, in this order, with the value of each row except topics inline as
`value`, so the list shows it without a click:

| `id` and `name` | Category | Value, as an example |
|---|---|---|
| `state` | `x-hypha-health` | `DEGRADED` |
| `check:<name>` | `x-hypha-health` | `ERROR: only 3 satellites in view` |
| `input:<topic>` | `x-hypha-health` | `STALE, 1.8 s old, 3 dropped` |
| `cpu`, `memory`, `uptime` | `sysInfo` | `34 %`, `212 MiB`, `3 h 12 min` |
| `executable`, `pid`, `build_id`, ... | `identData` | as today |
| `<topic>` | `currentData` | none: a value costs a subscription, so it is read on a click, as today |

- `:` keeps a check or an input apart from a topic, which cannot hold it. The names without `:` win
  over a topic of the same name, as `executable` does today.
- `GET /apps/{id}/data/{item}` of a check gives level, description, message and freshness; of an
  input gives type, verdict, age, stagnant and the three loss counts; of load, the plain number
  with its unit.
- All checks are listed, also those that are `OK` or `NOT_SET`: a technician sees what is watched.
- A topic row has `x-medkit.ros2.type` and `x-medkit.ros2.direction` (`publish`, `subscribe` or
  `both`), and the publisher and subscriber counts. Subscribed topics are listed too. A type that is
  not resolved yet is left out, never guessed. Resolving types must not block a request.
- Two inputs of one topic with different schemas are two rows: the second id ends in `:<md5 start>`.
- A row is left out when its fact is unknown: no state for a node that sends none, no load off a
  process that cannot be read. When the node is dead or silent, its health rows stay and `state`
  says how old the report is.
- The viewer reads this list once, when the app is opened, and offers no refresh there; only the lamp
  is polled, every 5 s. So `state` ends in the UTC time of the report, `DEGRADED at 14:32:05 UTC`,
  and a single health item carries it too. A row can then be seen to be old.
- `GET /apps/{id}/operations` answers an empty list, as hypha has none to offer. A 501 there shows
  the technician a red error on a healthy system.

### The lamp

`GET /apps/{id}/status` is `ready` while the process is alive, its report is not silent and its
state is `INPUTS_USABLE`; `notReady` otherwise. A live node that never sent a state is `ready`, as
today. The host is `ready` when every app that is alive is `ready`, and at least one is.

### The host's Data tab

Before the topics: `cpu`, `memory`, `shared_memory` (`/dev/shm`), `disk` (the file system of the state
directory) and `uptime` as `sysInfo`, each used and total where both exist; then `nodes`, the count
per state, as `x-hypha-health`.

The web UI shows no values in this tab without a click, and "Unknown Type" for a row with no type. So
the rows have `x-medkit.type` (`load`, `health`). `GET /components/{host}` has a `description` in one
line: `26 nodes: 24 ready, 1 waiting, 1 degraded. CPU 34 %, memory 5.1 of 16.0 GiB`. The web UI shows
it on the host's page after Refresh. The list `GET /components` leaves it out, because Foxglove would
show it as the host's name.

### Where the code goes

- `proc_usage.rs` and `health.rs` move from `hypha_tools` to `hypha_sdk`, with their tests. `top`,
  `doctor`, `load` and the server use the one copy. The owner approved the move on 2026-12-21. The
  host figures join `proc_usage`.
- `proc_usage` reads the CPU clock of a process through `nix`, which `hypha_sdk` does not have. No
  dependency is added: `hypha_sys` gets the function, beside `filesystem_space`, and
  `hypha_node::safe` passes both up.
- The server keeps the last `NodeState` of each node, and samples load in its 1 s tick. It opens no
  new subscription.
- `api.rs` is at 439 lines. Data moves to a module of its own.
- A resource that is not built stays 501, except logs: 503 until step 3, which the viewer shows as
  "not available".

## 6. Step 2: parameters, read-only

`GET /apps/{id}/configurations` and `/configurations/{name}` answer the parameters of the node's
file, each with `read_only: true` and medkit's type name.

- The file is the one argument of the process. `runNode` accepts zero or one argument, the file.
  The server reads `/proc/<pid>/cmdline` and resolves a relative path against `/proc/<pid>/cwd`.
  A process with other arguments, or an argument that is no `.toml` file, has no known file.
- It loads the file with the loader the node uses, so includes and duplicate keys behave the same.
  `${NAME}` must take the node's value, from `/proc/<pid>/environ`, not the server's. The loader in
  `hypha_core` reads the process environment today; it gets a variant that takes the lookup.
- The file is read once, when the server first sees the process, and kept while it lives. So a later
  edit does not show. When the file or one it includes was changed after the process started, the
  server cannot know the used values: every parameter's `description` then says "the file changed
  after the node started; the node may use another value".
- The tab shows what the file says. The server does not know the default in the code of a key the
  file leaves out. A key in the file's `unused` list is described as "listed as unused"; one that
  only the code ignores cannot be told apart. The docs say so.
- A node with no known file, or a file that does not load, answers 200 with an empty list and
  `x-hypha.reason`. The viewer does not show the reason; the server logs it once. Tables in a list are flattened as
  `sensors[0].rate`. The `log` table is left out.
- Linux only. Elsewhere the reason is that the platform has no `/proc`.
- A parameter file holds no secret today by convention only. `docs/tools/diagnostics.md` says that
  whoever reaches the server reads every parameter.

## 7. Step 3: logs

`GET /apps/{id}/logs` answers the newest entries of the node's log files, oldest first, with
medkit's `severity` and `context` filters.

- The files are the enabled sinks of the `[log]` table of the parameter file of §6, with their
  rotated files. With several sinks, the one with the lowest level is read: it holds the most.
- A line is parsed by the format of `hypha_log` (`render.rs`). A line with no prefix belongs to the
  entry before it. The reader stands beside `render.rs` in `hypha_log`, so one crate owns the format;
  `hypha_node::safe` and `hypha_sdk::log` pass up the reader and the sinks of a table. The module is `context.function`; the node is `context.node`. `trace` is sent as
  `debug` and `warn` as `warning`, medkit's words.
- An answer holds at most 200 entries and reads at most 1 MiB from the end of the files. The viewer
  asks again on a timer, so the bound is on every request. The entry id is stable between requests.
- `GET /logs/configuration` answers the bounds. A `PUT` answers 501.
- A node logs to a file only when its parameter file has a `[log.sink]`. None of the Autoware nodes
  has one, so there the tab stays "not available" until sinks are added.
- A node with no log file answers 404, which the viewer shows as "not available for this entity".
  Capturing the console is not built: the server is not the nodes' parent.
- The host's logs are not merged; they answer 404.

## 8. Foxglove

The extension reads the same routes. It differs from the web UI in these points, read in its code:

- It ignores the inline `value`, so each row is read with a click. That is its own design.
- It reads a type only from `x-medkit.ros2.type`. It offers Publish on a topic with a type that the app
  subscribes; a `PUT` is answered 501 and changes nothing.
- It names the app of a fault with `-` for `_`, so clearing a fault of `ekf_localizer` asks for
  `ekf-localizer`. A node name never holds `-`, so the server reads `-` in an app's id as `_`.
- It shows a fault that passed (`PREPASSED`) as active. No status of medkit's changes that without
  calling it cleared; it goes to the design of the fault page.

## 9. Checks

- Table tests on the pure mappings: state to rows, state to lamp, log line to entry, host figures.
- The contract test of §4.
- Parameters and logs: a test starts a node with a file that uses an include and a `${NAME}` the
  server does not have.
- By hand at the end of each step: both clients against the Autoware stack of the playground. A screenshot goes in the pull request.
- Cost: `hypha top` of the server with 26 nodes, before and after, in the pull request.

## 10. Delivery

One issue per step, under #822. Each pull request stays under the size gate; step 1 is two: the move,
then the data.

Left to the builder: module names, wording of the values, number formats, the fixture's form.

## 11. Open question for the owner

Where do the nodes of a tram log: to files, or to the console that systemd or `hypha launch`
collects? §7 as written reads files. If the answer is the console, step 3 reads the systemd journal
or waits. Steps 1 and 2 do not depend on it.
