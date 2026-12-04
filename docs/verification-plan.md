# Verification plan

What the verification of the item ([safety-manual.md](safety-manual.md) §1) runs, and
what each run must show, for a claim of SIL 1 on Linux (IEC 61508-3 7.9, the techniques
of Annex A and B). One author wrote it; nobody else has reviewed it, and no one
independent of the author verifies yet (#598).

Readers: an assessor, and the engineer who changes a check or a test.

## 1. What is verified

The vehicle build of `libhypha_ffi` on Linux (`--no-default-features`), with the C++ SDK,
at one commit. The version is the commit and the C ABI revision; the report names both.

## 2. Techniques and pass criteria

| Technique | How | Pass criterion |
|---|---|---|
| Functional testing of each requirement | The Rust tests (`cargo nextest`) and the C++ tests (`ctest`) that [traceability.toml](traceability.toml) names for it | Every test named ran and passed. Every safety requirement (class SR) is verified, or open with a recorded gap |
| Boundary values and equivalence classes | The boundary tests of the C interface (`hypha_ffi/abi_boundary_values`, `parameter_boundary`, `status_and_schema_boundary` and the others), and `proptest` over the parsers and decoders (NFR-08) | As above |
| Interface testing | `hypha_ffi/argument_preamble`: a row for every function of the C header, with its null and invalid arguments | As above; a function without a row fails |
| Structural coverage | `scripts/coverage.sh`: line coverage of the Rust tests | The core crates cover at least 80 % of their lines (NFR-10). The report gives the coverage of each crate of the item |
| Dynamic analysis | Miri (`scripts/miri.sh`), AddressSanitizer with UndefinedBehaviorSanitizer and ThreadSanitizer over the C++ tests (`scripts/sanitize.sh`) | No finding |
| Fuzzing | `scripts/fuzz.sh`: each fuzz target of a parser or decoder, 60 s by default | No crash |
| Static analysis and the coding standard | Clippy with `-D warnings` (`test.sh`) and the checks of `check.sh` ([rust-style.md](rust-style.md)); clang-tidy over the C++ SDK (`scripts/clang-tidy.sh`, [cpp-style.md](cpp-style.md)) | No finding |
| Traceability | `scripts/traceability.py render --verify` in `check.sh` | Every requirement has an entry and every C, R or F failure mode a safety requirement |
| Performance | `scripts/rated-load.sh`, `scripts/overload.sh` | Reported only: no limit holds until a reference platform is defined (NFR-03, NFR-05) |

The tools and the evidence that each is fit for use are in
[tool-qualification.md](tool-qualification.md).

## 3. The report

`scripts/qualify.sh` runs every technique of §2 on one commit and writes
`target/qualification/report.md`. The report gives:

- the commit, the C ABI revision, the host, the compilers and the builder image;
- the result of each run of §2;
- the line coverage of each crate of the item;
- each requirement, with its class, failure modes, method, status and the tests run;
- the safety requirements that are not verified.

Its exit status is in the header of `scripts/qualify.sh`. A release needs status 0
([release-policy.md](release-policy.md) §4).

## 4. Open items

| Item | Issue |
|---|---|
| Each line of the item that no test runs is neither justified nor removed. This needs a coverage run on Linux, in the builder image | #604 |
| Branch coverage is not measured: it needs a nightly compiler | #604 |
| The C++ tests add no coverage figure | #604 |
| The loom models (`scripts/loom.sh`) are not part of `scripts/qualify.sh` | #593 |
| Fault injection and process kills of `hypha_shm` | #593 |
| Independent verification | #598 |
