# Dependency assessment

The software in `libhypha_ffi` that hypha did not write: what hypha needs from each
part, what shows that it delivers, and what is not shown. It answers the questions
IEC 61508-3 asks of pre-existing software (7.4.2.12, 7.4.2.13), as engineering
information; nobody has reviewed it.

Readers: an integrator who judges the transport, and the engineer who updates a dependency.

## 1. Status

- None of the dependencies has been assessed against a safety standard by this
  project, and hypha claims nothing for them.
- The list is the output of `cargo tree --locked -p hypha_ffi -e normal` at C ABI
  revision 31. `Cargo.lock` pins every version; `cargo deny` checks advisories and
  licences on every change.
- A dependency update updates this document in the same change.

## 2. The parts (init-only vs. steady-state runtime)

A deployed node runs in two phases:

1. **Initialization (before `WaitSet::run` / first cycle step):** loads and validates the
   parameter file (`toml`, `serde`, `winnow`), checks message definitions (`hypha_msgdef`),
   checks host limits (`preflight`, `shm_capacity`), and opens iceoryx2 services
   (`flatbuffers`, `postcard`, `cobs`, `sha1_smol`). Every configuration or policy fault
   fails stop (exit 78) before any cycle runs or publishes an output. All hypha init
   parsing is safe Rust and fuzz-tested (`config_load`, `msgdef_parse`).
2. **Steady-state loop (inside `WaitSet::run` and each cycle step):** executes only the
   data path — `hypha_wire` (in-tree zero-dependency CRC-32C), `hypha_core`, `hypha_cycle`,
   `hypha_time` (`clock_gettime`), `hypha_node`, `hypha_iceoryx2` + iceoryx2's lock-free
   data/event path (`loan`, `send`, `receive`, `notify`, `wait`), `hypha_sys` (signal
   flag), and `hypha_log` (only when a fault logs; silent on the hot path per `AoU-20`).

| Part | Crates | Phase | Role |
|---|---|---|---|
| iceoryx2 0.10.1 (macOS and Windows only; Linux uses `hypha_shm`) | 24 (`iceoryx2`, `iceoryx2-cal`, `iceoryx2-bb-*`, `iceoryx2-pal-*`, `iceoryx2-log*`) | Init + Steady-state | Shared-memory segments, lock-free queues, discovery, events, dead-node cleanup |
| Pulled in by iceoryx2 | `flatbuffers` (with `bitflags`), `postcard`, `cobs`, `sha1_smol`, `tiny-fn`, `enum-iterator` | Init (service setup & discovery) | iceoryx2 service configuration files and naming; not on the send/receive data path |
| Operating-system calls | `libc`, through `hypha_sys` alone in the hypha crates | Init + Steady-state | System calls (`clock_gettime`, `timerfd`, `sigaction`, `fstat`, `open`, `send`, `rlimit`, `statvfs`) |
| Configuration | `toml` 0.9.12 with `toml_parser`, `toml_datetime`, `toml_writer`, `serde_spanned`, `winnow` (`0.7.15`, `1.0.4`); `serde`, `serde_core` | Init only | Parsing the node's parameter file (and iceoryx2's config) before the run loop starts |
| Errors and logging facade | `thiserror`, `log` | Init + Steady-state (on fault) | Error types and the log facade |
| Build time only | `proc-macro2`, `quote`, `syn`, `unicode-ident`, `serde_derive`, `thiserror-impl`, `enum-iterator-derive`, `iceoryx2-bb-derive-macros` | Build only | Procedural macros; generate code at compile time |
| Rust runtime | `core`, `alloc`, `std` of the Rust version pinned in `rust-toolchain.toml` | Init + Steady-state | The language runtime |
| C++ runtime | The standard library of the builder image's GCC | In the application | The SDK headers use it |
| Platform | Linux, the MMU, POSIX shared memory, the monotonic clock | — | Outside the item; an assumption of use |

CRC-32C has no external dependency: `hypha_wire::crc32c` computes it in-tree (#568).

## 3. What hypha requires of the transport

iceoryx2 is the part whose failure matters most: its code and its shared state are in
every node. The frame checks of hypha make it a black channel for the *data*
([communication-integrity.md](communication-integrity.md)): corruption, loss,
repetition, reordering and delay of a message are detected by hypha whatever the
transport does. The requirements below are the properties the black-channel argument
does not cover.

| ID | hypha requires that the transport | Shown by | Not shown |
|---|---|---|---|
| TR-01 | never blocks a publisher on a slow or dead reader | `hypha_iceoryx2/subscriber_depth`, `hypha_sdk/peer_kill_isolation` | No analysis of its lock-free algorithms; no test under scheduling stress |
| TR-02 | refuses a loan at once when the pool is empty | `hypha_iceoryx2/payload_capacity`, `hypha_ffi/publisher_payload_capacity` | |
| TR-03 | uses no more shared memory than the declared limits of a bounded topic | `hypha_iceoryx2/shm_capacity`, `hypha_iceoryx2/resource_qos` | Memory over time under sustained overload is not measured |
| TR-04 | lets survivors continue, without loss or refusal, when a participant is killed at any point | `hypha_iceoryx2/stale_resource_reclaim`, `hypha_sdk/peer_kill_isolation` | |
| TR-05 | reclaims the resources of a dead participant when a node of the same name starts | `hypha_iceoryx2/stale_resource_reclaim` | |
| TR-06 | establishes the same connections whatever the start order | `hypha_iceoryx2/start_order_matrix` | |
| TR-07 | keeps two domains apart | `hypha_iceoryx2/domain_isolation` | |
| TR-08 | creates no thread | `hypha_iceoryx2/housekeeping_creates_no_thread` | |
| TR-09 | wakes a waiting reader on every send | `hypha_iceoryx2/notification`, `hypha_iceoryx2/waitset_wake_cadence` | A failed notification is counted (`transport.failed_notifications`); nothing polls |
| TR-10 | maps a publisher's data segment read-only in its readers | Inspection of iceoryx2 (`AccessMode::Read`), [architecture.md](architecture.md) §3.4 | No test |
| TR-11 | does not corrupt the memory of the process that hosts it, whatever its shared state holds | — | **Nothing.** A stray write into a connection segment, which every participant can write, has not been injected ([failure-analysis.md](failure-analysis.md) O-1) |
| TR-12 | returns from every call in bounded time | — | **Nothing.** No worst-case analysis |

TR-11 and TR-12 decide how far the black-channel argument reaches. Without them the
honest statement is: a fault inside the transport can stop or crash a node, and the
system must then reach its safe state by the watchdog (AoU-01).

On Linux TR-11 is argued by memory isolation, and no fault-injection test is planned
([failure-analysis.md](failure-analysis.md) §6.6). TR-12 rests on AoU-01 alone.

On Linux, `hypha_shm` replaces `iceoryx2` (see `docs/design/shm-transport.md`); `iceoryx2`
remains unpatched for macOS and Windows development hosts.

## 4. The other parts

| Part | hypha requires | Shown by | Not shown |
|---|---|---|---|
| `toml`, `serde` (init only) | A parameter file parses to its values or to an error; no input aborts the process | `hypha_core/parameters`, the fuzz target `config_load`; fail-stop exit 78 before any cycle runs | |
| Operating-system crates | Each call hypha makes behaves as the Linux manual states | The tests that exercise the calls | On Linux the calls and their failure modes are listed in [failure-analysis.md](failure-analysis.md) §3.7; elsewhere, no list |
| Procedural macros | Correct generated code | The tests of the code they generate | A defect in them can put a defect in the code |
| Rust `std` | — | — | Not assessed, like the compiler that ships it |

## 5. Functions that are present and not needed

- On Linux the library links no iceoryx2. Its functions are not present there.
- The C functions of `hypha_ffi.h` that a safety function does not need are marked
  `not needed` in [failure-analysis.md](failure-analysis.md) §6.7. They stay in the
  library, and a call of the subset still runs part of their code (§6.7 there).
- `toml`, `serde` and `winnow` are linked for the parameter file, which a safety
  function does not need (§6.7 there). They run only when a parameter file is read.
- Unreachable code inside `std` and the other crates has not been looked for.

## 6. Ways to close the gaps

In order of cost:

1. A list of the system calls in use, from the operating-system crates. For Linux it is in
   [failure-analysis.md](failure-analysis.md) §3.7.
2. For TR-11 and TR-12 on iceoryx2 (macOS and Windows): an assessment of iceoryx2 as pre-existing software, or a
   certified variant from its vendor if one exists, or the system-level argument
   above (watchdog and safe state) accepted in the integrator's safety case.
