# SOVD diagnostics for technicians

Status: step 1 of §5 is built, except the faults of required inputs (§4.1) and the contract test
(§6); [tools/diagnostics.md](../tools/diagnostics.md) holds what the server does. Steps 2 and 3
are a proposal of 2026-12-17. The note narrows the plan of #822 to what a technician needs. Fold
the rest into `docs/tools/` or delete it once the work lands. A later proposal,
[sovd-system-view.md](sovd-system-view.md), takes logs and reading parameters out of steps 2 and 3
and replaces the wire rule of §6.

## 1. Goal

A technician at a vehicle asks four questions. The server answers them over SOVD (ISO 17978), so
that an existing screen shows the answers: the web UI and the Foxglove panel of ros2_medkit.

| Question | Answer | Step |
|---|---|---|
| What is wrong now, and what went wrong since my last visit? | A fault list that survives power-off | 1 |
| What software is on this vehicle? | The build of each node and of hypha | 1 |
| What happened around the fault? | A recording and the logs, to download | 2 |
| Can I change a setting safely? | A parameter write that returns to the old value when the node refuses it | 3 |

Two rules keep the work small:

- A developer's only job is to write good checks (§3). No fault code, no table and no file is
  written beside the node.
- The server finds everything else at run time (§2). It has no configuration file and no arguments
  beyond its address and its state directory.

## 2. What the server finds by itself

`hypha_sovd` is one process per host and domain, in Rust over `hypha_sdk`. It is one more subscriber
(FSR-22): it adds no work to a publish and writes nothing into a node.

| SOVD shows | Found in |
|---|---|
| Apps | The node registry: name, executable, process id, alive. The server remembers each node it has seen, so a node that is gone keeps its faults |
| Component | The host |
| The faults a node can have | The node's `~/state`: every check with its description (#819) and every required input, before any of them fails |
| Data of an app | The topics the registry lists for the node; each schema is resolved from the bus and decoded by `hypha_sdk::reflect` |
| Versions | The build id of `/proc/<pid>/exe`, the hypha version, `abi.revision` |

A node that starts tomorrow, with checks nobody told the server about, shows up with them.

## 3. The developer's job: good checks

The technician reads the text of a check. It is the whole user interface of a fault.

```cpp
hypha::Check fix{"gnss/fix", "GNSS receiver holds a position fix", hypha::everyStep("control")};
...
fix.errorIf(satellites < 4, "only 3 satellites in view: check the antenna cable and the sky view");
```

| Part | Rule |
|---|---|
| Name | The fault code, `CHECK:gnss/fix`. Stable: a renamed check starts a new history |
| Description | What is checked, in the technician's words. Shown as the fault's name |
| Message | What is wrong now and, where the developer knows it, what to look at. At most 256 bytes |
| Level | `ERROR`: the node cannot do its work. `WARN`: needs attention soon |
| Freshness | Required by #819. A check that stops being set turns `STALE`, which is a fault |
| Scope | One check per thing a technician can act on: a device, a cable, a calibration |

A value that helps the diagnosis is an output topic; SOVD shows it as data with no further work.

## 4. Fault memory

### 4.1 What becomes a fault

| Source | Fault while |
|---|---|
| A declared check | `ERROR` or `STALE`; `WARN` is a fault of severity warning |
| A required input | `STALE` or stagnant; `NEVER_ARRIVED` once it lasted 30 reports |
| A node | It was seen and is dead, or its state went silent |
| The server's own file | It could not be written or read back |

The rules that judge inputs and nodes are those of `hypha doctor` (`health.rs`), moved to
`hypha_sdk` so that `top`, `doctor` and the server share them.

### 4.2 Record

| Field | Content |
|---|---|
| Code, name, severity | As in §3 for a check; `INPUT_STALE:/scan`, `NODE_DEAD` for the others |
| Active | The source fails now (`testFailed`) |
| Stored | It failed and was not cleared (`confirmedDTC`) |
| Count | Times it became active since the last clear |
| First and last time | Boot number, nanoseconds since boot, and UTC as the host had it |
| Last message | The check's message at the last failure |
| Recording | From step 2: the name of the recording made at the failure |

UTC can be wrong before the host's time is set. The boot number and the boot time order records then.

### 4.3 Rules

- A fault is stored after 2 failing reports in a row. Nodes report once a second.
- A stored fault stays, active or not, until the technician clears it. Clear removes the record. A
  fault that still fails is stored again.
- The memory holds 256 records. When full, the oldest record that is not active goes first, and the loss is counted.
- The server is a unit of the same launch file as the nodes. It stops with them, so a normal
  shutdown stores no burst of stale inputs. This needs no change to the supervisor.
- The numbers are constants. The engine counts reports and boots and reads no clock, so its tests
  are tables with no waiting (#64).

### 4.4 Persistence

- The memory is one file, written whole: temporary file, `fsync`, rename, `fsync` of the directory.
  The previous file is kept. Each has a format version and a CRC-32C.
- At start the server takes the newest file that verifies. If it took the previous one, or none
  verifies, it says so as a fault of its own and keeps the bad file. It never guesses a record.
- A new fault and a clear are written at once. Counts are written at most once per 10 s and at a
  clean stop, which bounds flash wear.

## 5. Steps

| Step | Content | Needs | Done when |
|---|---|---|---|
| 1 | Apps, data, versions, faults, the fault stream, clear | #819; one HTTP crate | The medkit web UI shows a hypha system. A check that fails is listed with its text. The fault is still listed after a power cycle. Cutting the file at any byte leaves a start on the previous file or an empty memory with the server's own fault |
| 2 | A recording per fault, and the logs, as `bulk-data` and `logs` | #823 | A fault names a recording that `hypha play` replays |
| 3 | Parameter write, apply by restart, automatic return | An exit report and a restart request of the supervisor (#664) | A written value is read by the node after the restart. A refused value ends with the old value running and a fault that names the refusal |

Step 1 changes no C ABI function, no C++ header beyond #819, no message beyond #819 and nothing in
the supervisor.

### Step 3 in short

Parameters stay read once, at start (`features.md` §5). The server writes a service file that
includes the released file and holds the changed keys; the loader's `include` rule already lets the
nearest file win. A write is pending until the node restarts. On exit 78 the server puts the old
file back, restarts the node and stores a fault with the node's refusal text. The node stays the one
judge of a value. How the server learns the path of a node's file is open until this step.

## 6. Wire shape

Step 1 answers in the shape of ros2_medkit 0.7, under `/api/v1`, because its clients are the
screens. They ask at start for `/health`, `/`, `/version-info`, `/areas`, `/components`, `/apps`,
`/functions`, `/faults` and the stream `/faults/stream`. A resource that is not built answers 501,
which the clients handle. A contract test reads `spec/openapi.yaml` of
`selfpatch/ros2_medkit_clients` at one pinned commit.

medkit and Eclipse OpenSOVD differ where a client sees it: the base path, the `version-info` body,
the fault list item, the direction of severity and the log routes. These facts were read in the
code of both on 2026-12-17, not in the ISO text. The engine and the file hold one model; a second
shape is a second mapping, written when a tester needs it.

The server binds to loopback. A technician reaches it through SSH port forwarding or a tablet on
the vehicle's service port. Whoever reaches it may read, clear and, from step 3, write.

## 7. Questions for the owner

1. Placement. Recommended: `apps/hypha_sovd` in this repository, a crate of its own as
   `hypha_ros_bridge` is, so its HTTP crate stays out of `hypha_tools`. The other way: Hypha-playground.
2. The HTTP server crate. Recommended: `tiny_http` (blocking, as the tools are; needs a yes). The
   other ways: `hyper` with `tokio`, which `Cargo.lock` already has through the ROS bridge; or a
   hand-written HTTP/1.1 server.
3. Which of the four questions of §1 hurts most today. If it is the setting, step 3 comes first and
   the supervisor work with it.

## 8. Not built until a technician asks

- Operations, such as a self-test started from the screen.
- Values a node stores across a restart by itself.
- Forwarding between the hosts of one vehicle.
- A standstill interlock for restarts.
- More fields in `~/state`: fail-edge counters for faults shorter than one report, a row per cycle.
- The eight status bits of ISO 14229, aging over boot cycles, per-fault timing.
- Tokens, roles and locks.
- SOVD `updates`: the platform's updater installs software.

## 9. Rejected

- A configuration file of the server: a table per fault, an allow-list of parameters, a map of
  operations. It is a second place to edit and it drifts from the code.
- A fault report call for applications, or a fault manager in the node runtime. Checks are the one
  way a node says what is wrong (#819, #822).
- A parameter server, or a write that changes a running node (`features.md` §5).
- Building on Eclipse OpenSOVD's crates. They are not on crates.io and `deny.toml` allows no git
  source; its server brings `axum` and 346 packages; at 0.1 its fault clear answers 501.
