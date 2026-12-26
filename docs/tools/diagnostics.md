# Diagnostics for technicians

`hypha_sovd` shows a technician how a hypha system is now and what went wrong in it (#822): the
health and load of every node, its topics, parameters and log, and a fault memory that survives power-off. It answers in
the shape of ros2_medkit 0.7, which is based on SOVD (ISO 17978), so the medkit web UI and the medkit
extension of Foxglove are its screens. It does not claim to conform to SOVD.

## Running it

```sh
hypha_sovd --state-dir /var/lib/hypha_sovd [--address 127.0.0.1:8080]
```

- Run one server per host and domain, as a unit of the same launch file as the nodes. It stops with
  them, so a normal shutdown stores no burst of dead nodes.
- It binds to loopback by default. A technician reaches it through SSH port forwarding or the
  vehicle's service port. Whoever reaches it may read and clear.
- Every answer carries `Access-Control-Allow-Origin: *`, and a preflight `OPTIONS` answers 204.
  So a browser page of any origin, such as the medkit web UI, may read and clear.
  The preflight allows `PUT` and `POST` too. The server refuses each of them, and the page shows why.
- Every answer carries `Connection: close`, so a client opens a connection for each request.
- It has no configuration file. It finds the nodes in the registry and their checks in `~/state`.
- It is one more subscriber: it reads `~/state` and adds no work to the data path (FSR-22). It
  subscribes to another topic only while a technician reads it, one read at a time.
- It uses little: the bus thread, the HTTP thread, and one thread per connection, at most 64. The
  next connection waits. At most 4 of them are fault streams; a fifth is answered 503. Its memory is
  bounded by 256 records and 64 kept stream events.
- A client that stalls does not hold the others. It has 10 s to send the head of its request, at most
  16 KiB, and 10 s to receive the answer. A stream ends when its client makes no room for 10 s.
- The body of a request is not read before the answer: no route takes one.

## Routes

All routes are under `/api/v1`. A resource that is not built answers 501 with
`error_code` `not-implemented`.

| Route | Answer |
|---|---|
| `GET /`, `/health`, `/version-info` | The server, its capabilities (`discovery`, `data_access`, `configurations`, `faults`, `logs`) and the SOVD version |
| `GET /components` | The host, the one component |
| `GET /components/{host}` | The host, with a `description` such as `26 nodes: 24 ready, 1 waiting, 1 degraded. CPU 34 %, memory 5.1 of 16.0 GiB` |
| `GET /components/{host}/status`, `/apps/{id}/status` | `{"status": "ready"}` or `notReady`: see [Ready](#ready) |
| `GET /components/{host}/hosts`, `/subcomponents` | Every app, as `GET /apps`; an empty list |
| `GET /components/{host}/faults` | The faults of every app |
| `GET /components/{host}/data`, `/data/{item}` | The load of the host, its nodes and the topics of every app: see [Data](#data) |
| `GET /areas`, `/functions` | Empty lists |
| `GET /apps`, `/apps/{id}` | Every node seen, online or not; a node with stored faults stays listed |
| `GET /apps/{id}/data` | The health, load, software and topics of the node: see [Data](#data) |
| `GET /apps/{id}/data/{item}` | One item, its value in `data`. A topic gives its next sample, decoded by its schema with `hypha_sdk::reflect`; no sample within 1.5 s answers 503. A topic is escaped as `%2Fgnss%2Ffix`, or named without its first `/` as `gnss%2Ffix`, as the web UI does |
| `GET /apps/{id}/configurations`, `/configurations/{name}` | The parameters of the node, or one: see [Parameters](#parameters). The host has none and answers an empty list |
| `PUT`, `DELETE .../configurations`, `/configurations/{name}` | 403: parameters are read-only |
| `GET .../operations` | An empty list, for an app and the host: hypha has none to offer |
| `GET /apps/{id}/logs` | The newest entries of the node's log file: see [Logs](#logs). The host answers 404 |
| `GET /apps/{id}/logs/configuration` | The bounds of that list. A `PUT` answers 501: they are fixed |
| `GET /faults`, `/apps/{id}/faults` | The stored faults; `?status=confirmed` the active ones, `?status=pending` those that passed |
| `GET /apps/{id}/faults/{code}` | One fault, with its SOVD status and last message. Escape the `/` of a code as `%2F` |
| `DELETE /faults`, `/apps/{id}/faults`, `/apps/{id}/faults/{code}` | Clear; answers 204 |
| `GET /faults/stream` | Server-sent events `fault_confirmed`, `fault_updated` (passed) and `fault_cleared`, with `id:` for `Last-Event-ID`. A stream that names an id gets the kept events after it; one that names an id of an earlier start of the server gets every kept event |

The Foxglove extension writes `-` for the `_` of a node's name when it clears a fault. A node's name
holds no `-`, so the server reads `-` in the id of an app as `_`.

A fault's `status` is `CONFIRMED` while it fails and `PREPASSED` once it passed and waits for a
clear (SOVD `passive`). Its `description` is the check's description and its last message.
Severity is 1 (`WARN`) or 2 (`ERROR`).

## Data

A row that is not a topic has its value inline as `value`, one line of text. An item opened alone
has the facts apart, and a health item the UTC time of its report. A fact that is not known has no
row. Every item has `x-medkit.access` `read`.

| `id` of an app | Category | `value`, as an example |
|---|---|---|
| `state` | `x-hypha-health` | `DEGRADED at 14:32:05 UTC: no position`; the state the step returned, with its reason |
| `check:<name>` | `x-hypha-health` | `ERROR: only 3 satellites in view`; every declared check, also `OK` and `NOT_SET` |
| `input:<topic>` | `x-hypha-health` | `STALE, 1.80 s old, 3 dropped`; every required input |
| `cpu`, `memory`, `uptime` | `sysInfo` | `34.2 %` of one core, `212.0 MiB` resident, `3 h 12 min` |
| `executable`, `pid`, `build_id`, `hypha_version`, `abi_revision` | `identData` | What software it runs |
| `<topic>` | `currentData` | None: a value costs a subscription, so it is read when it is opened |

| `id` of the host | Category | `value`, as an example |
|---|---|---|
| `cpu`, `uptime` | `sysInfo` | `34.2 %` of all cores, `2 d 3 h` |
| `memory`, `shared_memory`, `disk` | `sysInfo` | `5.1 of 16.0 GiB`; `/dev/shm`, and the file system of the state directory |
| `nodes` | `x-hypha-health` | `26 nodes: 24 ready, 1 waiting, 1 degraded` |
| `<topic>` | `currentData` | None |

- The health is what the node reported last in `~/state`. For a node that is dead or silent every health
  row says so, as `OK, silent since 2026-12-21 14:32:05 UTC`. A node that sends none has no health rows. A
  new process under the name does not show the report of the one before.
- A topic is listed when the node publishes or subscribes it, with `x-medkit.ros2.type` and
  `direction` (`publish`, `subscribe`, `both`) and the counts of its publishers and subscribers. The
  type is left out until it is resolved, and for a topic that carries several schemas.
- An input that comes in two schemas is two rows, `input:<topic>:<first 8 digits of the MD5>`.
- The CPU, memory and uptime of the host, and the uptime of a node, come from Linux's `/proc`; other
  systems leave them out.
- The CPU, memory, uptime and build id are read by the pid that the node gives. In a container of its
  own a node counts its pids apart, so the server leaves these rows out unless that pid runs the
  node's executable. Two containers that run the same executable under the same pid are not told
  apart. To see the load of every node, let the containers and the server share a PID namespace.
- The server reads all of this once a second.
- The web UI reads the list of an app once, when the app is opened, and shows the values of the host
  only when a row is opened. Foxglove shows every value only when its row is opened.

## Parameters

An app shows the parameters that the node's file sets. The node does nothing for it: the server finds
the file in Linux's `/proc` and loads it as the node does, with its includes and with the variables of
the node for `${NAME}`.

- Whoever reaches the server reads every parameter, also a value that came from a variable. Keep no
  secret in a parameter file.
- A parameter is read-only (`read_only`). A node reads its file once, when it starts.
- The file is the one argument of the process, and ends in `.toml`.
- The server reads the file once, when it first sees the process. A later edit does not show until the
  node starts again.
- When the file, or one it includes, changed after the node started and before the server read it, each
  parameter has the `description` "the file changed after the node started; the node may use another
  value". The web UI shows it. Foxglove shows no description. A symbolic link that was set to another
  file is not noticed.
- The list holds what the file says. The default of a key that the file leaves out is not known, and a
  key that the code skips with `ignore()` looks as any other. The `[log]` table is left out.
- The tables of a list are flattened, as `sensors[0].rate`. An empty list, and one that mixes types, has
  the type `array`. An integer beyond 2^53 is sent as text, because a browser would round it.
- When the parameters are not known, the list is empty and `x-hypha.reason` says why: the node does not
  run, it was started without a file, the file does not load, the server may not read the process, or
  the node has another file under that name, as in a container. Neither client shows the reason, so the
  server logs it.

## Logs

An app shows the log file that the node's `[log]` table names ([logging](../cpp-api/logging.md)). The
node does nothing for it.

- Only a file is read, never the console: where that goes depends on what started the node. A node
  without a `[log.sink]` answers 404, with the reason in `message`, and the web UI says "Logs not
  available for this entity". To show its log, give it a sink:

  ```toml
  [log.sink.main]
  path = "log/gnss_driver.log"   # its own path: a second process cannot open the same file
  ```

- Of several sinks, the one with the lowest level is read, with its rotated files.
- An answer holds the newest 200 entries, oldest first. `severity` (`debug`, `info`, `warning`,
  `error`, `fatal`) leaves out the lower ones, and `context` those whose module and node do not hold it.
- It looks at the last MiB of the files. A filter finds no entry that is older, so an empty list of
  errors does not say that there never was one.
- `context.function` is the module. `trace` is sent as `debug`. The simulated time is left out.
- Nodes that share a process share its log, so each of them shows the lines of all.
- The server learns the path as it learns the parameters, when it first sees the process, with the same
  limits. It keeps the path when the node dies, until the server stops.
- Whoever reaches the server reads the log. Write no secret to it.

## Ready

A node is `ready` while it runs, its report is not older than 3 s and its state is `READY`. A
node that runs and never sent a state is `ready`. One that restarted and does not report is not. The host is `ready` when every node that runs is, and
at least one does.

## What becomes a fault

A developer writes checks (#819); [nodes.md](../cpp-api/nodes.md#27-application-status-hyphacheck)
says how to write one that helps. The check's name is the fault code, `CHECK:<name>`. Its
description is the fault's name, and its message is what the technician reads.

| Source | Code | Fault while |
|---|---|---|
| A declared check | `CHECK:<name>` | `ERROR` or `STALE`; `WARN` is a fault of severity warning |
| The state of a node | `STATE` | Its step returned `DEGRADED`, and no check of the node is at `ERROR` or `STALE`: a failed check already says what is wrong. The reason is the message. `WAITING` is no fault, since each start passes through it |
| A node | `NODE_DEAD` | It reported since the server started and is dead now, or silent for 3 s |
| The server | `FAULT_MEMORY` | The memory file could not be read or written; stored at once. It passes at the next write that succeeds |

A required input that is stale is no fault: it shows as a row of the node's data and in `hypha doctor`.
While a node is dead or silent its checks and its state say nothing, so their faults pass and
`NODE_DEAD` stands for them.

A node that reads `/clock` reports by simulated time, so its 3 s count only while `/clock` goes on, and
never faster than the host's clock. A replay that stops, runs slowly or ends makes no node silent. A
node that takes part in a lockstep replay and hangs stops `/clock` itself. That is no fault here:
`hypha play` names the node it waits for.

## Rules

- A fault is stored after 2 failing reports in a row. Nodes report once a second.
- A stored fault stays, active or not, until a technician clears it. Clear removes the record. A
  fault that still fails is stored again after 2 reports.
- A record holds the code, the name, the worst severity, whether it fails now, the times it
  became active since the last clear, the first and last time, and the last message.
- A time is the boot number, the nanoseconds since that boot and UTC as the host had it. UTC can
  be wrong before the host's time is set; boot and time since boot order the records then.
- The memory holds 256 records. When it is full, the oldest record that is not active goes first,
  and the loss is counted. When all are active, the new fault is not stored and is counted.
- The engine reads no clock. The rules are in `apps/hypha_sovd/src/fault.rs`.

## What it logs

The server writes to the logging engine as module `hypha_sovd`, on standard error
([logging](../cpp-api/logging.md)). It has no `[log]` table, so the defaults hold: `debug` and above
show.

| Level | Line |
|---|---|
| `info` | The start, with the address, the host, the boot number, the faults remembered and the state directory; the stop |
| `info` | An app that came online, with its pid and executable, or went offline |
| `info` | Why an app that runs shows no parameters or no log, once per process |
| `warn` | `fault_confirmed: <app> <code>: <message>` |
| `info` | `fault_updated` (it passed) and `fault_cleared`, in the same form |
| `info` | A clear or a topic read that was answered, as `<method> <url>: <status>`; a fault stream that opened or closed |
| `warn` | A reply of 500, or of 503 to a topic read; a fault stream that was refused |
| `error` | The fault memory could not be written |
| `debug` | A reply of 4xx or 501; each write of the fault memory, with its generation and record count |
| `trace` | Every other reply. A screen polls, so these are off by default |

## The file

- The memory is one file, `faults`, in the server's state directory. It is written whole: to
  `faults.tmp`, synced, the old file renamed to `faults.prev`, the new one to `faults`, and the
  directory synced.
- Each file has a format version, a generation that counts the writes, and a CRC-32C.
- At start the server takes the newest file that verifies. If the current file does not verify,
  the server says so as a fault of its own. It never guesses a record. The bad file is not
  changed; the next write renames it to `faults.prev`, and the write after that replaces it.
- A new fault and a clear are written at once. A pass, and the last time and message of a fault
  that still fails, are written at most once every 10 s and at a clean stop.
- The format is in `apps/hypha_sovd/src/memory.rs`.

## Versions

The build id is the GNU build id note of the node's executable, read from `/proc/<pid>/exe`
once per process. The server must be allowed to read that file: run it as the nodes' user or as
root. `hypha_version` and `abi_revision` are those the server was built with.

## The clients

The answers are made for the web UI at `c3ec5c65` and the Foxglove extension at `00e5372e`, and for
`spec/openapi.yaml` of `ros2_medkit_clients` at `0245d2c0`. `contract_tests.rs` checks that the
answers hold the fields that specification requires, with their types. A new kind of answer joins it.

- A field is one that medkit defines. If medkit has none, it is one of SOVD. If neither has one, its
  name starts with `x-hypha`.
- `api.rs` and the modules split from it hold the form for medkit. The fault memory and `system.rs`
  hold none, so another form is one more mapping.
- Foxglove shows a fault that passed as active.
- Foxglove offers Publish on a topic that the app subscribes. The server answers 501 and sends nothing.

## What it does not do

| Left out | Why |
|---|---|
| A configuration file: fault texts, lists of topics or parameters | It is a second place to edit, and it drifts from the code |
| A call to report a fault | A check is the one way a node says what is wrong |
| Writing a parameter | A node reads its parameters once, at start ([features.md](../features.md#5-not-in-hypha)) |
| Starting an operation, such as a self-test | hypha has none to offer |
| A recording for each fault | `hypha record --ring` keeps the last seconds and writes them on a trigger ([recording.md](recording.md)) |
| Users, roles and locks | It binds to loopback; who reaches the port is decided outside |
| Groups of nodes (`/areas`), other hosts of a vehicle | hypha records no group, and a domain is one host |
| Strict SOVD under `/sovd/v1` | No client needs it |
