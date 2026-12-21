# Diagnostics for technicians

`hypha_sovd` keeps the fault memory of a vehicle and serves it over SOVD (ISO 17978) to a
technician's screen (#822). It answers in the shape of ros2_medkit 0.7, so the medkit web UI and
its Foxglove panel show a hypha system.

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
- It has no configuration file. It finds the nodes in the registry and their checks in `~/state`.
- It is one more subscriber: it reads `~/state` and adds no work to the data path (FSR-22). It
  subscribes to another topic only while a technician reads it, one read at a time.
- It uses little: the bus thread, one HTTP thread, and one thread per open fault stream, at most 4.
  A fifth stream is answered 503. Its memory is bounded by 256 records and 64 kept stream events.

## Routes

All routes are under `/api/v1`. A resource that is not built answers 501 with
`error_code` `not-implemented`.

| Route | Answer |
|---|---|
| `GET /`, `/health`, `/version-info` | The server, its capabilities (`discovery`, `data_access`, `faults`) and the SOVD version |
| `GET /components` | The host, the one component |
| `GET /components/{host}/status`, `/apps/{id}/status` | `{"status": "ready"}` while the node runs, or while any node of the host runs; `notReady` otherwise |
| `GET /components/{host}/hosts`, `/subcomponents` | Every app, as `GET /apps`; an empty list |
| `GET /components/{host}/faults`, `/data`, `/data/{item}` | The faults and the topics of every app, as the routes of one app |
| `GET /areas`, `/functions` | Empty lists |
| `GET /apps`, `/apps/{id}` | Every node seen, online or not; a node with stored faults stays listed |
| `GET /apps/{id}/data` | What software it runs (`identData`: `executable`, `pid`, `build_id`, `hypha_version`, `abi_revision`) and the topics it publishes (`currentData`) |
| `GET /apps/{id}/data/{item}` | An `identData` value as `{"id", "data": {"value"}}`, or the next sample of a topic as `{"id", "data": {...}}`, decoded by its schema with `hypha_sdk::reflect`. A topic is escaped as `%2Fgnss%2Ffix`, or named without its first `/` as `gnss%2Ffix`, as the web UI does. No sample within 1.5 s answers 503 |
| `GET /faults`, `/apps/{id}/faults` | The stored faults; `?status=confirmed` the active ones, `?status=pending` those that passed |
| `GET /apps/{id}/faults/{code}` | One fault, with its SOVD status and last message. Escape the `/` of a code as `%2F` |
| `DELETE /faults`, `/apps/{id}/faults`, `/apps/{id}/faults/{code}` | Clear; answers 204 |
| `GET /faults/stream` | Server-sent events `fault_confirmed`, `fault_updated` (passed) and `fault_cleared`, with `id:` for `Last-Event-ID`. A stream that names an id gets the kept events after it; one that names an id of an earlier start of the server gets every kept event |

A fault's `status` is `CONFIRMED` while it fails and `PREPASSED` once it passed and waits for a
clear (SOVD `passive`). Its `description` is the check's description and its last message.
Severity is 1 (`WARN`) or 2 (`ERROR`).

## What becomes a fault

A developer writes checks (#819). The check's name is the fault code, `CHECK:<name>`. Its
description is the fault's name, and its message is what the technician reads.

| Source | Code | Fault while |
|---|---|---|
| A declared check | `CHECK:<name>` | `ERROR` or `STALE`; `WARN` is a fault of severity warning |
| A node | `NODE_DEAD` | It reported since the server started and is dead now, or silent for 3 s |
| The server | `FAULT_MEMORY` | The memory file could not be read or written; stored at once. It passes at the next write that succeeds |

A required input that is stale is not a fault yet: it shows in the node's state (`hypha doctor`).
While a node is dead or silent its checks say nothing, so its check faults pass and `NODE_DEAD`
stands for them.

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
| `warn` | `fault_confirmed: <app> <code>: <message>` |
| `info` | `fault_updated` (it passed) and `fault_cleared`, in the same form |
| `info` | A clear or a topic read that was answered, as `<method> <url>: <status>`; a fault stream that opened or closed |
| `warn` | A reply of 500 or 503; a fault stream that was refused |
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
