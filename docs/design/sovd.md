# SOVD diagnostics for a deployed system

Status: proposal, 2026-12-17, for the owner's decision. Extends the plan of #822. Nothing here is
built. Fold this note into `docs/tools/` or delete it once the work lands.

#822 plans a read-only SOVD server with fault clear. This note keeps that plan as its first step. It
adds what a vehicle in service needs: a fault memory that survives power loss, a parameter store,
controlled restarts, and identification of what is installed. SOVD is ISO 17978 (ASAM SOVD 1.0).

The SOVD facts below were read on 2026-12-17 in the code of two open implementations: ros2_medkit
0.7.2 with its clients, and Eclipse OpenSOVD (`opensovd-core` 0.1, `fault-lib`, the classic
diagnostic adapter). Nothing was checked against the ISO text or ASAM's OpenAPI document.

## 1. Rules this design keeps

| Rule | Source | Effect here |
|---|---|---|
| A tool adds no work to the data path | FSR-22 | The server is one more subscriber. It writes files and asks the supervisor. It never writes into a node. |
| Parameters are read once, at start | `features.md` §5 | A stored parameter takes effect at the next start of its node. There is no parameter server. |
| A refused configuration ends the node with exit 78 | `features.md` §3.1 | The node stays the one judge of a value. The server uses exit 78 to roll a change back. |
| Fault debounce is system policy, not transport | #822, rejected list | The fault engine is in the server, not in the node runtime. |
| One rule set per question | `features.md` rule 1 | `hypha top`, `hypha doctor` and the server share the findings of `health.rs`. |
| A test never asserts elapsed time | #64 | The engine counts state reports and boots. It reads no clock to decide. |

## 2. Shape

`hypha_sovd` is one process per host and domain, in Rust over `hypha_sdk`. It has four parts:

| Part | Does | Depends on |
|---|---|---|
| Model | Builds the entity tree from the units file and the node registry | `hypha_sdk` |
| Fault engine | Turns findings into fault records: debounce, status bits, aging. Pure: no I/O, no clock | nothing |
| Stores | Fault memory and parameter layers as files under one state directory | `std`, CRC-32C of `hypha_wire` |
| HTTP face | SOVD routes, JSON, the event stream, locks, roles | one HTTP server crate (question 2) |

The state directory is `/var/lib/hypha/<domain>/` by default: `faults/`, `config/`, `audit.log`.

### Entities

| SOVD entity | hypha source |
|---|---|
| Component | The host. Later, each device of a gateway route as a subcomponent. |
| App | One per unit of the units file, joined with the registry node of the same name. |
| Area | An optional `area` key of a unit. No key, no areas. |
| Function | Not built. |

An app exists while the units file names it, also when its process is gone. Its stored faults and
parameters stay reachable. A registry node that no unit names is listed as an app without control.

## 3. Fault memory

### 3.1 Monitors

A monitor is one thing that passes or fails. The server makes one from each of these:

| Monitor | Passes | Fails | Not completed |
|---|---|---|---|
| A declared check (#819) | `OK`, `WARN` | `ERROR`, `STALE` | `NOT_SET` |
| A required input | `USABLE` | `NEVER_ARRIVED`, `STALE`, stagnant | no state yet |
| A node's state stream | a state arrived | `STATE_SILENT`, `NODE_DEAD` | unit not started |
| A unit of the supervisor | running | restarted, gave up, exit 70, exit 78 | unit not started |
| A loss counter (`dropped`, `rejected`, `undecodable`, log lines) | no increase | increase since the last report | no state yet |
| The server's own stores | written and read back | write refused, record lost | never |

The fault code is the finding code and its subject: `CHECK:gnss/fix`, `INPUT_STALE:/scan`,
`UNIT_GAVE_UP`. It is unique inside its app. #819 gives the catalog: every check and input of a node
is in its `~/state`, with a description, before it ever fails. A `WARN` check is a fault of severity
warning that never confirms.

### 3.2 Record

Each fault record holds the fields SOVD names, with the status keys of ISO 14229-1 so that existing
testers read them:

| Field | Content |
|---|---|
| `code`, `fault_name`, `severity` | The code above; the check's description; error or warning |
| `status.testFailed` | The monitor fails now |
| `status.pendingDTC` | Failed in this or the last operation cycle |
| `status.confirmedDTC` | Passed the debounce; stays until cleared or aged |
| `status.testFailedSinceLastClear`, `testNotCompletedSinceLastClear` | As named |
| `status.testFailedThisOperationCycle`, `testNotCompletedThisOperationCycle` | As named |
| Occurrence counter | Fail edges since the last clear, saturating |
| First and last occurrence | Operation cycle number, nanoseconds since boot, and UTC as the host had it |
| Healed cycles | Operation cycles without a fail since the last one, for aging |
| `environment_data.snapshots` | The check's message and level, the node state row, and the latest sample of each snapshot topic, taken at the first confirmation and at the latest one |
| `environment_data.extended_data_records` | The counters and occurrences above |
| Bulk data | The name of the ring recording of #823 that the confirmation triggered |

UTC on a vehicle can be wrong before time is set. The cycle number and the boot time order records
when UTC cannot.

### 3.3 Engine rules

- Debounce counts state reports. A fault confirms after `confirm_reports` failing reports in a row
  and heals after `heal_reports` passing ones. Defaults 2 and 10; a `[faults."<pattern>"]` table of
  the server's file overrides them. Nodes report once a second, so 2 reports are about 2 s.
- An operation cycle is one boot of the host. The server compares the kernel's boot id with the stored one.
- A confirmed fault ages out after `aging_cycles` cycles (default 40) with no fail. It is then removed and counted.
- Clear removes the record and sets `testNotCompletedSinceLastClear`. A fault that still fails confirms again.
- The memory holds `max_faults` records (default 256). When full, the oldest healed record goes
  first, then the lowest severity. A displaced record is counted and raises `FAULT_MEMORY_FULL`.

A fault shorter than one report is invisible in levels alone. So this note asks #819 for one more
field per check and per input: a counter of fail edges since the node started (NFR-13 wrap). The
server reads an increase as an occurrence even when the level is `OK` again.

### 3.4 Persistence

- The memory is one file, written whole: temporary file, `fsync`, rename, `fsync` of the directory.
  Two generations are kept. Each has a format version, a write counter and a CRC-32C.
- At start the server takes the newest generation that verifies. If it took the older one it raises
  `FAULT_MEMORY_RECOVERED`. If none verifies it keeps the bad files, starts empty and raises
  `FAULT_MEMORY_LOST`. It never guesses a record. An unknown format version refuses the start.
- A first confirmation and a clear are written at once. Counter updates are written at most once
  per `flush_seconds` (default 10) and at a clean stop. This bounds flash wear: a fault that toggles
  costs 6 writes a minute, not one per edge.
- A fault that starts and ends while the server is down is seen only through the edge counter.

## 4. Parameter store

SOVD `configurations` map to the node's TOML parameters. The store is files; the node does not know
it exists. Neither reference stores parameters: medkit writes a ROS 2 parameter of the running node
and resets it to the value it cached at start, and OpenSOVD's configurations are stubs.

### 4.1 Layers

| Layer | File | Written by |
|---|---|---|
| Released | `/opt/hypha/etc/<node>.toml`, read-only | The software package |
| Service | `<state>/config/<node>.toml`: `include = ["<released file>"]` and the changed keys | The server |

The unit starts its node with the service file. The loader's existing rules do the rest: the
nearest file wins, a key cannot change between a value, a list and a table, and `origin_of` tells
which layer set a key. An include may be an absolute path.
The loader needs no change.

### 4.2 Writing a value

1. The server's file lists the keys a tester may write: `[configurations.<node>] keys = ["max_speed", "log.level"]`.
   Any other key is read-only. `ports.*` and `node.name` are never writable.
2. `PUT .../configurations/<key>` needs the lock of the app and the role `configurator`. The server
   writes the value into a candidate file and checks it with the loader (`hypha param validate`).
   The answer says the value is pending. Nothing running changes.
3. `DELETE` on a key removes its override in the candidate; `DELETE` on the collection removes all.
   The released value shows again.
4. Apply is the restart of the app (§5). The server keeps the active file as `previous`, makes the
   candidate active and restarts the unit.
5. The node judges the values as on any start. On exit 78, or when the supervisor gives up before the
   node first reports a state, the server puts `previous` back, restarts, and raises `CONFIG_REJECTED`
   with the node's refusal text. Otherwise the change is committed and `previous` is kept for one manual revert.

The allow-list holds names only. Ranges stay in the node (`hypha::constraints`), in one place.
`GET` shows, for each key: the active value, its layer, and the pending value if any. Every write,
apply, rollback and clear is one line of `audit.log`: UTC, cycle, token subject, what, result.

### 4.3 Values a node writes itself

A node cannot store a value across a restart today (a learned calibration, operating hours). This
note proposes no node API for it. If applications need it, the same store can retain topics: the
server keeps the last sample of each listed latched topic on disk and publishes it again, latched,
on `<topic>/retained` after a boot. The node reads it as an input. SOVD shows such a value as
`storedData` and clears it with `clear-data/learned-data`. Question 5.

## 5. Control

| SOVD resource | hypha action | Needs |
|---|---|---|
| App `status/start`, `restart`, `shutdown` and the two `force-` forms | The supervisor starts or stops the unit | Role `configurator`, the app's lock, the interlock |
| `locks` | One holder per app or component, with an expiry | Role `operator` or higher |
| `operations/record-snapshot` | Triggers the ring recorder (#823) | Role `operator` |
| `operations/doctor` | Runs the checks of `hypha doctor` and returns the findings | Role `viewer` |
| Fault clear | §3.3 | Role `operator` |

- The interlock: `[interlock] topic = "/vehicle/standstill"`. A restart or an apply is refused unless the
  newest sample of that `std_msgs/Bool` topic is true and inside its `silence_ms`. No table, no interlock.
- The server needs two things from the supervisor: restart one unit, and the last exit of one unit
  (code or signal, restart count, gave up). `hypha launch` prints these in a tmux window only. #664
  leaves open whether one supervisor process or systemd units replace the tmux mode. This note waits
  for that decision and then uses its interface. Question 3.

## 6. What else of SOVD is used

| Resource | Use | Step |
|---|---|---|
| `data`, current | Latest sample of a node's topics, decoded by `hypha_sdk::codec` | 1 |
| `data`, identification | Per app: binary build id, `abi.revision`, the hash of the released and of the service parameter file. Per component: hypha version, units file hash | 1 |
| `data`, system | Shared memory of the domain, CPU and memory per unit (`proc_usage.rs`) | 2 |
| `faults` and its event stream | §3 | 1 |
| `configurations` | §4 | 3 |
| `status`, `locks`, `operations` | §5 | 3 |
| `logs` | `hypha_log` files, and `audit.log`. `log.level` is a parameter of §4, not a second log configuration | 4 |
| `bulk-data` | Ring recordings (#823) as one category, replayable in lockstep; log files as another | 4 |
| `docs` | The OpenAPI description of what this server answers | 1 |
| Forwarding | One server of a vehicle lists the servers of the other hosts as components and forwards to them (a static list) | 5 |
| `updates` | Not built. The platform's updater (RAUC, SWUpdate, Mender) installs software; the server reports what is installed. Question 4 | no |
| `modes`, `scripts`, `data-lists`, `triggers`, cyclic subscriptions, communication logs, `data` write | Not built; answered 501, which medkit's clients handle (#822) | no |

Access: the server binds to loopback by default, as medkit does without authentication, and trusts
a reverse proxy for TLS and for the token check; the proxy passes the subject and the role. The roles
have medkit's names: `viewer` reads, `operator` also clears and records, `configurator` also writes
parameters and restarts, `admin` is the same as `configurator`. Question 2 covers the alternative.

### Two wire shapes

The engine and the stores hold one model. The answer shape is a mapping at the HTTP face, because
the two references differ where a client can see it:

| Point | medkit 0.7 | OpenSOVD 0.1 |
|---|---|---|
| Base path | `/api/v1` | `/sovd/v1` |
| `version-info` | `{"items": [...]}`, SOVD 1.0.0 | `{"sovd_info": [...]}`, SOVD 1.1.0 |
| Fault list item | `fault_code`, `severity_label`, `reporting_sources`; filter `?status=confirmed` | `code`, `fault_name`, `status` map; filter `status[key]=value` |
| Status values | strings `"0"`, `"1"`, and `aggregatedStatus` | booleans in the adapter, strings in `fault-lib` |
| Severity | 3 is the worst | the lower number is the worse |
| Logs | `/logs`, `/logs/configuration` | `/logs/entries`, `/logs/config` |
| Error codes | `vendor-error`, `entity-not-found` | `vendor-specific`, `sovd-server-failure` |
| Token routes | `/auth/authorize`, `/auth/token` | `/authorize`, `/token` |

Step 1 serves medkit's shape, since #822 is done when medkit's clients show a hypha system. They ask
at start for `/health`, `/`, `/version-info`, `/areas`, `/components`, `/apps`, `/functions`, `/faults`
and the stream `/faults/stream` (events `fault_confirmed`, `fault_updated`, `fault_cleared`,
`stream_reset`; resume by `Last-Event-ID`). The contract test reads `spec/openapi.yaml` of
`selfpatch/ros2_medkit_clients` at one pinned commit. Question 6 is the standard's shape.

## 7. Changes outside the server

| Change | Where | Why |
|---|---|---|
| Declared checks | #819, unchanged | Catalog, `NOT_SET`, `STALE` |
| A fail-edge counter per check and per required input | `hypha_msgs/NodeCheck`, `RequiredInput` (amends #819) | Faults shorter than one report |
| `~/state` published from Rust | #939 step 3, unchanged | Rust nodes get monitors too |
| Findings move from `apps/hypha_tools/src/health.rs` to `hypha_sdk` | `hypha_sdk` | One rule set for `top`, `doctor` and the server |
| Unit exit and restart interface | the supervisor, after #664 | §5 |
| Ring recorder trigger | #823, unchanged | Bulk data |

No C ABI function and no C++ header changes. The node runtime gets no fault or parameter code.

## 8. Steps

Each step is one or more pull requests under the size gate.

| Step | Content | Done when |
|---|---|---|
| 1 | The #822 scope on the persistent memory: entities, current and identification data, faults, stream, clear, `docs` | The #822 test passes. A confirmed fault is still listed, with its first occurrence, after the server is killed and started. It ages out after the set number of boots. Cutting the store file at any byte leaves a start with the older generation or `FAULT_MEMORY_LOST`. |
| 2 | Snapshot topics in environment data, system data, the edge counters | A fault of 100 ms between two reports is recorded once |
| 3 | Parameter store, locks, roles, restart, interlock, audit | A written value is read by the node after the apply. A refused value ends in the old value running and `CONFIG_REJECTED` stored. A write without the lock, the role or the interlock is refused. |
| 4 | Logs and bulk data | A fault names a recording that `hypha play` replays |
| 5 | Forwarding between hosts | One address shows two hosts |

Tests: the engine is a table and a `proptest` over report sequences. The store has the torn-write
test of step 1. The HTTP face has a contract test against one pinned OpenAPI document and boundary
tests of refusal. No test waits for a duration.

## 9. Questions for the owner

1. Placement. Recommended: `apps/hypha_sovd` in this repository, a crate of its own as
   `hypha_ros_bridge` is, so its HTTP crate stays out of `hypha_tools`. Reason: the fault memory and the
   parameter store are operating functions of a vehicle, tied to the supervisor and to `health.rs`.
   The other way: Hypha-playground, on the public Rust SDK.
2. The HTTP server crate. `Cargo.lock` already has `hyper`, `tokio` and `rustls` through the ROS
   bridge's `reqwest`. Recommended: `tiny_http` (blocking, as the tools are; no TLS; needs a yes),
   with TLS and tokens in a reverse proxy. The other ways: `hyper` with `tokio` (nothing new in the
   lock file, an async runtime in a tool); or a hand-written HTTP/1.1 server (no crate, more code to fuzz).
3. The supervisor interface of §5: decide #664's open point first, or add a restart signal and an
   exit report to today's per-unit supervisor.
4. `updates`: leave software installation to the platform updater, as recommended, or wrap it.
5. Node-written values (§4.3): needed by an application now, or left out.
6. The standard's shape (#822, question 4). Recommended: medkit's shape in step 1, and the ISO shape
   as a second mapping once a tester that needs it is named, written from the ISO 17978-3 OpenAPI
   document and not from another implementation. It replaces medkit's shape or sits on its own base
   path; that is decided then. Does the owner have the ISO or ASAM text?

## 10. Rejected

- A parameter server, or a write that changes a running node. It breaks the start-only rule, and a
  value that must change at run time is already an input topic.
- Ranges in the server's allow-list. They would repeat `hypha::constraints` and drift.
- A fault manager in the node runtime, and a fault report call for applications. #819 checks are the
  one way a node says what is wrong.
- A second process that owns the fault memory and offers it on a topic. Two processes and two new
  message types, to close a gap that the edge counter and a restart of one second already cover.
- A database for the fault memory (medkit uses SQLite). 256 records fit one file written whole.
- Building on Eclipse OpenSOVD's crates. They are not on crates.io and `deny.toml` allows no git
  source. Its server brings `axum` and a lock file of 346 packages. At 0.1 its fault clear answers 501
  and its configurations, locks and status are stubs. Its `fault-lib` is 0.0.1 and stores through
  S-CORE's `rust_kvs` over iceoryx2. Its `opensovd-models` is a reference for field names.
- An installer behind `updates`. The platform updater exists and is the place for signatures and A/B slots.
