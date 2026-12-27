# Tool classification

The tools that build, generate, test and analyse the item of
[safety-manual.md](safety-manual.md) §1, with their class under IEC 61508-3 7.4.4, their
version and the evidence that each is fit for use. One author wrote it; nobody else has
reviewed it.

Readers: an assessor, and the engineer who changes a tool or its version.

## 1. Classes and versions

- T3: the tool's output becomes part of the item.
- T2: the tool tests or analyses the item, and a defect of it can hide a fault.
- T1: the tool has no effect on the item or its verification.

The versions come from three files, which a tool change updates in the same change:

- `rust-toolchain.toml`: the Rust compiler, 1.89.0, with clippy, rustfmt and
  `llvm-tools-preview`. `check.sh` fails when it, `Cargo.toml`'s `rust-version` and the
  builder image differ.
- `docker/rust-nightly`: the nightly toolchain of Miri, fuzzing and branch coverage, `nightly-2026-11-14`.
- `docker/Dockerfile`: the builder image. Its base is Ubuntu 26.04, pinned by digest, so
  the versions of the Ubuntu packages are fixed by the image that was built. The Rust
  tools it installs carry exact versions.

A release is built and qualified in the builder image ([release-policy.md](release-policy.md)
§4).

## 2. T3: tools whose output is in the item

| Tool | Version | Output | Evidence |
|---|---|---|---|
| `rustc`, `cargo` | 1.89.0 (`rust-toolchain.toml`) | `libhypha_ffi` | §3 |
| GCC (`g++`), `cmake`, `make` | Ubuntu 26.04 packages in the builder image | `libhypha_cxx.a`, the C++ SDK | The C++ tests run against the built library; the sanitizer runs (§4) |
| GNU `ld` (`binutils`) | Ubuntu 26.04 package | The linked library | `scripts/check-exported-symbols.sh` compares the exported symbols with `crates/hypha_ffi/exported-symbols.txt`; the tests load the linked library |
| `cbindgen` | 0.29.4 | `hypha/hypha_ffi.h` | `check.sh` regenerates the header and fails on a difference (`scripts/gen-ffi-header.sh --verify`); the C++ SDK and its tests compile against it |
| `hypha_msggen` | This tree | The C++ and Rust message types | `hypha_msgdef/golden_md5` checks the MD5 of every repository message; each frame carries the schema hash, and a frame of another definition is refused (FSR-05); `cxx:test_ros1_codec_encode`, `hypha_msgs/messages` |
| Build scripts of `libc` and `serde_core` | `Cargo.lock` | Compile-time switches; one small source file of `serde_core` | None of its own. The tests run on a library built with them ([dependency-assessment.md](dependency-assessment.md) §1) |
| `rustfmt`, `clang-format` | 1.89.0; 23.1.5 | Formatted source | The formatted source is what is reviewed, compiled and tested |
| Coding agents | Not recorded | Source code, tests and documents | The author reviews the output before it is merged ([safety-plan.md](safety-plan.md) §3). It passes the same compiler, lints, tests and checks as other source. What is not shown is in §6 |
| `sccache` | Ubuntu 26.04 package | Cached objects, when a developer sets `RUSTC_WRAPPER` or a compiler launcher | None. A release must be built without it. Nothing checks that (§6) |

## 3. The Rust compiler

The item is built with stock `rustc` 1.89.0. The confidence in its output comes from
testing the built library, not from the compiler (owner, 2026-12-12, #602). The owner
first chose the Ferrocene compiler, qualified by its vendor to IEC 61508 (2026-12-04),
but it does not reach the item's target:

- Its qualified Linux host and target is `x86_64-unknown-linux-gnu`. For aarch64 Linux,
  Ferrocene 26.05 qualifies only the target `aarch64-rhivos2-linux-gnu`, not
  `aarch64-unknown-linux-gnu`.
- The qualified binaries need a paid subscription.

An integrator on x86_64 may still build with Ferrocene. Ferrocene 25.11 is reported to
carry the upstream changes of Rust 1.89 and 1.90; no build of this tree with it exists,
and no CI job runs it.

The evidence for stock `rustc`:

- The Rust and C++ test suites run on the default build, compiled by the same compiler
  ([traceability.md](traceability.md)). They do not run on the vehicle build, which is the item
  ([verification-plan.md](verification-plan.md) §2.1), and the Rust tests do not use the
  release profile.
- AddressSanitizer with UndefinedBehaviorSanitizer and ThreadSanitizer run over the same
  source (`scripts/qualify.sh`), and Miri over a part of it, compiled by the nightly toolchain
  of §1.
- The workspace forbids `unsafe` outside the modules that [rust-style.md](rust-style.md)
  lists, and the panic and arithmetic lints hold on shipped paths.
- One exact compiler version builds every artifact.

## 4. T2: tools that verify the item

| Tool | Version | Use | Evidence |
|---|---|---|---|
| `cargo-nextest` | 0.9.152 | Runs the Rust tests; its JUnit file feeds the report | `scripts/traceability.py` counts every reference and fails a requirement whose tests did not run |
| GoogleTest, `ctest` | `libgtest-dev` and `cmake` of Ubuntu 26.04 | Runs the C++ tests; its XML feeds the report | As above |
| `cargo-llvm-cov` with `llvm-tools-preview` | 0.9.1; the LLVM of Rust 1.89.0, and of `nightly-2026-11-14` for branches | Line and branch coverage of the Rust and C++ tests, the 80 % gate of NFR-10, and the lines no test runs (`scripts/coverage.sh`) | Coverage only adds evidence; a defect could overstate it, or name a line no test runs that a test does run |
| Miri | `nightly-2026-11-14` | Undefined behaviour in the crates with `unsafe` code that need no node, and in the `hypha_shm` ring, masks and layout (`scripts/miri.sh`) | A finding fails the run |
| `loom` | 0.7.3 (`Cargo.lock`) | The orderings of the `hypha_shm` ring, masks, subscriber entries and wake-up flag (`scripts/loom.sh`), a run of `scripts/qualify.sh` | Weakened orderings and planted bugs fail the models ([architecture/shm-transport.md](architecture/shm-transport.md) §6.6). A load never reads a store that comes later (load buffering), so an ordering that only forbids that rests on argument; a model that misses an ordering is a gap of the model |
| Kani, CBMC | 0.68.0 (`docker/Dockerfile`), with the CBMC and nightly its setup fetches | The proofs of `hypha_wire` and `hypha_time` (`scripts/kani.sh`, NFR-08), a run of `scripts/qualify.sh` | A planted bug fails a proof (a reader that keeps its cursor after a refused string). A proof covers its input sizes only, and a defect could report a property as proved |
| `proptest` | 1.12.0 (`Cargo.lock`) | Property tests of the parsers and decoders (NFR-08), and the delivery model of `hypha_shm` (`hypha_shm/delivery_model`) | A failing case is kept and replayed |
| `cargo-fuzz`, libFuzzer | 0.13.2; `nightly-2026-11-14` | The fuzz targets of each parser and decoder (`scripts/fuzz.sh`) | A crash fails the run |
| AddressSanitizer, UndefinedBehaviorSanitizer, ThreadSanitizer | GCC of Ubuntu 26.04 for the C++ code and the runtime; `nightly-2026-11-14` for the Rust code | The C++ tests, and the Rust tests of `crates/` and of the gateway (`scripts/sanitize.sh`) | A report fails the run. A data race and a read past a heap block, planted in `libhypha_ffi`, were each reported (2026-12-19). Limits: [verification-plan.md](verification-plan.md) §2.1 |
| `clippy` | 1.89.0 | The lints of the coding standard ([rust-style.md](rust-style.md)) | `test.sh` runs it with warnings denied |
| `cargo-deny` | 0.22.0 | Advisories, licences and sources of the dependencies | `check.sh` |
| `cargo-mutants` | 27.1.0 | Mutation testing of the pure crates and the lock-free files of `hypha_shm` (`scripts/mutants.sh`, `--shm`) | A defect could report a mutant as killed and overstate the tests. It changes only a copy of the tree. It runs by hand, not in `scripts/qualify.sh` |
| `scripts/traceability.py`, `scripts/qualify.sh` | This tree | The traceability table and the qualification report | `scripts/test_traceability.py`, run by `check.sh` |
| The `check-*.sh` scripts | This tree | The structure, size, feature, symbol and dependency rules | Each names what it checks in its header; `check.sh` runs them |
| `clang-tidy` | Ubuntu 26.04 package | The C++ coding standard (`scripts/clang-tidy.sh`, [cpp-style.md](cpp-style.md)) | A finding fails the run; a check missing from a version could hide a defect |

## 5. T1 tools

`git`, `gh`, `rustup`, `ripgrep`, `tmux`, `lsof`, `shellcheck`, `ruff`, `mypy`,
`chisel` (it cuts the runtime image, not the item), and the text editors. A defect of one of them shows as a failed build, a failed check or a
change that review and the tests see.

## 6. Open items

| Item | Tool |
|---|---|
| On arm64, only the C++ suite runs against the built library (the CI job `cxx-arm64`). The Rust tests, Miri and the sanitizers run on amd64, so their evidence for the compiler's output holds for amd64 | `rustc` |
| Nothing checks that a release is built without `sccache` | `sccache` |
| No evidence for the C++ compiler beyond testing its output | GCC |
| No record names the version of the agent behind a change, and no second person reviews the output (#855) | Coding agents |
