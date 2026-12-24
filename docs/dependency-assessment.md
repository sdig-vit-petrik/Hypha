# Dependency assessment

The software in `libhypha_ffi` on Linux that hypha did not write, and the transport that
it did: what hypha needs from each part, what shows that it delivers, and what is not
shown. It answers the questions IEC 61508-3 asks of pre-existing software (7.4.2.12,
7.4.2.13), as engineering information; nobody has reviewed it.

Readers: an integrator who judges the item's parts, and the engineer who updates a dependency.

## 1. Status

- None of the dependencies has been assessed against a safety standard by this
  project, and hypha claims nothing for them.
- The list is the output of `cargo tree --locked -p hypha_ffi -e normal` for the
  targets `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`, at the commit
  the evidence report names. Both targets give the same list. `Cargo.lock` pins every version;
  `cargo deny` checks advisories and licences on every change.
- Outside hypha, the item has no build dependency and no procedural macro.
- Two linked crates have a build script: `libc` and `serde_core`. Each asks the compiler for its
  version and sets compile-time switches. The script of `serde_core` also writes a small Rust
  file that is compiled into the item. `cargo tree` does not show build scripts; the
  `build.rs` files of the crates in the table of §2 were read.
- A dependency update updates this document in the same change.

## 2. The parts

A node runs in two phases:

1. Start-up, before the first `WaitSet` run: the node reads its parameter file (`toml`),
   checks message definitions (`hypha_msgdef`), checks `/dev/shm`, and opens its
   `hypha_shm` ports. A configuration or endpoint-limit fault fails at creation, before a cycle
   runs or sends an output (FSR-18, FSR-45).
2. Steady state, inside a `WaitSet` run and each cycle step: the data path of
   `hypha_wire` (the frame and its CRC-32C, computed in-tree), `hypha_core`,
   `hypha_cycle`, `hypha_time`, `hypha_node`, `hypha_shm` and `hypha_sys`, and `log`
   when a fault logs (AoU-20).

| Part | Crates | Phase | Role |
|---|---|---|---|
| hypha | `hypha_wire`, `hypha_time`, `hypha_core`, `hypha_cycle`, `hypha_node`, `hypha_shm`, `hypha_sys`, `hypha_log`, `hypha_msgdef`, `hypha_msgs`, `hypha_ffi`; `hypha_replay` outside the vehicle build | Both | The item ([safety-manual.md](safety-manual.md) §2) |
| Operating-system calls | `libc` 0.2.189, called by `hypha_sys` alone | Both | The kernel services of [failure-analysis.md](failure-analysis.md) §3.7 |
| Parameter file | `toml` 0.9.12 with `toml_parser` 1.1.3, `toml_datetime` 0.7.5, `serde_spanned` 1.1.1, `serde_core` 1.0.230, `winnow` 0.7.15 and 1.0.4 | Start-up | Parse a node's parameter file and its `[log]` table, in `hypha_core` and `hypha_log` |
| Log facade | `log` 0.4.34 | Both, on a fault | The log records of the hypha crates |
| Rust runtime | `core`, `alloc`, `std` of the Rust version pinned in `rust-toolchain.toml` | Both | The language runtime |
| C++ runtime | The standard library of the builder image's GCC | In the application | The SDK headers use it |
| Kernel | Linux | Both | Pre-existing software ([failure-analysis.md](failure-analysis.md) §3.7, AoU-23) |

On macOS `hypha_node` uses `hypha_shm` too. That system is a development host outside the
item, and this document does not assess it. Windows is not supported.

## 3. What hypha requires of the transport

The transport is `hypha_shm`, hypha's own code. The frame checks make it a black channel
for the data ([communication-integrity.md](communication-integrity.md)): corruption,
loss, repetition, reordering and delay of a message are detected whatever the transport
does. The requirements below are what the black-channel argument does not cover. The
ordering of the rings and slot masks (SHM-R1 to R4, SHM-P1 to P4,
[architecture/shm-transport.md](architecture/shm-transport.md) §6) is checked by the loom models of `scripts/loom.sh`
and by Miri over the ring and masks (`scripts/miri.sh`).

| ID | hypha requires that the transport | Shown by | Not shown |
|---|---|---|---|
| TR-01 | never blocks a publisher on a slow or dead reader | `hypha_shm/subscriber_depth`, `hypha_sdk/peer_kill_isolation`; a full ring evicts (SHM-R1 to R4, loom) | |
| TR-02 | refuses a loan at once when the pool is empty, and a growth `/dev/shm` refuses waits without stopping a send | `hypha_shm/payload_capacity`, `hypha_shm/shm_capacity`, `hypha_ffi/publisher_payload_capacity` | |
| TR-03 | uses no more shared memory than the declared limits of a bounded topic | `hypha_shm/shm_capacity`, `hypha_shm/resource_qos` | Memory over time under sustained overload is not measured on Linux (NFR-05) |
| TR-04 | lets survivors continue, without loss or refusal, when a participant is killed at any point | `hypha_sdk/peer_kill_isolation`, `hypha_shm/dead_publisher_not_counted` | |
| TR-05 | reclaims the resources of a dead participant when a node of the same name starts, or when an endpoint of its stream finds it dead | `hypha_shm/stream_probe`; the unit tests of reclaim in `hypha_shm` (`discovery.rs`, `masks.rs`); the tests of FM-118 ([failure-analysis.md](failure-analysis.md) §3.10) | |
| TR-06 | establishes the same connections whatever the start order | `hypha_shm/start_order_matrix` | |
| TR-07 | keeps two domains apart | `hypha_shm/domain_isolation` | |
| TR-08 | creates no thread | `hypha_shm/housekeeping_creates_no_thread` | |
| TR-09 | wakes a waiting reader after a send, unless a wake-up is already pending | `hypha_shm/waitset_wake_cadence`. What follows a wake-up that fails is in [failure-analysis.md](failure-analysis.md) §3.7 (FM-100) | No test makes the `FUTEX_WAKE` call itself fail, so the retry after a failed call is not tested |
| TR-10 | maps a publisher's payload read-only in its readers | `hypha_ffi/payload_write_isolation`: a subscriber that writes into a payload ends, and another subscriber reads the frame whole. The test of FM-97 ([failure-analysis.md](failure-analysis.md) §3.10) checks the mapping permissions | A process that maps the file writable on its own is not stopped (AoU-12) |
| TR-11 | does not corrupt the memory of the process that hosts it, whatever its shared state holds | The argument of [safety-manual.md](safety-manual.md) §2; loom and Miri as above; the tests of FM-10, FM-23 and FM-40 ([failure-analysis.md](failure-analysis.md) §3.10) | The tests do not write every shared word ([failure-analysis.md](failure-analysis.md) §5.1). No second person has reviewed the `unsafe` code of `hypha_sys` |
| TR-12 | returns from every call in bounded time | Inspection (details below) | No worst-case analysis; the kernel calls are not bounded by hypha. The argument rests on AoU-01 |

### TR-12: details

What an inspection of a loan, a send and a receive on an open port found:

- Each loop is bounded by the ring depth or the pool size.
- Each call takes mutexes of its own process: a loan and a send take the mutex of the
  publisher's port, a receive those of the subscriber. Only another thread of the process that
  uses the same endpoint can hold them. No other process can.
- The look for dead nodes also takes the lists of endpoints of the node, which the threads of
  the process share.
- A loan can wait for the growth mutex of its publisher. It does so when a subscriber waits for
  its admission, or when the message needs a larger slot class. Another thread may hold that
  mutex while it creates and reserves files.
- A loan can create, reserve and remove files itself: for an admission, for a larger slot class,
  and, at most once a second, for the housekeeping.
- A loan and a receive look for dead nodes every 5 s. They open the node files, and try the
  registry lock without waiting for it ([failure-analysis.md](failure-analysis.md) FM-98).
- The receive of a wildcard subscription can wait for the registry lock, at most 2 s (FM-98).

Otherwise a call waits for the registry lock only when it creates or destroys a node, an
endpoint or a `WaitSet`, or reads the list of nodes and topics.

## 4. The other parts

| Part | hypha requires | Phase | Shown by | Not shown |
|---|---|---|---|---|
| `toml` and the crates it pulls in | A parameter file parses to its values or to an error; no input aborts the process | Start-up only: a node parses its file at creation and reads the parsed values after | `hypha_core/parameters`, the fuzz target `config_load`; a refusal fails node creation (FSR-18) | hypha writes no TOML, and the writer of `toml` is not linked |
| `log` | A record reaches the logger that `hypha_log` installs, or nothing | Both, on a fault | `hypha_log/*` | |
| `libc` | Each call `hypha_sys` makes behaves as the Linux manual states | Both | The tests that exercise the calls; the failure modes of each kernel service ([failure-analysis.md](failure-analysis.md) §3.7) | The `libc` bindings are not reviewed against the kernel headers |
| Rust `std` | — | Both | — | Not assessed, like the compiler that ships it |

## 5. Functions that are present and not needed

- The C functions of `hypha_ffi.h` that a safety function does not need are marked
  `not needed` in [safety-manual.md](safety-manual.md) §4. They stay in the
  library, and a call of the subset still runs part of their code (§4 there).
- The vehicle build (`--no-default-features`, `scripts/check-vehicle.sh`) leaves out
  `hypha_replay`, the step harness and the bus listing, with their C functions. It exports
  the functions of `crates/hypha_ffi/vehicle-symbols.txt` only (#905).
- `toml` and the crates it pulls in serve the parameter file, which a safety function
  does not need (§4 there). They run only when a parameter file is read.
- Unreachable code inside `std`, `libc` and `toml` has not been looked for.

## 6. Ways to close the gaps

In order of cost:

1. A test that makes a wake-up call fail (TR-09).
2. A second person's review of the `unsafe` code of `hypha_sys` (TR-11).
3. A worst-case analysis of the data path and its kernel calls (TR-12), or the
   system-level argument (watchdog and safe state, AoU-01) accepted in the integrator's
   safety case.
