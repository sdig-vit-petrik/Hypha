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
- `cargo tree -e build` adds nothing: the item has no build script and no procedural
  macro outside hypha.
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
| hypha | `hypha_wire`, `hypha_time`, `hypha_core`, `hypha_cycle`, `hypha_node`, `hypha_shm`, `hypha_sys`, `hypha_log`, `hypha_msgdef`, `hypha_msgs`, `hypha_ffi`, `hypha_fieldbus` (linked through `hypha_node` until #847 removes it); `hypha_replay` outside the vehicle build | Both | The item ([safety-manual.md](safety-manual.md) §2) |
| Operating-system calls | `libc` 0.2.189, called by `hypha_sys` alone | Both | The kernel services of [failure-analysis.md](failure-analysis.md) §3.7 |
| Parameter file | `toml` 0.9.12 with `toml_parser` 1.1.3, `toml_datetime` 0.7.5, `toml_writer` 1.1.2, `serde_spanned` 1.1.1, `serde_core` 1.0.230, `winnow` 0.7.15 and 1.0.4 | Start-up | Parse a node's parameter file and its `[log]` table, in `hypha_core` and `hypha_log` |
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
| TR-05 | reclaims the resources of a dead participant when a node of the same name starts | `hypha_shm/stream_probe`; the unit tests of reclaim in `hypha_shm` (`discovery.rs`, `masks.rs`) | |
| TR-06 | establishes the same connections whatever the start order | `hypha_shm/start_order_matrix` | |
| TR-07 | keeps two domains apart | `hypha_shm/domain_isolation` | |
| TR-08 | creates no thread | `hypha_shm/housekeeping_creates_no_thread` | |
| TR-09 | wakes a waiting reader on every send | `hypha_shm/waitset_wake_cadence`; a wake-up to a bell that is gone is counted as failed (`wake.rs`, `a_wake_that_finds_no_bell_is_counted_as_failed`; the `subscriber waker` row of the `hypha_shm` fault test `any_value_in_any_shared_word_gives_a_documented_result`). A failed wake-up is retried by the next send (FM-100, FM-101) | No test makes the `FUTEX_WAKE` call itself fail, so the retry after a failed call is not tested |
| TR-10 | maps a publisher's payload read-only in its readers | A subscriber maps payloads with `hypha_sys::shm::ReadMapping` (SHM-D2). The `hypha_shm` fault test `a_subscriber_maps_only_its_own_control_page_writable_and_slots_read_only` reads `/proc/self/maps` and checks that the payload slots are `r--s` | The test runs on Linux only. It checks the mapping permissions, not a write into a payload |
| TR-11 | does not corrupt the memory of the process that hosts it, whatever its shared state holds | `hypha_shm` forbids `unsafe`; `hypha_sys` hands out only checked atomic and byte views ([safety-manual.md](safety-manual.md) §2); loom and Miri as above. The fault tests of `hypha_shm` (`crates/hypha_shm/src/fault_tests`) write chosen and seeded values into every shared word and kill a peer at each step of a loan, a send, a receive and a release | The values come from one process and a fixed seed, not from a stray write in a real peer. No second person has reviewed the `unsafe` code of `hypha_sys` |
| TR-12 | returns from every call in bounded time | Inspection: no lock on the data path; each loop on it is bounded by the ring depth or the pool size; the registry lock waits at most 2 s, off the data path ([failure-analysis.md](failure-analysis.md) FM-98, [architecture/shm-transport.md](architecture/shm-transport.md) §6.3) | No worst-case analysis; the kernel calls are not bounded by hypha. The argument rests on AoU-01 |

## 4. The other parts

| Part | hypha requires | Phase | Shown by | Not shown |
|---|---|---|---|---|
| `toml` and the crates it pulls in | A parameter file parses to its values or to an error; no input aborts the process | Start-up only: a node parses its file at creation and reads the parsed values after | `hypha_core/parameters`, the fuzz target `config_load`; a refusal fails node creation (FSR-18) | hypha writes no TOML; `toml_writer` is linked by `toml` and not called |
| `log` | A record reaches the logger that `hypha_log` installs, or nothing | Both, on a fault | `hypha_log/*` | |
| `libc` | Each call `hypha_sys` makes behaves as the Linux manual states | Both | The tests that exercise the calls; the failure modes of each kernel service ([failure-analysis.md](failure-analysis.md) §3.7) | The `libc` bindings are not reviewed against the kernel headers |
| Rust `std` | — | Both | — | Not assessed, like the compiler that ships it |

## 5. Functions that are present and not needed

- The C functions of `hypha_ffi.h` that a safety function does not need are marked
  `not needed` in [safety-manual.md](safety-manual.md) §4. They stay in the
  library, and a call of the subset still runs part of their code (§4 there).
- The vehicle build (`--no-default-features`, `scripts/check-vehicle.sh`) leaves out
  `hypha_replay` and the step harness. It keeps their C functions as stubs that refuse
  with `NotAvailable`, so one header serves both builds.
- `toml` and the crates it pulls in serve the parameter file, which a safety function
  does not need (§4 there). They run only when a parameter file is read.
- Unreachable code inside `std`, `libc` and `toml` has not been looked for.

## 6. Ways to close the gaps

In order of cost:

1. A test that makes a wake-up fail (TR-09) and one that writes into a received payload
   from a subscriber's process (TR-10).
2. A second person's review of the `unsafe` code of `hypha_sys` (TR-11).
3. A worst-case analysis of the data path and its kernel calls (TR-12), or the
   system-level argument (watchdog and safe state, AoU-01) accepted in the integrator's
   safety case.
