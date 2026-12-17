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
| Convention before configuration | owner, 2026-12-17 | The server runs with the units file alone. It has no file of its own. A node extends the diagnosis in its code (§7). |

## 2. Shape

`hypha_sovd` is one process per host and domain, in Rust over `hypha_sdk`. It has four parts:

| Part | Does | Depends on |
|---|---|---|
| Model | Builds the entity tree from the units file and the node registry | `hypha_sdk` |
| Fault engine | Turns findings into fault records: debounce, status bits, aging. Pure: no I/O, no clock | nothing |
| Stores | Fault memory and parameter layers as files under one state directory | `std`, CRC-32C of `hypha_wire` |
| HTTP face | SOVD routes, JSON, the event stream | one HTTP server crate (question 2) |

It starts as `hypha_sovd --units <file> [--state-dir <dir>] [--listen <address>]`. The state
directory is `/var/lib/hypha/<domain>/` by default: `faults/`, `config/`, `audit.log`. The team that
writes the nodes also integrates them, so a setting that differs per fault or per node is not offered:
the node's code is the place to change.

### Entities

| SOVD entity | hypha source |
|---|---|
| Component | The host. Later, each device of a gateway route as a subcomponent. |
| App | One per unit of the units file, joined with the registry node of the same name. |
| Area, function | Not built. |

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
| A cycle counter (`missed_periods`, `step_failures`, `output_failures`, §8) | no increase | increase since the last report | no state yet |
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
| `environment_data.snapshots` | The check's message and level and the node's whole state, taken at the first confirmation and at the latest one |
| `environment_data.extended_data_records` | The counters and occurrences above |
| Bulk data | The ring recording of #823 that the confirmation triggered. It is the freeze frame: no list of snapshot topics exists |

UTC can be wrong before the host's time is set. The cycle number and the boot time order records then.

### 3.3 Engine rules

- Debounce counts state reports. A fault confirms after 2 failing reports in a row and heals after
  10 passing ones, at one report a second. The numbers of this section are constants of the server.
  A check that needs its own timing gets it in the node, where its freshness rule already is.
- An operation cycle is one boot of the host. The server compares the kernel's boot id with the stored one.
- A confirmed fault ages out after 40 cycles with no fail. It is then removed and counted.
- Clear removes the record and sets `testNotCompletedSinceLastClear`. A fault that still fails confirms again.
- The memory holds 256 records. When full, the oldest healed record goes first, then the lowest
  severity. A displaced record is counted and raises `FAULT_MEMORY_FULL`.
- The server records nothing while the supervisor stops the system. Without this rule every
  `hypha launch down` stores a burst of stale inputs. It needs the supervisor interface of §5.

A fault shorter than one report is invisible in levels alone. So `~/state` gets a counter of fail
edges per check and per input (§8). The server reads an increase as an occurrence even when the
level is `OK` again.

### 3.4 Persistence

- The memory is one file, written whole: temporary file, `fsync`, rename, `fsync` of the directory.
  Two generations are kept. Each has a format version, a write counter and a CRC-32C.
- At start the server takes the newest generation that verifies. If it took the older one it raises
  `FAULT_MEMORY_RECOVERED`. If none verifies it keeps the bad files, starts empty and raises
  `FAULT_MEMORY_LOST`. It never guesses a record. An unknown format version refuses the start.
- A first confirmation and a clear are written at once. Counter updates are written at most once
  per 10 s and at a clean stop. This bounds flash wear: a fault that toggles
  costs 6 writes a minute, not one per edge.

## 4. Parameter store

SOVD `configurations` map to the node's TOML parameters. The store is files; the node does not know
it exists. Neither reference stores parameters across a restart.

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

1. Every scalar and list key that the released file sets is writable. `ports.*`, `node.name` and
   `include` are not. A key the released file does not set cannot be added. There is no allow-list.
2. `PUT .../configurations/<key>` writes the value into a candidate file and checks it with the
   loader (`hypha param validate`). The answer says the value is pending. Nothing running changes.
3. `DELETE` on a key removes its override in the candidate; `DELETE` on the collection removes all.
   The released value shows again.
4. Apply is the restart of the app (§5). The server keeps the active file as `previous`, makes the
   candidate active and restarts the unit.
5. The node judges the values as on any start. On exit 78, or when the supervisor gives up before the
   node first reports a state, the server puts `previous` back, restarts, and raises `CONFIG_REJECTED`
   with the node's refusal text. Otherwise the change is committed and `previous` is kept for one manual revert.

6. After a software update the released file can differ from the one the service file was written
   for (the server keeps its hash). If the first start then ends with exit 78, the server moves the
   service file aside, starts the node on the released values and raises `CONFIG_DROPPED`.

Ranges stay in the node (`hypha::constraints`), in one place. `GET` shows, for each key: the active
value, its layer, and the pending value if any. Every write, apply, rollback and clear is one line
of `audit.log`: UTC, cycle, client address, what, result.

### 4.3 Values a node writes itself

A node cannot store a value across a restart today (a learned calibration, operating hours). No node
API is proposed. If an application needs it, a naming rule can do it: the server keeps the last
sample of a latched topic `~/retained/<name>` on disk and publishes it again after a boot on
`~/retained/<name>/stored`, which the node reads as an input. SOVD shows it as `storedData`. Question 5.

## 5. Control

| SOVD resource | hypha action |
|---|---|
| App `status/start`, `restart`, `shutdown` and the two `force-` forms | The supervisor starts or stops the unit |
| `operations/record-snapshot`, on the component | Triggers the ring recorder (#823) |
| `operations/doctor`, on the component | Runs the checks of `hypha doctor` and returns the findings |
| `operations/<name>`, on an app | The server sends on the node's `~/op/<name>/request` and answers with the sample of `~/op/<name>/reply`. A node that has the two topics has the operation |
| Fault clear | §3.3 |

- The interlock is the one setting, a key of the units file: `[sovd] interlock = "/vehicle/standstill"`.
  A restart or an apply is refused unless the newest sample of that `std_msgs/Bool` topic is true and
  fresh. No key, no interlock.
- The server needs three things from the supervisor: restart one unit, the last exit of one unit
  (code or signal, restart count, gave up), and the notice that the system stops. `hypha launch`
  prints exits in a tmux window only, and #664 leaves its future open. Question 3.

## 6. What else of SOVD is used

| Resource | Use | Step |
|---|---|---|
| `data`, current | Latest sample of a node's topics, decoded by `hypha_sdk::codec` | 1 |
| `data`, identification | Per app: binary build id, `abi.revision`, the hash of the released and of the service parameter file. Per component: hypha version, units file hash | 1 |
| `data`, system | Shared memory of the domain, CPU and memory per unit (`proc_usage.rs`) | 2 |
| `faults` and its event stream | §3 | 1 |
| `configurations` | §4 | 3 |
| `status`, `operations` | §5 | 3 |
| `logs` | `hypha_log` files, and `audit.log`. `log.level` is a parameter of §4, not a second log configuration | 4 |
| `bulk-data` | Ring recordings (#823) as one category, replayable in lockstep; log files as another | 4 |
| `docs` | The OpenAPI description of what this server answers | 1 |
| Forwarding | One server of a vehicle lists the servers of the other hosts as components and forwards to them (a static list) | 5 |
| `updates` | Not built. The platform's updater (RAUC, SWUpdate, Mender) installs software; the server reports what is installed. Question 4 | no |
| `locks`, roles, `modes`, `scripts`, `data-lists`, `triggers`, cyclic subscriptions, communication logs, `data` write | Not built; answered 501, which medkit's clients handle (#822) | no |

Access: the server binds to loopback, as medkit does without authentication. A person reaches it
through SSH port forwarding, which the team already has. Whoever reaches it may read and write.
Tokens, roles and locks come when someone outside the team gets access.

### Two wire shapes

The answer shape is a mapping at the HTTP face. The two references differ where a client sees it:

| Point | medkit 0.7 | OpenSOVD 0.1 |
|---|---|---|
| Base path | `/api/v1` | `/sovd/v1` |
| `version-info` | `{"items": [...]}`, SOVD 1.0.0 | `{"sovd_info": [...]}`, SOVD 1.1.0 |
| Fault list item | `fault_code`, `severity_label`, `reporting_sources`; filter `?status=confirmed` | `code`, `fault_name`, `status` map; filter `status[key]=value` |
| Severity | 3 is the worst | the lower number is the worse |
| Logs | `/logs`, `/logs/configuration` | `/logs/entries`, `/logs/config` |

Step 1 serves medkit's shape (#822). Its clients ask at start for `/health`, `/`, `/version-info`,
`/areas`, `/components`, `/apps`, `/functions`, `/faults` and the stream `/faults/stream` (events
`fault_confirmed`, `fault_updated`, `fault_cleared`, `stream_reset`; resume by `Last-Event-ID`). The contract
test reads `spec/openapi.yaml` of `selfpatch/ros2_medkit_clients` at one pinned commit. Question 6.

## 7. How a node extends the diagnosis

The person who writes the node adds to the diagnosis in the node's code. Nothing else is edited.

| To add | The node gets | SOVD shows |
|---|---|---|
| A fault | A declared check (#819) | `faults/CHECK:<name>`, named by the check's description |
| A value to read | An output topic | `data/<topic>` |
| Detail for a fault | An output topic with a typed message; a check's message holds 256 bytes | The recording of the fault holds it |
| A writable parameter | A key it reads with `config()` and the released file sets | `configurations/<key>` |
| An operation (a self-test, a calibration run) | An input `~/op/<name>/request` and an output `~/op/<name>/reply`, for example the halves of `std_srvs/Trigger` | `operations/<name>` |
| A device that is not a node | A check per device in its driver node | A fault of that app |

## 8. Changes outside the server

| Change | Where | Why |
|---|---|---|
| Declared checks | #819, unchanged | Catalog, `NOT_SET`, `STALE` |
| `fail_edges` per check, `not_usable_edges` per required input | `hypha_msgs/NodeCheck`, `RequiredInput` | Faults shorter than one report |
| A row per cycle: `name`, `steps`, `missed_periods`, `overruns`, `step_failures`, `output_failures`, `max_step_nanos` | `hypha_msgs/NodeState`, from the `CycleHealth` the node already keeps | A late or failing control loop is a fault |
| `started_nanos`; `INPUTS_USABLE` renamed `READY` | `hypha_msgs/NodeState` | A restart is told from a counter wrap; checks count for the state since #121 |
| A report on each change of the state, beside the one each second | `hypha_node` | A fault shows without a second of delay |
| `~/state` published from Rust | #939 step 3, unchanged | Rust nodes get monitors too |
| Findings move from `apps/hypha_tools/src/health.rs` to `hypha_sdk` | `hypha_sdk` | One rule set for `top`, `doctor` and the server |
| Unit exit and restart interface | the supervisor, after #664 | §5 |
| Ring recorder trigger | #823, unchanged | Bulk data |

The message changes go into the one message change of #819, so the MD5 changes once. Beyond #819,
no C ABI function and no C++ header changes. The node runtime gets no fault or parameter code.

## 9. Steps

Each step is one or more pull requests under the size gate.

| Step | Content | Done when |
|---|---|---|
| 1 | The #822 scope on the persistent memory: entities, current and identification data, faults, stream, clear, `docs` | The #822 test passes. A confirmed fault is still listed, with its first occurrence, after the server is killed and started. It ages out after the set number of boots. Cutting the store file at any byte leaves a start with the older generation or `FAULT_MEMORY_LOST`. |
| 2 | The `~/state` changes of §8, system data | A fault of 100 ms between two reports is recorded once. A missed period is a fault. |
| 3 | Parameter store, restart, operations, interlock, audit | A written value is read by the node after the apply. A refused value ends in the old value running and `CONFIG_REJECTED` stored. A restart without the interlock is refused. A stop of the system stores no fault. |
| 4 | Logs and bulk data | A fault names a recording that `hypha play` replays |
| 5 | Forwarding between hosts | One address shows two hosts |

Tests: the engine is a table and a `proptest` over report sequences. The store has the torn-write
test of step 1. The HTTP face has the contract test and boundary tests of refusal. None waits for a duration.

## 10. Questions for the owner

1. Placement. Recommended: `apps/hypha_sovd` in this repository, a crate of its own as
   `hypha_ros_bridge` is, so its HTTP crate stays out of `hypha_tools`. The fault memory and the parameter
   store are operating functions, tied to the supervisor and to `health.rs`. The other way: Hypha-playground.
2. The HTTP server crate. `Cargo.lock` already has `hyper`, `tokio` and `rustls` through the ROS
   bridge's `reqwest`. Recommended: `tiny_http` (blocking, as the tools are; no TLS; needs a yes).
   The other ways: `hyper` with `tokio` (nothing new in the lock file, an async runtime in a tool);
   or a hand-written HTTP/1.1 server (no crate, more code to fuzz).
3. The supervisor interface of §5: decide #664's open point first, or add a restart signal and an
   exit report to today's per-unit supervisor.
4. `updates`: leave software installation to the platform updater, as recommended, or wrap it.
5. Node-written values (§4.3): needed by an application now, or left out.
6. The standard's shape (#822, question 4). Recommended: medkit's shape in step 1, and the ISO shape
   as a second mapping once a tester that needs it is named, written from the ISO 17978-3 OpenAPI
   document and not from another implementation. Does the owner have the ISO or ASAM text?

## 11. Rejected

- A parameter server, or a write that changes a running node. It breaks the start-only rule, and a
  value that must change at run time is already an input topic.
- A file of the server with a table per fault, an allow-list of parameters and a map of operations.
  Six people write the nodes and integrate them; a second place to edit would drift from the code.
- Fault numbers of a fleet (`display_code`) and tokens, roles and locks, until a party outside the team needs them.
- A fault manager in the node runtime, and a fault report call for applications. #819 checks are the
  one way a node says what is wrong.
- A second process that owns the fault memory and offers it on a topic. Two processes and two new
  message types, to close a gap that the edge counter and a restart of one second already cover.
- Building on Eclipse OpenSOVD's crates. They are not on crates.io and `deny.toml` allows no git
  source. Its server brings `axum` and 346 packages. At 0.1 its fault clear answers 501 and its
  configurations and status are stubs. Its `opensovd-models` is a reference for field names.
