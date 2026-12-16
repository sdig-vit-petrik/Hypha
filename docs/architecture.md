# Architecture

## 1. Scope and standards compliance

The software architecture of hypha, SIL 0 middleware for robots and autonomous machines that
run their software on one host. IEC 61508-3:2010 §7.4.3 (software architecture) and IEC 61784-3
(communication errors and the black channel) are background references; hypha claims
compliance with neither.

---

## 2. Layering and boundary isolation

The layers depend downwards only, and shared logic lives once, in the core library.

```mermaid
%%{init: {"theme": "base", "themeVariables": {
  "background": "#0f0c17", "fontFamily": "monospace",
  "primaryColor": "#1a1626", "primaryTextColor": "#ebe6f7", "primaryBorderColor": "#b48cff",
  "secondaryColor": "#2a2440", "tertiaryColor": "#1a1626",
  "lineColor": "#7a7394", "textColor": "#ebe6f7",
  "clusterBkg": "#1a1626", "clusterBorder": "#7a7394",
  "edgeLabelBackground": "#0f0c17", "titleColor": "#ebe6f7"
}}}%%
flowchart TD
    subgraph APPS["Application Layer"]
        CPP_NODE["C++23 nodes<br/>(user applications)"]
        RS_APPS["Rust apps (apps/)<br/>hypha_tools, hypha_ros_bridge"]
    end

    subgraph CXX_SDK["C++ SDK (CMake package, thin facade)"]
        OS_CXX["hypha-cxx<br/>C++23 facade, clock and time, log shim,<br/>generated C header, CMake config, message headers"]
    end

    CPP_NODE --> OS_CXX

    subgraph CERT_BOUNDARY["C ABI Shared Boundary"]
        FFI["libhypha_ffi.so (crates/hypha_ffi)<br/>one extern C wrapper per exported function<br/>raw-pointer helpers, header constants<br/>panic policy: abort, no catch"]
    end

    OS_CXX -->|dynamic link| FFI

    subgraph NODE_LAYER["Node Runtime (safe Rust)"]
        NODE["hypha_node<br/>hypha_node::safe: nodes, publishers, subscribers, WaitSet,<br/>cycles, configuration, the timeline seam, node state"]
        REPLAY["hypha_replay<br/>simulated time, lockstep, clock driver,<br/>replay rules; the source of a node behind hypha_node::timeline"]
        SDK["hypha_sdk<br/>the Rust SDK of tools, over hypha_node::safe, no unsafe"]
    end

    FFI --> NODE
    FFI -->|"replay feature"| REPLAY
    SDK --> REPLAY
    REPLAY --> NODE
    RS_APPS -->|"hypha_sdk, static link"| SDK
    SDK --> NODE

    subgraph CORE_LAYER["Core Middleware Engine (memory-safe Rust, no backend)"]
        CYCLE["hypha_cycle<br/>cycle history, capture, supervision, schema cache, schedules"]
        CORE["hypha_core<br/>frame validation, message traits, dispatch limits,<br/>parameters, input registry, port values"]
        MSGS["hypha_msgs<br/>canonical ROS 1 messages"]
        MSGDEF["hypha_msgdef<br/>.msg and .srv parser, MD5 identity"]
        LOG["hypha_log<br/>logging engine"]
        subgraph LEAF["Leaf Crates (no transport)"]
            TIME["hypha_time<br/>time, duration, pacer, cadence, clocks"]
            WIRE["hypha_wire<br/>ROS 1 payload codec, 36 B frame header, 4 B CRC footer"]
        end
    end

    NODE --> CYCLE
    NODE --> CORE
    NODE --> MSGS
    NODE --> MSGDEF
    NODE --> LOG
    CYCLE --> CORE
    MSGS --> CORE
    CORE --> TIME
    CORE --> WIRE
    LOG --> TIME

    subgraph TRANSPORT_LAYER["Transport Backend (named once, by hypha_node)"]
        NSHM["hypha_shm (Linux, macOS)<br/>pre-allocated segments, slot rings<br/>registry and futex wake-ups"]
    end

    NODE -->|backend binding| NSHM
    NSHM -->|uses values from| CORE
    NSHM --> WIRE
    NSHM --> MSGDEF

    subgraph OS_IPC["Operating System IPC Primitives"]
        SHMD[("/dev/shm/hypha[-domain]<br/>(/tmp on macOS)<br/>segments, registry, bells")]
    end

    NSHM <--> SHMD

    classDef app fill:#1a1626,stroke:#5ec8ff,color:#ebe6f7,stroke-width:1.5px
    classDef boundary fill:#2a2440,stroke:#b48cff,color:#ebe6f7,stroke-width:2.5px
    classDef runtime fill:#1a1626,stroke:#7cf5b4,color:#ebe6f7,stroke-width:1.5px
    classDef engine fill:#1a1626,stroke:#b48cff,color:#ebe6f7
    classDef leaf fill:#1a1626,stroke:#7a7394,color:#ebe6f7
    classDef transport fill:#1a1626,stroke:#5ec8ff,color:#ebe6f7,stroke-width:1.5px
    classDef os fill:#0f0c17,stroke:#7a7394,color:#7a7394

    class CPP_NODE,RS_APPS,OS_CXX app
    class FFI boundary
    class NODE runtime
    class RUNTIME,CYCLE,CORE,MSGS,MSGDEF,LOG engine
    class TIME,WIRE leaf
    class NSHM transport
    class SHMD os

    style APPS fill:#0f0c17,stroke:#5ec8ff,color:#5ec8ff
    style CXX_SDK fill:#0f0c17,stroke:#5ec8ff,color:#5ec8ff
    style CERT_BOUNDARY fill:#0f0c17,stroke:#b48cff,color:#b48cff,stroke-width:2px
    style NODE_LAYER fill:#0f0c17,stroke:#7cf5b4,color:#7cf5b4
    style CORE_LAYER fill:#0f0c17,stroke:#b48cff,color:#b48cff
    style LEAF fill:#0f0c17,stroke:#7a7394,color:#7a7394
    style TRANSPORT_LAYER fill:#0f0c17,stroke:#5ec8ff,color:#5ec8ff
    style OS_IPC fill:#0f0c17,stroke:#7a7394,color:#7a7394
```

ROS 1 compatibility covers serialized message payloads: `hypha_wire` has the Rust payload codec,
the C++ SDK the message serialization, and the transport wraps each payload in a hypha frame.
The [ROS 1 bridge](../apps/hypha_ros_bridge/README.md) in `apps/` owns ROS graph integration
(XML-RPC) and topic transport (TCPROS).

### 2.1 The C ABI boundary (shared delivery artifact)
- One deliverable: `libhypha_ffi` is the shared library every C and C++ consumer links. It is not a certified artifact.
- No framework logic above the boundary. The C++ headers (`hypha-cxx`) and the Rust SDK (`hypha_sdk`) are thin. Neither repeats the executor, the integrity checks, the transport age, the timers or the parameter parsing.
- Linking: C and C++ nodes link `libhypha_ffi` dynamically, so every node runs the same library. Rust tools link the runtime statically through `hypha_sdk`, so one process holds one runtime; never load both SDKs in one process.
- Exact revision check: the root file `abi.revision` sets one ABI revision for the library and the SDKs, and the library file name carries it (`libhypha_ffi.so.<revision>`, `libhypha_ffi.<revision>.dylib`). The C++ SDK refuses a library of another revision, or of another build of the bridge (`build_id()` against `HYPHA_BRIDGE_ID`), at start; the Rust SDK is linked with its runtime and cannot mismatch ([cpp-api.md](cpp-api.md) §2.1).

The generated C header is the declaration surface. `scripts/gen-ffi-header.sh` reads the
handwritten root file `abi.revision` and writes the `HYPHA_ABI_REVISION` macro.

The Rust SDK is the crate `hypha_sdk`: it depends on `hypha_node` and `hypha_replay`, which
it installs, and calls the safe functions of `hypha_node` (`hypha_node::safe`), not the C ABI. It holds no runtime state, so no deployed node
runs its code. Its only hand-written items over the runtime are the re-exports and integer
constants in `crates/hypha_sdk/src/ffi.rs`.
A C signature does not state buffer, ownership or destruction rules, so the
C++ owners, the text readers and the null-handle tests are written by hand.
Section 5.1 lists every generator.

`./check.sh` runs every generator with `--verify`.
The style gate compares C and Rust sizes, alignments, and field offsets.

### 2.2 The crates below the C ABI

Each crate owns one kind of rule. The dependencies run one way, from the C ABI
down.

| Crate | Owns | Depends on |
|---|---|---|
| `hypha_core` | Message traits, frame validation, dispatch limits, parameter parsing, the subscriber and input-binding rows that the node state is judged from and the registry that holds them, and the transport values and rules in `hypha_core::port` (topic specs, names, pattern matcher, errors). | `hypha_time`, `hypha_wire` and `toml` |
| `hypha_cycle` | Bounded sample history, capture, the held sample, input verdicts, supervision, queued-work budget, overflow discard, iteration order, output policy, replay fidelity, schema and identity caches (generic over `SchemaTransport`), port table rules, execution counters, and the timer and trigger schedules (`timer_schedule`, `trigger_schedule`). `#![forbid(unsafe_code)]`. | `hypha_core`, `hypha_time`, `hypha_wire`, `log` |
| `hypha_msgdef` | ROS 1 message definitions: the `.msg` and `.srv` parser, the dependency walk over a set of definitions, the definition-text reader and the MD5 identity rule. The only message parser in the workspace; `hypha_msggen`, the SDK and the tools use it. | `std` only |
| `hypha_sys` | The operating-system calls that need `unsafe`, behind safe functions: the SIGINT, SIGTERM and SIGBUS handlers and the process stop flag they set, a read-only file map (`map_read_only`, the player's recording), a child's parent-death signal (`set_parent_death_signal`, the launch supervisor), the monotonic clock, the console's non-blocking writes to standard error, the free space of `/dev/shm`, the shared-memory mappings and wait words of `hypha_shm` (`shm`, `bell`) and the effective user id. `hypha_time`, `hypha_log`, `hypha_shm` and `hypha_node` use it. | `libc` |
| `hypha_node` | The node runtime as safe Rust functions (`hypha_node::safe`): nodes, publishers, subscribers, the `WaitSet`, cycles, configuration, and the node state. Its `timeline` module is the seam to the replay: the traits `Timeline`, `CycleClock`, `TimelineSource` and `HostClock`, the source that `node_create` takes and the node keeps, `HyphaNode::host_clock()` (the only read of the monotonic and wall clocks in `hypha_node` and `hypha_replay`; the source may supply its own, and a clock whose `sleeps()` is false puts the node's `WaitSet`s at the manual pace: no native wait, one tick per turn), and the framework endpoints a source uses. A node created with `HostOnly` runs on host time and refuses simulated time with `NotAvailable`; one process should give all its nodes one source. The C types of the ABI, which its functions take; a cycle step is a work item of the run, and its views are built again for each image or emission call. It names the backend once, implements `SchemaTransport` for it and owns the run of a `WaitSet`, which the caller pulls with `waitset_next` and `waitset_done`. Its `testing` feature holds the headless step cycle (`cycle::step_cycle`, `HyphaStepCycle`); without it, as in the vehicle build, the harness is not compiled. `safe` also re-exports the items of the crates below that the Rust SDK names, such as the two `hypha_sys` calls a tool needs. | all of the above, `hypha_shm`, `hypha_sys` |
| `hypha_replay` | Simulated time and the replay, behind `hypha_node::timeline`: `Replay`, the `TimelineSource` that `hypha_replay::source()` returns, the simulated timeline that follows `/clock`, the replay progress topic, the lockstep grid clock, the clock driver and the in-process restart after a seek. `executor` (feature `testing`, off by default) is the in-process deterministic executor of tests: a virtual host clock over the simulated time, a source of nodes on it, and the pass loop that serves their `WaitSet`s at the manual pace (`docs/execution-model/timers.md` §11.4). `rules` holds the pure rules `clock_barrier`, `replay_progress`, `replay_steps` and `process_restart`. `#![forbid(unsafe_code)]`. | `hypha_node`, `hypha_cycle`, `hypha_core`, `hypha_msgs`, `hypha_time`, `hypha_wire`, `log` |
| `hypha_sdk` | The Rust SDK of the tools, over `hypha_node::safe`: `BusNode`, raw publishers and subscribers, the `WaitSet` of a tool with its timers (`attach_timer`, `run_timers`), the health checks and the `~/state` report of a node (`set_checks`, `StateReport`), a node's `~/diagnostics` publisher (`DiagnosticsReport`, sent while `wanted`), a publisher's `subscriber_count`, the log engine (`log::report`), `StreamFollower`, the schema identity cache, `clean`, and the re-exports a tool needs (`msgs`, `codec`, `sys`, `clock_barrier`). `BusNode::new` creates its node with the replay source. `#![forbid(unsafe_code)]`. | `hypha_node`, `hypha_replay` |
| `hypha_ffi` | The C ABI and the `cxx` bridge: one thin `extern "C"` wrapper over a `hypha_node` function for each exported C function, the declarations of the bridge (`bridge.rs`, the one `#[cxx::bridge]` module) with their adapters in the topic modules, and `build.rs`, which generates the C++ half and the build id of the bridge (the clock and log functions have moved so far, #939); the raw-pointer helpers (`boundary.rs`), the owners of the C callbacks (`callbacks.rs`), the cycle handle (`cycle/mod.rs`), the thread check of a `WaitSet` call (`waitset.rs`) and the `#define` constants of the header (`abi.rs`). Three default-on features: `replay` creates its nodes with the `hypha_replay` source (`replay.rs`), `testing` turns on the `testing` feature of `hypha_node`, which holds the step harness (`HyphaStepCycle`, with the direct input controls of `hypha_cycle`), and `graph` holds the bus listing (`hypha_graph_*`). The vehicle build (`--no-default-features`, CMake option `HYPHA_VEHICLE`) has none: it compiles and exports none of their C functions, and the header declares none under `-DHYPHA_VEHICLE` (#905). `vehicle-symbols.txt` lists what it exports; `scripts/check-vehicle.sh` checks it. Panic policy: a Rust panic aborts the process. The shared library `libhypha_ffi`. | `hypha_node`, `hypha_core`, `hypha_log`; `hypha_replay` with `replay` |
| `hypha_testing_mcap` | Test only, not below the C ABI: the MCAP reader of the C++ testing component's golden-sample replay (`hypha::testing::McapReplay`). A safe `Reader` (whole file in memory, at most 1 GiB, every CRC checked; channels with type name, encodings and the recorder's `md5sum` metadata; selected topics in log-time order, ties in file order) and a thin C API `hypha_mcap_*` in `src/ffi.rs`, header `include/hypha/testing/mcap_reader.h` (cbindgen, `scripts/gen-mcap-reader-header.sh`). A static library; not in `libhypha_ffi`, and no workspace crate depends on it. | `mcap` (the version and features `hypha_tools` locks), no workspace crate |

- `hypha_cycle` never names a backend and never depends back
  on `hypha_node`. `hypha_node` never depends on `hypha_replay`, except as a
  dev-dependency for its runtime tests; it reaches the replay through the source
  that its caller gives `node_create`, behind `hypha_node::timeline`. `hypha_node` never depends on `hypha_ffi`, and contains no
  `extern "C"` function of the ABI.
- `unsafe` is only in the modules [rust-style.md](rust-style.md#house-rules) lists, and
  the lint levels hold that. In `hypha_ffi` it covers the C boundary, the owners of the
  C callbacks and their contexts, and the cycle handle.
- `scripts/check-deps.sh` checks the dependency rules on `cargo metadata`: only
  `hypha_node` depends on a transport backend (`hypha_shm`); only `hypha_time`, `hypha_log`, `hypha_shm` and `hypha_node` on
  `hypha_sys`; only `hypha_replay`, `hypha_ffi` and `hypha_sdk` on `hypha_node` (and a
  tool's test, as a dev-dependency); only `hypha_ffi` and `hypha_sdk` on `hypha_replay`;
  nothing on `hypha_ffi`; `hypha_testing_mcap` on no workspace crate and nothing on it; and a
  package under `apps/` uses `hypha_sdk` and `hypha_testkit` alone. `check.sh` runs it, and once more on a forbidden edge it must refuse.
- A `WaitSet` co-owns its node (`Arc<HyphaNode>`), so the node outlives every
  `WaitSet` on it. Dropping the node (`Drop for Node` of `hypha_ffi`, which calls `node_destroy`) drops the node's default `WaitSet` first,
  because that `WaitSet` holds a share of the node that would otherwise keep it alive.

#### Ownership at the C boundary

The C ABI hands out raw handles, so `unsafe` is at the `extern "C"` entry points:
turning a handle into a reference, reading a caller buffer, writing an out
parameter, taking a `Box` back. `crates/hypha_ffi/src/boundary.rs` holds these
operations, each with its contract stated once (`handle_ref`, `write_out`,
`borrow_str`, `write_text`, ...); an entry point calls them and holds no pointer
arithmetic, cast or null check of its own. An entry point that holds logic is a
thin wrapper around a safe function of `hypha_node` of the same name without the
`hypha_` prefix (`hypha_node::safe`): the function takes references and returns
`Result<_, Error>`, and `From<Error> for HyphaStatus` in
`hypha_node/src/status.rs` is the one mapping to a status. An entry point that
only releases a handle or reads one value has no such function: it drops the
handle or calls the method (`hypha_publisher_destroy`, `hypha_subscriber_destroy`, `hypha_loan_drop`,
`hypha_subscriber_topic`). A call that takes
ownership receives the `Box` or `Arc` and gives it back with the error, so a
refused call leaves the handle to the caller.
`HyphaWaitSet` is `Send` by its fields, without an `unsafe impl` (a `WaitSet` is not
bound to a thread, and it holds no raw pointer), which makes `HyphaNode` `Send` and
`Sync`. The part another thread may touch during a run (whether it runs, the thread
that runs it, the native stop, the requested failure) is `WaitSetShared`, an `Arc` the
`WaitSet` holds: `waitset_request_stop` and `_request_failure` reach it through
the raw handle and form no reference to the `!Sync` `WaitSet`, every other call that
names a `WaitSet` or a cycle asks it first and is refused with `InvalidState` there
while the `WaitSet` runs on another thread, and an input source names its `WaitSet` by
a `Weak` of it. The run's thread may attach, detach and configure between two calls of a run, or inside an item: no call of the run holds a cell then, the native run loop notices the change when `next` begins, and the registrations that stayed keep their state. The C cycle handle is an `hypha_ffi` struct `{ waitset, id, snapshots }`:
`hypha_cycle_state` reads its `Arc<CycleSnapshots>` alone,
from any thread. A C callback and its context are owned by
an `hypha_ffi` struct whose drop releases the context once. Below the entry points the ownership
graph is safe Rust, and each relationship exists once:

| Owner | Owns | Through |
|---|---|---|
| The caller (C) | `HyphaPublisher`, `HyphaInputSource`, `HyphaLoan` | `Box` handed out by `Box::into_raw`, taken back by the destroy call |
| The caller (C++), shared with every `WaitSet` on the node | `HyphaNode` | `Arc` in a `bridge::Node`, which C++ holds in a `rust::Box`; its drop leaves the bus. The default `WaitSet` holds a share of its own, so it reaches its node without a back-pointer. The C functions that have not moved take the data pointer of the `Arc` (`node_c_handle`) |
| The caller (C), shared with a subscription registration or an input source | `HyphaSubscriber` | `Arc` handed out by `Arc::into_raw`; `hypha_waitset_attach_subscription` takes a second owner for the registration, `hypha_input_source_create` takes over the caller's owner |
| `HyphaNode` | its default `WaitSet`, the framework subscribers of simulated time | `Mutex<WaitSetSlot>` (the `WaitSet`, lent to one Rust `WaitSetLease` at a time, which gives it back), `Mutex<Option<Box<_>>>` |
| `HyphaWaitSet` | its registrations, then its cycles (declared in that order, so a registration never outlives the cycle it names) | `RefCell<Vec<Registration>>`, `RefCell<Vec<Cycle>>`: every call holds `&HyphaWaitSet`, each call of a run borrows them for its length only, and a call from another thread during a run touches only its `Arc<WaitSetShared>` |
| A subscription registration | a share of the subscriber it drains | `Arc<HyphaSubscriber>`, released at the detach or the `WaitSet`'s destruction |
| A registration | the cycle it steps, by id only | `CycleId` (a `u64` from a per-`WaitSet` counter, never zero, never reused): the dispatcher resolves it against the `WaitSet`'s cycle list it holds for the run |
| The caller (C), for a cycle | `HyphaCycle`, the handle of one cycle | `Box` handed out by `Box::into_raw` at `hypha_cycle_create`, freed by `hypha_cycle_destroy`; it holds a `Weak` of the `WaitSet`, so a destroy after the node's own only frees it |
| The work item a run has open | the sample of a subscription, or the step of a cycle, until `waitset_done` | the `Work` that `waitset_next` returned, kept in a slot of the calling thread, keyed by `WaitSet`; `bridge::Work` is plain data, and the sample of a `Sample` item points to a boxed `HyphaDelivery` kept beside it until `waitset_done`; a step is named by its token, which a thread-local registry of `hypha_ffi` resolves to the cycle |
| A cycle (`Cycle`) | its step state, a share of its snapshots | `step: RefCell<CycleStep>`, borrowed for one image or emission call, one phase of a step or one configuration call; `Arc<CycleSnapshots>` (name, period, `committed`, the health snapshots behind `Mutex`), shared once with the C handle, is what another thread may read meanwhile |
| `CycleStep` | the bound sources, the bound publishers, the staged emissions | `Vec<Arc<CycleInputSource>>`, `Vec<CycleOutput>` with `Box<HyphaPublisher>` |
| `CycleInputSource` | its receiver and its history | `Option<Arc<HyphaSubscriber>>` (the caller's owner, taken over at creation), `Option<Arc<Mutex<CycleHistory>>>` (the history is shared with every binding that reads the source) |

One back-pointer remains, a C contract rather than Rust ownership: the C cycle handle
holds the address of its `WaitSet`, which owns the cycle and frees the handle with it,
and `hypha_ffi` alone dereferences it. A publisher and a subscriber record the address of the node that created them,
compared and never dereferenced, so a cycle binds only its own node's endpoints and
the types stay `Send + Sync` by construction.

Lending and receiving take `&self`: `hypha_shm::Publisher::loan`, `lend_frame`,
`take_sequence` (an `AtomicU64`), `hypha_shm::Subscriber::try_receive` and
`HyphaSubscriber::receive_validated`. A step therefore shares its outputs as a slice
between the reserve and the dispatch, and a source drains its subscriber through the
`Arc`. The output limits live in `hypha_cycle`: the runtime hands the step an
`EmissionBudget` that admits each message, and `hypha_node` keeps no copy.

A call that needs the step state while a step holds it, such as a configuration
call from inside the step, returns `InvalidState` from `RefCell::try_borrow`; nothing
panics and nothing aliases. `RefCell` rather than `Mutex`: every path to the step runs
on the thread that configures the cycle or runs its `WaitSet`, and the calls another
thread may make on a running `WaitSet` (`waitset_request_stop`,
`hypha_cycle_state`) touch only the header, which the step
refreshes after each iteration, or the stop handle.

### 2.3 Where received data is judged

Two stages judge received data, and each rule exists once.

| Stage | Owner | Decides |
|---|---|---|
| Frame acceptance | `hypha_core::frame_validation` | Layout, CRC, schema hash, publisher sequence. It keeps its own rejection counters. |
| Judgement of an accepted input | `hypha_cycle::capture`, `hypha_cycle::supervision` | Age, the one verdict `Usable`, `Stale` or `NeverArrived` and the `ok` bit (the C++ ports read both as they are), the held sample, receive and delivery counts, the queued-work share and overflow discards, silence and stagnation. |

The C++ SDK judges nothing. A subscriber rejects no frame by age. A cycle judges
age per binding at capture, so ports of one source can use different limits.

The node state is read from the cycles. Each binding has one freshness judgement
at its cycle's last capture: the verdict (usable, also when an Arrivals port had no
new sample; stale; or never arrived), the stale fault and the age come from it, and
the `ok` bit adds the rest (an unwired or advisory input is ok, else ok means usable
and not stagnant). `node_state` reads the verdict and the `ok` bit of each input
that counts for health. The node lists the snapshots of its cycles, so the read needs no
step and no `WaitSet` slot.
Bindings of one topic give one input with the worst verdict. The node is `WAITING`
while a binding that never arrived is not ok, else `DEGRADED` while any is not ok:
a stagnant input degrades the node. A check that the
application reports (`node_set_checks`, `reportChecks` in C++) at `ERROR` or
`STALE` degrades the node too; one at `WARN` does not (`node_state.rs` holds the rule).
`runNode` publishes the state on `~/state` every second. Each cycle logs every change of a
judgement once, after the step that captured it; reading the state logs nothing.

### 2.4 The layers of the C++ SDK

Each layer uses only the layer below it.

```text
L3  Node + runNode<App>           a class: ports are members, step() is a method
L2  Cycle + ports + step functor   manual composition: any port count, no inheritance
L1  testing::Bus, WaitSet, run()    no cycle: plain endpoints, tests only
------------------------------------------------------------------ C ABI
    hypha_node cycle module: create, bind, commit, image, emit, health
    hypha_cycle: history, capture, held value, verdict, counts, supervision
```

| Need | Layer |
|---|---|
| A fixed set of topics, one rate, state in one object | L3 |
| Ports built from a parameter list at run time | L2 |
| Two cycles at different rates that share one state object | L2 |
| Ports in a struct the application already owns, no virtual step | L2 |
| A test that feeds a node with plain publishers, subscribers and timers, or raw bytes | L1 (`testing::Bus`, not in the vehicle build) |

L3 adds `setup()`, `started()` and `step()`. The shared application
runner owns startup and cycle commit: `runNode` loads the parameter file, constructs the
application, joins the bus, runs `setup()`, starts the cycle, checks that every parameter key
was read, reports the node state on `~/state` and runs. A node has one execution model, the
cycle: it steps at a rate, on trigger samples or on the rings of a bell, which a driver's thread
rings. Everything L3 does is also possible with L2. That rule keeps L3 thin. L1 does not change when a
node uses a cycle.

| Concern | Owner |
|---|---|
| History, capture, held value, verdict, counts, iteration order, output policy | `hypha_cycle` |
| Report fields, held sample, message stamp, handles, the backend | `hypha_node` |
| Typed ports, decode and encode, the step call, application state | `hypha-cxx`. It holds no retention rule, no age rule and no counter. |

Rust has no cycle facade. The failure rules of a cycle are in the
execution model, section 6.3.

### 2.5 Two tiers

1. Tier 1, the assessed core: `libhypha_ffi` and the C++ SDK over it. It holds only what cannot be
   built outside: shared-memory transport and loans, the wire frame and CRC, the `WaitSet`, cycle
   scheduling and capture, the replay cut times, the clock driver, `~/state`, logging.
2. Tier 2, the application: domain algorithms, vendor SDK glue, application formats, and the robotics
   helpers built from public ports, subscribers and publishers (TF, `DiagnosticUpdater`, the
   PointCloud2 iterators). Hypha-playground's `ports/hypha_companions` holds those helpers, with their
   tests (#550).

A feature that an application can build from public ports, subscribers and publishers is never a new
C ABI symbol.
The keep rule ([features.md](features.md) §1, rule 6) decides what tier 1 holds. [features.md](features.md)
§5 lists what applications build themselves.

### 2.6 The safety kernel

Status: draft, awaiting the owner's approval (#646).

[architecture/safety-kernel.md](architecture/safety-kernel.md) draws the line between the kernel that carries the SIL 1 claim and the code around it. It holds the kernel's line budget and a keep, change or remove verdict for every crate and every C function. Later issues cite it instead of arguing scope again.

---

## 3. Freedom from interference (FFI) and safety barriers

### 3.1 Spatial memory isolation
- Every node is an operating-system process, in a memory space of its own that the MMU protects.
- A memory fault in one node (a perception node) cannot write the memory of another (a control node) (FSR-27).

### 3.2 Temporal isolation
- The data path uses lock-free queues that never block.
- A stalled or crashed consumer cannot block a publisher: its unread samples are dropped by its queue policy.
- An exhausted publisher pool returns `HYPHA_STATUS_POOL_EXHAUSTED` at once, with no lock a reader could hold.

### 3.3 Panic policy
- Shipped Rust code denies panics workspace-wide.
- A Rust panic aborts the process (SIGABRT). The release build has `panic = "abort"`; a debug build unwinds inside Rust and aborts where the panic reaches an `extern "C"` entry point. No entry point catches it, so no internal fault is returned as a status. Destructors and log flushes do not run on that path.
- `HYPHA_STATUS_PANIC` reports only a foreign callback that threw (a C++ exception caught by the SDK, or a C callback that returned status 7).

### 3.4 Safety communication layer (SCL) and black channel pattern
- The shared memory transport (`hypha_shm` on Linux and macOS) and host shared memory (`/dev/shm`) are treated as an untrusted **Black Channel** in the sense of **IEC 61784-3**, inside a closed system.
- Every publish-subscribe sample has one fixed format: a frame header (version-specific magic, flags, schema hash, publisher id, sequence, host monotonic send time, framework send time, and a CRC-32C over those fields and the payload, started from a code of the topic so that a frame of another topic fails it) stored in front of the message payload in the same slot. No topic selects an optional profile.
- The ABI validates the header, magic and per-publisher sequence before a sample reaches any callback or accessor. A corrupted, truncated, duplicate or reordered frame is refused with an explicit status and counted. A managed cycle input judges transport age per binding at capture, and a send time later than its clock is not usable. A low-level subscriber does not reject by age (FSR-10). The sequence wraps to zero after its maximum value, and the receiver compares it modulo 2^64, so the wrap is accepted as the next frame in order.
- Every subscriber validates the header and payload, diagnostic tools such as the `hypha record` MCAP logger included. The publisher computes the CRC once per send; the receiver checks it once per receive.
- A refused frame is also logged: at most one warning per subscriber per second (`refused a frame: <reason>; <n> more refused since the last report`), next to the `integrity.*` counters.
- What the CRC proves, and the trust boundary. The CRC proves the bytes between `publishLoan` and validation. It does not prove them before or after:
  - *Before sealing.* `seal()` (`crates/hypha_wire/src/frame.rs`) certifies whatever the loan holds when it is sent. A loan changed while its publisher fills it carries a valid CRC over the changed bytes.
  - *After validation.* Delivery is zero-copy: a callback, a raw sample and an owning sample read the payload where the publisher wrote it. A change there after the check is not detected. A cycle input copies the payload into its history right after the check, so its window is that copy.
  - Only the publisher process and processes outside hypha can make either change. `hypha_shm` maps the payload of a publisher's segment read-only in every subscriber, so another hypha node cannot write it. A writer is therefore the faulty publisher itself, or a process that runs with the domain's UID (or as root) and opens the segment files. Such writers are inside the trust boundary: give the domain's shared memory only to hypha processes, under one dedicated UID (`docs/engineering-traps.md`, containers).
  - *What enforces the boundary.* Only file permissions do. `hypha_shm` creates every file of a domain, under `/dev/shm/hypha[-<domain>]/`, readable and writable by its owner alone; the slot masks and rings of a segment are writable by every participant, because a subscriber returns its samples through them. The read-only mapping is the subscriber's own choice, not a lock on the file: any process with the domain's UID can open a publisher's segment file for writing. The container study's corruptor does exactly that, from a plain Python process. `hypha_shm` uses no file seals, and a write seal could not help: it would also stop the publisher, which writes into its loans. A domain therefore needs one UID (enforced by `prepare_directory` in `hypha_shm`'s `domain.rs`), and one UID is one trust domain. Nothing inside the operating system separates one thread of the publisher from another before `seal()`.
  - *Faults, not attacks.* The CRC detects accidental change. A deliberate writer with the domain's UID recomputes it. A keyed MAC does not help against that writer either: it can usually read the key from the publisher's memory (`ptrace`, `/proc/<pid>/mem`). This is the closed-system assumption: a system whose access control keeps unauthorised writers out. Protection against a hostile writer inside the boundary would need a separate UID per role and a transport in which subscribers write no shared state; `hypha_shm` provides neither.
  - An application that needs end-to-end protection against them computes its own checksum while it fills the payload and checks it on receipt. hypha adds no copy for this case: the container study measured it only under deliberate high-rate corruption of shared memory.

---

## 4. Inter-process and inter-subsystem communication

### 4.1 Intra-host bus (shared memory)
- Transport: `hypha_shm` on Linux and macOS ([architecture/shm-transport.md](architecture/shm-transport.md)); Windows is not supported. `hypha_node` names the backend once, in its module `backend`.
- Zero-copy loans: a publisher loans a pre-allocated shared-memory sample, writes the payload in place and sends it; a subscriber reads it where it lies.
- Fixed capacities: sample sizes, queue depths and loan limits are fixed when the stream is created ([cpp-api.md](cpp-api.md) §7).

### 4.2 External network boundary
- The transport is single-host, and no library crate holds network code.
- A network protocol runs in a separate bridge process on the C++ or Rust SDK, which keeps network stacks out of the bus processes. The ROS 1 bridge (XML-RPC, TCPROS) and the Foxglove adapter are in `apps/`.
- A bridged message gets its send stamp when the bridge publishes it, so its transport age starts at the bridge. A node that needs the age at the source reads the header stamp.

---

## 5. Modular build and integration architecture

The build units:

| Unit | Language / Build System | Role |
|---|---|---|
| `crates/hypha_log` | Rust (Cargo) | Logging engine and backend of the `log` crate facade: validates the `[log]` table, renders lines, writes the console and rotating file sinks. Creates no thread. Rust crates log with `log` macros; a record of a crate other than hypha arrives at `Warn` and above. Depends on `hypha_time`, `hypha_sys`, `toml` and `log`, has no `unsafe` and uses the file system, so it is not a leaf crate. `hypha_core` keeps the `[log]` table as plain TOML and depends on no logging code; node creation hands the table to the engine, and the framework's own diagnostics go through the same engine. |
| `crates/hypha_node` | Rust (Cargo) | The node runtime as safe Rust functions; the C types of the ABI. |
| `crates/hypha_replay` | Rust (Cargo) | Simulated time and the replay, the source of a node behind `hypha_node::timeline`; not in the vehicle build. |
| `crates/hypha_sdk` | Rust (Cargo) | The Rust SDK of the tools over `hypha_node::safe`; no `unsafe`, and no deployed node runs it. |
| `crates/hypha_ffi` | Rust (Cargo) | Exports the C ABI as wrappers over `hypha_node`. Produces the shared library, versioned by `abi.revision`: `libhypha_ffi.so.<revision>` on Linux and `libhypha_ffi.<revision>.dylib` on macOS. |
| `crates/hypha_msggen` | Rust (Cargo) | The command generates C++ types from ROS 1 `.msg` and `.srv` files and is installed with the SDK for consumer code generation. The library also emits Rust types, for the build script of `hypha_msgs`. |
| `crates/hypha_msgs` | `.msg` + CMake | Canonical ROS 1 message definitions. Generates their C++ headers into the build tree at `<package>/<Name>.h`; installs nothing itself. |
| `crates/hypha-cxx` | C++23 (CMake) | The one C++ package, `find_package(hypha)`. Installs `libhypha_ffi.so` and its generated header `hypha_ffi.h`, the `hypha_base` clock and time headers (sources in `crates/hypha-cxx/base`), the user-facing C++ SDK facade and the `<hypha_log/hypha_log.h>` macro shim. Owns and installs the directory of each standard message package (`std_msgs/`, `geometry_msgs/`, ..., `hypha_msgs/`). |

### Building hypha

The root CMake project drives cargo and builds every unit together. An
application uses it in one of two ways: it adds the hypha source tree to its own
CMake project (FetchContent or `add_subdirectory`, in the `hypha-builder` image),
or it uses `find_package(hypha)` on a prefix that `cmake --install` filled. As a
subproject, hypha keeps its strict warnings to its own targets.

Cargo writes to `<source>/target`, or to the absolute `CARGO_TARGET_DIR` of the
environment (a relative one is refused at configure). The root `CMakeLists.txt`
resolves it once as `HYPHA_CARGO_TARGET_DIR`; every CMake file that names a cargo output
uses it, and the cargo call gets it as `--target-dir`, so the two cannot differ
(`scripts/test-cargo-target-dir.sh`).

Message headers sit at their ROS 1 path, `<package>/<Name>.h`, and each
package directory has one owner. `hypha-cxx` owns the directory of each standard
package it ships (`std_msgs/`, `geometry_msgs/`, ..., `hypha_msgs/`). It writes
`hypha_msgs/ros_time.h` by hand and installs the generated message headers beside
it, because its own `ros/serialization.h` includes them. An application owns the
directories of the packages it declares; `hypha_generate_messages()` refuses a
second declaration of a package from another directory, a standard one included
(`scripts/test-installed-sdk.sh`). The C++ namespace is the bare package
(`std_msgs::Header`), as in ROS, so a process cannot use hypha messages and a ROS
installation's message headers together.

The same package installs what an application needs to generate its **own**
messages: the generator binary, the canonical `.msg` definitions under
`<prefix>/share/hypha/msg`, and the `hypha_generate_messages()` CMake function
in `hyphaMessages.cmake`. One call declares one named package:
`hypha_generate_messages(PACKAGE app_msgs MSG_DIR <dir> DEPENDS std_msgs)`
creates the INTERFACE target `app_msgs`. The directory is read flat, and its
name carries no meaning. An application message that names `std_msgs/Header`
needs that field's definition, not its header — the generator computes the
nested layout and identity from the definition text. Installing the headers
alone would leave an application able only to reach into a hypha source
checkout, which no install prefix has.

Beside it, `hyphaTesting.cmake` installs `hypha_add_test(<target>)`: a CTest test
that runs in a bus domain of its own under the test root `t_`
(`docs/getting-started.md`).

`./test.sh cpp` tests both ways: `scripts/test-installed-sdk.sh` against an
install prefix, and `test/package_consumer` with hypha as a subproject.

### 5.1 Generated files

`./check.sh` runs each generator with `--verify` and fails on a generated file that a
person edited or that the source left behind; the header itself carries no banner.

| Generator | Reads | Metadata | Writes |
|---|---|---|---|
| `scripts/gen-ffi-header.sh` | The `hypha_ffi` and `hypha_node` Rust sources, through `cbindgen` | `crates/hypha_ffi/cbindgen.toml` | `crates/hypha_ffi/include/hypha/hypha_ffi.h` |
| `scripts/gen-mcap-reader-header.sh` | `crates/hypha_testing_mcap/src/ffi.rs`, through `cbindgen` | `crates/hypha_testing_mcap/cbindgen.toml` | `crates/hypha_testing_mcap/include/hypha/testing/mcap_reader.h` |
| `scripts/traceability.py render` | `docs/traceability.toml` | — | `docs/traceability.md` |

A generator never infers a buffer rule, a nullability rule, an ownership
transfer or a destruction order from a C signature. No generator runs at
application run time, and none adds a runtime artifact.

The C++ handle owners and text readers are hand-written, with no generator.
`crates/hypha-cxx/include/hypha/backend/handles.h` holds:

- `UniqueHandle<T>`, a move-only owner with `get`, `release`, `reset` and `put`.
- One release rule for each handle that has one destroy call: `HyphaConfig`,
  `HyphaLoan`, `HyphaPublisher`, `HyphaSubscriber` and `HyphaWaitSet`. The destroy function of `HyphaWaitSet`
  returns a status, and the owner logs a refusal.

`text_readers.h` holds the `std::expected` text readers. Each reader owns its
output buffer and returns the text, or the status that the C ABI returned. The
`grow` readers start with a fixed buffer and retry once with the length that the
C ABI reports. The `size_query` readers ask for the size, copy, and try twice.

`crates/hypha_ffi/tests/argument_preamble.rs` holds the null-handle tests: one row
for each exported function that returns `HyphaStatus`. Each row passes a null handle and expects
`InvalidArgument`. Output integers and output handles are valid. Every other
argument is null, zero or `None`. A test therefore shows the refusal, not that
the handle check runs before the other checks. Other tests in `crates/hypha_ffi/tests`
cover a null output with a valid handle, a function that returns no status, and
the destroy of null.

### 5.2 What stays handwritten

Each C handle of the C++ SDK has a release rule in `handles.h`, has a handwritten
owner, or is borrowed. The table gives the reason for each handwritten and
borrowed handle.

The C ABI has no owning receive: only the Rust SDK keeps a sample after the
callback (`RawSubscriber::try_receive`), through the safe functions of `hypha_node`.

| Handle or class | Mode | Reason |
|---|---|---|
| `HyphaNode` | handwritten | The session shuts the node down before it destroys it, and only after the cycles are released. |
| `HyphaCycle` | handwritten | A failed destroy keeps the cycle and stops the shutdown. The registry reports the status. |
| `HyphaInputSource` | handwritten | A failed destroy is logged to standard error. A shared holder owns the source. |
| `SubscriberHandle`, `TimerHandle` | handwritten | They are not C handles. They detach the executor registration before they free the shared state. |

Other readers stay handwritten when their input or output is a byte buffer
(`node_state`) or has more than one output buffer
(`hypha_cycle_bind_input_supervision`). A new handle type that owns an attachment
detaches it before it gives up its state, as `SubscriberHandle` does.

### 5.3 Size budgets

| Budget | Limit | Enforced by |
|---|---|---|
| A production Rust file | 600 lines (300 in `hypha_ffi`); a file already over it may only shrink | `scripts/check-size-and-boundaries.sh` |
| A test file, a document | 600 lines (a `docs/design/` note 300) | the same |
| A C++ public header | 500 code lines | `./check.sh` |
| `#[allow]` in shipped Rust, `sleep` in tests, the share of top-layer tests | counted ratchets that may not grow | `scripts/check-size-and-boundaries.sh` |
| Line coverage of each gated Rust crate | 80 % | `scripts/coverage.sh`, run by hand |

A line count shows where to look. It does not measure design quality. Moving
code does not reduce it, and generated code still counts as source. The project
sets no test-to-source ratio and no deletion quota. Do not split a cohesive type
only to meet a line limit.

### 5.4 Rules that keep the code lean

1. One owner for each rule. Age, retention, freshness, timers, parameter parsing
   and supervision exist once, below the C ABI.
2. No cache, mutex, loan counter or limit above the C ABI that repeats a rule
   the library already enforces. A language facade keeps decoded objects and
   their lifetimes, nothing more.
3. Every public symbol, parameter and ABI export has an observable purpose and a
   requirement owner. An unused application caller alone does not show that a
   library capability is dead. Audit the SDKs, tools, examples, documents and
   generated code before you delete a public API.
4. A new mechanism replaces the old one in the same change. No shim or alias
   stays.
5. Add a CMake target only when it carries a distinct build requirement. Two
   interface targets that link the same shared library cannot exclude its cycle
   runtime.
6. Test support lives in `crates/hypha_ffi/tests/common/`. A fixture destroys
   only the resources it owns, in dependency order. It never wipes machine-wide
   shared memory. Keep the tests that need separate process state or a separate
   translation unit, such as the logging module tests.
7. Remove an assertion only when a retained test demonstrably covers the same
   behaviour.

## 6. Design decisions

| Decision | Reason |
|---|---|
| Supervision belongs to the input port, not to a separate object. | The port already owns the history, the counts and the verdict. A separate link object with its own states and limits repeated them. |
| The node state is judged from the cycle's capture. | The capture judges an input once. The node state reports that verdict and judges nothing itself. |
| One limit decides freshness and the fault. | `silence_ms`, measured from each sample's send time, gives both the `Stale` verdict and `stale()`. Two limits that mostly agree were hard to tell apart, and a late sample counted as alive under an acceptance timer. |
| Stagnation needs an alive counter from the payload. | The frame sequence advances when a stuck sender publishes the same payload again. Only the payload shows that its logic is stuck. |
| The log throttle counts host monotonic time. | It bounds console and disk bandwidth, which the host consumes in host time. Host time never goes back, and a paused or jumping simulated clock does not change it. |
| The log engine creates no thread. | The framework creates no thread. A write runs on the thread that logs and is not buffered, so a crash loses no written line. The cost is that a slow disk delays that thread. |
| Schema resolution in a callback. | A lookup waits for an RPC round trip, and the calling thread delivers the answer, so a dispatcher callback gets `InvalidState`. The Rust SDK's `BusNode::resolve_schema_hash` always refuses there. The node's lookup (`schema_lookup` of `hypha_node`, which the tools reach through `hypha_sdk`) is the one exception: it returns a definition the node already holds. Resolve the schema before the run. |
| Age is judged at capture, per binding. | A subscriber that rejects by age cannot serve two ports with different silence limits. |
| The cycle runs due timers before it dispatches ingress. | Continuous ingress cannot postpone timer work. The price is a phase delay and no deadline guarantee. |
| The held sample lives below the C ABI. | The C++ SDK then keeps no retention rule. A `Latest` port has no value before the first sample, and `has()` says so. |
| An output fails the run on a refused send. | The framework never invents a safe command and never drops a send silently (#516). |
| `Node` is the one model for a C++ node. | One model replaces the old builder and the plain endpoints. The builder, its records, `hypha_cycle_describe`, `hypha_node_describe_text` and the untyped subscriber constructor no longer exist. The plain `Publisher`, `Subscriber` and `Timer`, the raw API and the old session handle left production with #930: tests use `hypha::testing::Bus`, and five C functions only they use are declared under `HYPHA_FEATURE_TESTING` (abi.revision 50). |

## 7. Onion-layer testing

Each ring tests only what it adds and trusts the inner rings to have tested theirs. Keep a few thin smoke tests across rings for the wiring; never repeat a permutation matrix in an outer ring.

| Ring | Crates | What its tests own | What it must not re-test |
|---|---|---|---|
| **1. Pure core** | `hypha_wire`, `hypha_time`, `hypha_msgdef`, `hypha_msggen`, `hypha_core`, `hypha_cycle`, `hypha_log` | All logic matrices, edge cases, state machines, and `proptest` invariants (codecs, clocks, TOML rules, supervision, triggers, replay cuts). | — |
| **2. Transport** | `hypha_shm` (Linux, macOS) | IPC mechanics only: SHM loans, service open races, dead-node reclaim, stream shape and port growth, WaitSet wakes, crash/SIGKILL handling. | Wire/codec edge cases, cycle or TOML rules. |
| **3. Node runtime** | `hypha_node`, `hypha_sdk` | Orchestration between core and transport: WaitSet loop, lockstep `/clock_progress`, stream discovery, rewind/shutdown lifecycle. | Pure state-machine permutations already proven in `hypha_cycle`. |
| **4. C ABI** | `hypha_ffi` | FFI boundary contracts only: null/invalid args, buffer-too-small, status mapping, ownership/drop, 1 smoke call per symbol (`argument_preamble`). | Cycle or replay permutation matrices. |
| **5. C++ SDK** | `crates/hypha-cxx` | C++ facade only: RAII/move/drop, compile-time tags, exception/status mapping, `StepHarness` wiring, 1 happy + 1 error smoke test per API. | Re-testing Rust core or FFI matrices through C++. |
| **6. Apps & E2E** | `apps/*`, `examples/` | CLI flags, exit codes, and a few real system scenarios (`hypha record`/`play`/`launch`, `examples/sensor_pipeline`). | Unit-level edge cases of core crates. |

A behaviour test of the node runtime goes to `crates/hypha_node/tests/runtime/`: one test binary (`tests/runtime.rs`) whose modules call the safe functions through the shared fixture in `tests/common/`, without `unsafe`. `crates/hypha_ffi/tests` holds the boundary contracts: null and invalid arguments, status mapping, buffer sizes, ownership and destroy order, ABI values, process-wide C behaviour (signals, last error, log engine) and the allocator. `scripts/check-size-and-boundaries.sh` fails when `hypha_ffi/tests` grows past 2.3 times `hypha_ffi/src` (#527). The test runner is `cargo nextest`, which runs each test in a process of its own: simulated time and the log engine are process-wide.

A C++ test of header-only code (a codec, a time type, a message helper) that starts no node, touches no bus and calls no C function is that code's ring 1, not ring 5 (#336). `scripts/repo-health.sh` reports the share of each ring.
