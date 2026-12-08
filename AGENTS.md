# hypha agent instructions

hypha is a SIL0 robotics middleware framework. Rust owns the core and C ABI;
C++ is the primary application SDK. `CLAUDE.md` links to this file, which
overrides parent agent instructions. Claude Code, Codex, GitHub Copilot, Gemini
CLI and Antigravity use these same rules.

## Work

- Start with the task and the relevant code. In this indexed checkout, use `codegraph explore` before text search when locating code; skip it when `.codegraph/` is absent.
- Make the smallest complete change. Read the linked document only when its topic applies. Do not run a review protocol, install skills, or delegate by default.
- Before writing code for a feature, new file, or ABI change, answer four placement questions: (1) which existing crate, module, and type owns this (verify with `codegraph explore` when `.codegraph/` is present), (2) why extending it will not suffice if adding a sibling type, module, or symbol, (3) which layer holds the logic vs. the thin wrapper, and (4) what existing helpers are reused and what old code is removed. Structure needs the owner's approval before editing (a new module, a new public C ABI symbol, or more than 200 net production lines, tests and docs excluded); implementation and behavior choices inside an approved plan stay delegated.
- Guard against bloat: prefer extending an existing or table-driven test over adding a new standalone test file or duplicating setup helpers; when a large test file or reference doc reaches its cap, split it by topic (`<suite>/<topic>.rs`, `docs/<topic>/<subtopic>.md`) rather than growing a monolith. Keep bug-fix regression tests focused; keep `docs/design/` notes ≤300 lines and fold or delete them once implemented. File-size ceilings and boundary rules are enforced by `scripts/check-size-and-boundaries.sh` via `./check.sh`.
- Optional `hypha-rust` and `hypha-cxx` specialists may take bounded, independent assignments. The orchestrator sets file ownership and the C ABI contract first, then owns integration and the final checks.
- Preserve the user's unrelated changes. Do not commit unless asked.
- Work belongs to a GitHub issue. Cut each branch with `git switch -c <type>/<issue>-<slug> --no-track origin/develop`: a branch that tracks `develop` pushes to `develop`. Name the branch `<type>/<issue>-<slug>` and end each commit message with `Refs #N`, or `Fixes #N` when it finishes the issue (`docs/release-policy.md` §7). Keep commit subjects imperative, ≤72 characters, in `<scope>: <what>` form (plain technical prose).
- Open a pull request as a draft and mark it ready once its checks are back. Write its body in the sections of `.github/PULL_REQUEST_TEMPLATE.md` (Change, Architecture fit & surface, Checks, Not run, What a user notices) with `Fixes #N` or `Refs #N`, in a file passed as `gh pr create --body-file`; the agent hooks refuse an inline `--body`, `--fill` or a body that misses a section.
- Add no dependency without the owner's yes: no crate in any `Cargo.toml` (dev and build included), C++ library, CMake package, image package or vendored upstream. Ask with the name, the reason and the way without it.
- CI minutes are limited. Gate locally; never push to see CI run. The `qualification` job runs on manual dispatch only, when the owner asks.
- Update affected API or operating documentation in the same change. Report what changed, the checks run, and any remaining risk.
- Write docs in plain English for people and models alike: short sentences, common words, one fact per sentence, sentence-case headings. No filler, no marketing words, no bold-lead bullets. State each fact once, in the document that owns it, and link to it from elsewhere. Keep every rule, limit, status code, ABI or wire fact and requirement ID; cut what repeats the code or another section.
- Stay inside this repository. A path outside it needs the owner's line in `.agent-allowed-paths` or `.agent-allowed-paths.local`; ask for it.
- Hooks enforce part of these rules (`scripts/agent-hooks/README.md`). A blocked call means: follow the message; never work around it. A blocked shell command runs none of its parts: check what it was meant to change before you report or commit. Write absolute paths in shell commands; the path rule reads every path-like word. Once per checkout: `./scripts/agent-hooks/install.sh` (links vendor configs and sets `core.hooksPath`); Codex needs its hooks trusted in `/hooks`; do not use Antigravity's allow-all mode here. The Claude Code hooks are tested; the other agents' are written from their docs and untested.

## Architecture

- `crates/hypha_node` alone depends on a transport backend: `hypha_shm` on Linux and macOS (module `backend`; `hypha_iceoryx2` is unused until #654 step 2 removes it). No Rust crate depends on `hypha_ffi`; `scripts/check-deps.sh` checks the rules. It holds the node runtime as safe Rust functions; `crates/hypha_ffi` holds only the C wrappers over them. Nodes, apps, tools, examples, and the C++ SDK must use framework APIs.
- Shared runtime logic belongs below the C ABI in Rust. A backend header under `include/hypha/backend/` exists where it adds ownership or conversion, and a public C++ header may call a C function whose arguments it already holds; C++ stays a thin facade. Keep the dynamic `libhypha_ffi` as the deliverable.
- C++ SDK ergonomics and performance take priority. Keep existing Rust bindings correct when the ABI changes, but new capabilities need no matching Rust facade in the same change.
- Replace old mechanisms rather than add compatibility paths. An ABI change updates the header, `abi.revision`, affected SDKs, and tests together.
- One process uses one SDK: never load the C++ SDK's `libhypha_ffi` and link the Rust SDK in the same process. Each copy would hold its own simulated clock, log engine and signal handler.
- Fail explicitly on invalid or stale data. Do not invent values or silently discard a fallible result. Rust code under `crates/` forbids unsafe: `unsafe` only in `hypha_ffi` (the C boundary), `hypha_sys` (OS calls), the test-only module `hypha_testkit/src/env.rs` and the C boundary module `hypha_testing_mcap/src/ffi.rs` of the test-only MCAP reader; the hardware CRC-32C intrinsic kernels `hypha_wire/src/crc32c/{aarch64,x86_64}.rs`; and the one function `loan_slice_unwritten` in `hypha_iceoryx2/src/endpoint.rs`, which loans a slot without the zero fill for the encode path; the Rust SDK `hypha_sdk` calls the safe functions of `hypha_node` (`hypha_node::safe`) and forbids `unsafe`; shipped paths obey the workspace panic and arithmetic lints.
- A crate with rules of its own keeps them in its `AGENTS.md`: `crates/hypha_ffi`, `crates/hypha-cxx`, `crates/hypha_iceoryx2`, `crates/hypha_node`, `crates/hypha_shm` and `apps`. Claude Code and Codex read that file when they open a file there.

### Single-owner map

Put new code in the one layer that owns its concern; never bolt parallel policy onto a caller or wrapper.

| Concern | Single owning crate / module | Never put in |
|---|---|---|
| Wire frame, codec, CRC | `hypha_wire` | `hypha_shm`, `hypha_iceoryx2`, `hypha_node`, `hypha-cxx` |
| Time, duration, cadence, clocks | `hypha_time` | ad-hoc clock math in `hypha_ffi` / `hypha-cxx` / `apps/` |
| `.msg`/`.srv` parsing, MD5, codegen | `hypha_msgdef`, `hypha_msggen` | runtime crates or `apps/` |
| Frame validation, params, ports, introspection | `hypha_core` | `hypha_ffi`, `hypha-cxx`, `apps/` |
| Cycle history, capture, input supervision, schema cache, timer and trigger schedules | `hypha_cycle` | `hypha_ffi`, `hypha-cxx` |
| Simulated time, replay lockstep, clock driver, replay rules | `hypha_replay` (behind `hypha_node::timeline`) | `hypha_node`, `hypha_cycle`, `hypha_ffi` |
| Logging engine | `hypha_log` | `hypha_ffi`, `apps/` |
| Fieldbus manifest, transfer plan, dataset integrity, route supervision | `hypha_fieldbus` (bound to the node in `hypha_node::fieldbus`) | `hypha_ffi`, `hypha-cxx`, `apps/hypha_gateway` |
| Native shared-memory transport on Linux and macOS: segments, rings, registry, wake-ups, QoS, loans | `hypha_shm` | any other crate or `apps/` |
| iceoryx2 services, QoS, loans (macOS, Windows) | `hypha_iceoryx2` | any other crate or `apps/` |
| Node runtime, WaitSet, safe Rust API | `hypha_node` (`safe`) | `hypha_ffi` (C wrappers only) |
| Rust SDK of the tools | `hypha_sdk` (over `hypha_node::safe`, installs `hypha_replay`) | `hypha_node`, `apps/` |
| C ABI shims & raw-pointer conversion | `hypha_ffi` (thin wrappers, ≤500 lines/file) | policy, state machines, or retry loops |
| C++23 ergonomics | `crates/hypha-cxx` (thin facade, ≤500 code lines/header) | runtime logic or OS threads |
| Robotics helpers (TF, `DiagnosticUpdater`, PointCloud2 iterators) | Hypha-playground `ports/hypha_companions`, on the public SDK (#550) | any crate of this repository |
| CLI tools, loadgen, ROS bridge, OS threads | `apps/*` (Rust via `hypha_sdk` only; the C++ gateway via the C++ SDK) | `crates/*/src/` (no `thread::spawn`) |

## Rust style

- Rust code is written in idiomatic Rust: iterators, combinators, `?`, `let-else` and closures where they read naturally. This overrides any global "embedded C" or lambda-restriction style rules for Rust in this repository.
- House rules, lint configuration and the SCRC mapping: `docs/rust-style.md`.

## Quality checks

- For a bug, reproduce the wrong behavior before changing it. Keep a focused regression test when it can catch the failure again. Test the relevant error path as well as success when behavior changes.
- **Testing pyramid (onion layers, `docs/architecture.md` §7):** each ring tests only what it adds — test logic matrices and state machines once at the lowest pure layer (`hypha_wire`, `hypha_time`, `hypha_core`, `hypha_cycle`), using table-driven tests or `proptest` over copy-pasted scenarios. Keep `hypha_ffi` and `hypha-cxx` tests to boundary contracts (null/invalid args, status mapping, ownership/drop) and thin wiring smoke tests; do not repeat the same permutation matrix across layers. Reuse shared fixtures in `hypha_testkit` and lean on fuzzing, Miri, and sanitizers for malformed-input and memory-safety coverage.
- Every test gives the same result on any host and under any load (#64). Assert what the code computes or counts, never how soon the OS answers: drive time with the simulated `/clock`, count wake-ups, test the computed deadline. Never put elapsed time in an assertion. Fix a flaky timing test by rewriting it to one of these forms, never by widening its window.
- Inspect the final diff for unintended API, dependency, and documentation changes. Do not weaken lint rules to make a change pass.
- Always run tests outside a sandbox environment.

## Where to look

| Task                                          | Read when needed                                              |
| --------------------------------------------- | ------------------------------------------------------------- |
| Layering or C ABI                             | `docs/architecture.md`, `docs/interface-specification.md` |
| A new public API, key, message field or flag  | `docs/features.md` (one question, one answer)             |
| C++ API or message generation                 | `docs/cpp-api.md`, `docs/getting-started.md`              |
| Execution, cycles, timing                     | `docs/execution-model.md`                                   |
| Transport, IPC, schema or a recurring failure | `docs/engineering-traps.md`                                 |
| Tools and integration                         | `docs/tools.md`, `scripts/test-installed-sdk.sh`          |
| Safety and requirements                       | `docs/requirements-specification.md`                        |

## Verification

- Test what changed, not everything. `scripts/affected.py` prints the smallest set of checks for the branch's changes, one command per line with its reason; `--run` runs them and stops at the first failure. Its rules are in its header. A full gate takes 20 to 40 minutes on a loaded machine; a one-line change does not need it.
- `build.sh`, `test.sh` and `check.sh` end with one `RESULT <script>: PASS|FAIL ...` line that names the steps run or the step that failed. Read that line instead of the whole log. A second `build.sh` in the same checkout waits for the first.
- Other loops: `./scripts/format.sh` formats, `./scripts/mutants.sh --diff` checks mutations of the change, `./scripts/repo-health.sh` prints the health dashboard.
- `git add` a new file before `./scripts/format.sh` or `./check.sh`: both read tracked files only, so an untracked file passes them unformatted and fails once committed.
- The owner's own hypha stack may be running on the host (`pgrep -fl "hypha launch"`). `cargo nextest` and ctest put each test in a bus domain of its own; a plain `cargo test` on the host needs `HYPHA_DOMAIN=t_<name>`. Never clear a domain outside `t_`.
- The full gate (`./test.sh --clean` and `./check.sh`) runs only when the owner asks for it: before a release, or after a wide refactor. `develop` may break between gates; fix it forward in the next change. A failure in a wide run that the change does not touch gets its own issue, not a rerun of everything.
- The PR's Checks section names the targeted runs; Not run says "full gate". Reserve "all green" for the full gate.
- Transport tests need writable shared-memory paths (`hypha_shm`): `/dev/shm` on Linux, `/tmp` on macOS. After a capacity change, clear stale segments with `./clean-shm.sh`.
- Verify behavior with a binary or bus traffic when the change affects runtime behavior. A source review alone has missed replay ordering, topic rates, and stalled UI loops here.
