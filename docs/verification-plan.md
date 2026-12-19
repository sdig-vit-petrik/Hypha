# Verification plan

What the verification of the item ([safety-manual.md](safety-manual.md) §1) runs, and
what each run must show, for a claim of SIL 1 on Linux (IEC 61508-3 7.9, the techniques
of Annex A and B). One author wrote it; nobody else has reviewed it, and no one
independent of the author verifies yet (#855).

Readers: an assessor, and the engineer who changes a check or a test.

## 1. What is verified

The vehicle build of `libhypha_ffi` on Linux (`--no-default-features`), with the C++ SDK,
at one commit. The version is the commit and the C ABI revision; the report names both.

## 2. Techniques and pass criteria

| Technique | IEC 61508-3 | How | Pass criterion |
|---|---|---|---|
| Functional testing of each requirement | Table A.5, functional and black-box testing (B.3) | The Rust tests (`cargo nextest`) and the C++ tests (`ctest`) that [traceability.toml](traceability.toml) names for it | Every test named ran and passed. Every safety requirement (class SR) is verified, or open with a recorded gap |
| Vehicle build | 7.1, Annex D, the item and its build ([isa-checklist.md](isa-checklist.md) ISA-01) | `scripts/check-vehicle.sh`, the `vehicle` run of `scripts/qualify.sh`: the library built with `--no-default-features` has no replay crate and no step harness, exports every C function of the default build, and refuses simulated time and the step harness with `NotAvailable`. The other rows run on the default build, which holds the replay and the step harness | The check passes. It shows what the vehicle build leaves out; it does not repeat the functional tests on it |
| Boundary values and equivalence classes | Table B.2, boundary value analysis; Table B.3, equivalence classes | The boundary tests of the C interface (`hypha_ffi/abi_boundary_values`, `parameter_boundary`, `status_and_schema_boundary` and the others), and `proptest` over the parsers and decoders (NFR-08) | As above |
| Interface testing | Table A.5, interface testing | `hypha_ffi/argument_preamble`: a row for every function of the C header, with its null and invalid arguments | As above; a function without a row fails |
| Structural coverage | Table B.2, structural test coverage | `scripts/coverage.sh`: line coverage of the Rust tests and of the C++ tests, which load an instrumented `libhypha_ffi`; branch coverage of the Rust tests, on the nightly | The core crates cover at least 80 % of their lines (NFR-10). Each line of the item that no test runs carries a `// COVERAGE:` mark that gives the reason (`scripts/traceability.py uncovered`); no mark covers only lines a test runs. Branch coverage is reported, not gated |
| Dynamic analysis | Tables A.5 and A.9, dynamic analysis and testing (B.2) | Miri (`scripts/miri.sh`). AddressSanitizer with LeakSanitizer, and ThreadSanitizer, over the Rust tests of `hypha_sys`, `hypha_shm` and `hypha_node` and over the C++ tests, with the Rust library and its standard library instrumented (`scripts/sanitize.sh`). UndefinedBehaviorSanitizer over the C++ code | No finding. The finding covers less than the item: Miri does not run `hypha_ffi`, because it cannot run a node (a node calls `getrlimit`, opens shared memory and spawns peers). Of `hypha_shm`, Miri runs only the ring, mask and layout modules. A sanitizer follows the addresses of one process and does not relate two mappings of one segment. A publisher and a subscriber map a segment each, so it sees no race between them, and no access past a segment's end that lands in mapped memory; the loom models and the delivery model cover that protocol ([architecture/shm-transport.md](architecture/shm-transport.md) §6.6). The Rust tests of `hypha_ffi` are not in the run: some leave handles unreleased, which LeakSanitizer reports. The C++ tests reach `hypha_ffi` through the SDK. On macOS the run instruments the C++ code only |
| Model checking | Table A.9, formal verification | The loom models of the lock-free words of `hypha_shm` (`scripts/loom.sh`, [architecture/shm-transport.md](architecture/shm-transport.md) §6.6): every interleaving of each model, with no preemption bound | Every model passes. It covers the model's size and loom's memory model only: a load never reads a later store, and the paths §6.6 lists are not modelled |
| Bounded proof | Table A.9, formal verification | The Kani proofs of `scripts/kani.sh`: the frame header and the wire reader of `hypha_wire`, the span conversion and the first deadline, rewind and idle paths of the period kernel of `hypha_time`, for every input up to each proof's size | Every proof passes: no panic, overflow or out-of-bounds access, and each stated property holds. Not proved: the CRC, whose hardware kernels are intrinsics Kani does not model, and the expiry and grid paths of the period kernel, whose `i128` division CBMC does not solve in hours |
| Fault injection | 7.4.2.8 and 7.4.2.9, independence of a faulty peer (TR-11) | The fault tests of `hypha_shm` (`crates/hypha_shm/src/fault_tests`, [failure-analysis.md](failure-analysis.md)): a peer killed at each step, chosen and seeded values in every shared word, endpoints that join and leave | Every test passes |
| Model-based testing | Table A.5, model based testing | `hypha_shm/delivery_model`: drawn sequences of open, close, loan, send, receive, hold and release on one topic, run on the transport and on a reference model of its delivery rules ([architecture/shm-transport.md](architecture/shm-transport.md) §6.6) | Every case agrees with the model. It covers one process and one thread; what two processes do at once is left to the fault tests and the loom models |
| Fuzzing | Table B.2, error guessing | `scripts/fuzz.sh`: each fuzz target of a parser or decoder, 60 s by default | No crash |
| Mutation testing | Table B.2, error seeding | `scripts/mutants.sh` over the pure core crates, and with `--shm` over the lock-free files of `hypha_shm`. It takes hours, so it runs by hand before a release, not in `scripts/qualify.sh` | Each surviving mutant is killed by a new test or has a written reason at the code it changes: an equivalent mutant, or one that only a loom model reaches |
| Static analysis and the coding standard | Table A.9, static analysis (B.8); Table A.4, design and coding standards (B.1) | Clippy with `-D warnings` (`test.sh`) and the checks of `check.sh` ([rust-style.md](rust-style.md)); clang-tidy over the C++ SDK (`scripts/clang-tidy.sh`, [cpp-style.md](cpp-style.md)) | No finding |
| Traceability | Table A.9, forward and backward traceability | `scripts/traceability.py render --verify` in `check.sh` | Every requirement has an entry and every C, R or F failure mode a safety requirement |
| Performance | Table A.5, performance testing (B.6) | `scripts/rated-load.sh`, `scripts/overload.sh` | Reported only: no limit holds until a reference platform is defined (NFR-03, NFR-05) |

The column names the table and row of IEC 61508-3:2010 (Annex A and B) that each
technique serves. The author made the mapping; the assessor checks it.

The tools and the evidence that each is fit for use are in
[tool-qualification.md](tool-qualification.md).

## 3. The report

`scripts/qualify.sh` runs every technique of §2 but mutation testing on one commit and writes
`target/qualification/report.md`. The report gives:

- the commit, the C ABI revision, the host, the compilers and the builder image;
- the result of each run of §2;
- the line and branch coverage of each crate of the item;
- each requirement, with its class, failure modes, method, status and the tests run;
- the safety requirements that are not verified.

Its exit status is in the header of `scripts/qualify.sh`: 0 when every requirement is
verified, 3 when the only ones that are not have no test yet and a recorded gap. CI accepts
both. A release attaches the report and names the requirements it did not verify
([release-policy.md](release-policy.md) §4).

## 4. Open items

| Item | Issue |
|---|---|
| Independent verification | #855 |
