# Safety plan

How the work on hypha is managed: who does what, which checks run, and how a change keeps the
evidence true (IEC 61508-1 clause 6, IEC 61508-3 clause 6). The work has a goal, SIL 1 on
Linux. The goal is not a claim (§1). Each statement names the script, check or document that enforces it. A
statement with no such check is listed in §7 as an open item.

Readers: an assessor, and anyone who changes how hypha is built, checked or released.

## 1. Scope

| | |
|---|---|
| Item | `libhypha_ffi` on Linux, its C interface and the C++ SDK, as [safety-manual.md](safety-manual.md) §2 defines them |
| Build | The vehicle build (`--no-default-features`), which `scripts/check-vehicle.sh` keeps free of the tools and the replay crate |
| Safety subset of the C interface | [safety-manual.md](safety-manual.md) §4, kept complete by `scripts/check-features.sh`; its review is #855 |
| Claim today | SIL 0: no safety integrity is claimed, and no assessment exists ([safety-manual.md](safety-manual.md) §1) |
| Goal | A claim of SIL 1 to IEC 61508-3 on Linux (owner, 2026-12-12, #855). For EN 50716 there is a map and no goal ([rail-standards.md](rail-standards.md)) |

## 2. Lifecycle

| Step | What happens | Enforced by |
|---|---|---|
| Requirement | Every requirement has an ID, a class and a method in [requirements-specification.md](requirements-specification.md), and an entry in [traceability.toml](traceability.toml) | `scripts/traceability.py render --verify` in `./check.sh` |
| Failure analysis | Each failure mode of class C, R or F maps to a safety requirement ([failure-analysis.md](failure-analysis.md)) | the same check |
| Issue | Every change has a GitHub issue ([release-policy.md](release-policy.md) §7) | `.githooks/commit-msg` refuses a commit without `Refs #N` or `Fixes #N`; the CI job `pr-size` runs it over every commit of a pull request |
| Branch | One branch per issue, cut from `develop`, named `<type>/<issue>-<slug>` | `.githooks/pre-commit` refuses commits on `main`; the agent hooks refuse a push to `main` or `develop` (`scripts/agent-hooks/README.md`) |
| Pull request | A draft first; its body has the sections of `.github/PULL_REQUEST_TEMPLATE.md`, which name the checks run and those not run | the agent hooks refuse a body without the sections; the CI job `pr-size` limits the size of a change |
| Merge | The owner merges a pull request into `develop`. `main` takes merges from `develop` only | the ruleset on `main` and the CI job `source-branch` ([release-policy.md](release-policy.md) §7) |
| Coding standard | Rust follows [rust-style.md](rust-style.md), the C++ SDK [cpp-style.md](cpp-style.md). A deviation carries its reason in the code | clippy with `-D warnings` in `test.sh`; `scripts/clang-tidy.sh`, which `scripts/affected.py` names for a change to shipped C++ and `scripts/qualify.sh` runs for a release |
| Verification | The techniques and pass criteria of [verification-plan.md](verification-plan.md) | `scripts/qualify.sh` and its report |
| Release | The gates of [release-policy.md](release-policy.md) §4: the full gate, the qualification report, the release notes | `scripts/qualify.sh` exit status 0 or 3 ([verification-plan.md](verification-plan.md) §3); its report is attached to the GitHub release |

## 3. Roles and independence

| Role | Who today | What a claim of SIL 1 needs |
|---|---|---|
| Author: requirements, design, code, tests, analyses | The maintainer, alone | — |
| Verifier: reviews each change and the analyses | Nobody but the author | A person other than the author. This is a rule of this project for the verification of IEC 61508-3 7.9 |
| Functional safety assessor | Nobody | An independent person (IEC 61508-1 clause 8, Table 5) |

Table 5 sets the independence of those who carry out the functional safety assessment. It does
not cover the verifier. This reading has not been checked against the text of the 2010
edition.

The coding agents work for the author. Their output is the author's work, reviewed by
the author before it is merged. [tool-qualification.md](tool-qualification.md) §2 gives their
tool class. Nobody else has reviewed the failure analysis
([failure-analysis.md](failure-analysis.md) O-7) or the safety manual. The two
independent roles are open items (§7): a claim of SIL 1 needs them named.

## 4. Modification

A change follows §2. A change to a file of the item also runs an impact check
(IEC 61508-3 7.8):

1. `scripts/affected.py` names the checks the change needs: the tests of each changed
   crate, `cargo check` of the crates that depend on it, `scripts/check-vehicle.sh` for a
   crate of the library, `scripts/loom.sh` for the lock-free parts of `hypha_shm`,
   `scripts/clang-tidy.sh` for shipped C++, and `./check.sh`.
2. The pull request's Checks and Not run sections record what ran and what did not.
3. `./check.sh` refuses a requirement or a failure mode left without its trace.
4. A change of the C interface updates the header, `abi.revision`, the SDKs and the tests
   together; `scripts/check-features.sh` refuses a function missing from
   [features.md](features.md) or from the safety subset.

The impact check names the checks to run, not the requirements a change affects: that
is an open item (§7).

## 5. Configuration management

| What | How | Enforced by |
|---|---|---|
| Baseline | A release is a tag `vX.Y.Z` on `main`, made with its GitHub release in one step ([release-policy.md](release-policy.md) §4) | the ruleset on `main` |
| Version of the evidence | The tag and the C ABI revision of `abi.revision`, which is part of the library file name ([safety-manual.md](safety-manual.md) §9) | the qualification report names the commit and the revision |
| Rust dependencies | `Cargo.lock` pins every crate; builds and checks run with `--locked`. A new dependency needs the owner's yes | `cargo deny --locked check` in `./check.sh` (licenses, advisories, sources) |
| Toolchains | The Rust toolchain of `rust-toolchain.toml`, the nightly of `docker/rust-nightly`, the builder image of `docker/Dockerfile` | the report names the compilers and the image digest |
| Tools | Their classes and the evidence that each is fit for use: [tool-qualification.md](tool-qualification.md) | — |

## 6. Documents

| Document | Owns |
|---|---|
| [requirements-specification.md](requirements-specification.md) | The requirements |
| [failure-analysis.md](failure-analysis.md) | The failure modes, the kernel services, freedom from interference |
| [safety-manual.md](safety-manual.md) | What an integrator needs: claim, scope, subset, assumptions of use |
| [verification-plan.md](verification-plan.md) | The verification techniques and their pass criteria |
| [traceability.md](traceability.md), [traceability.toml](traceability.toml) | Requirement to test |
| [dependency-assessment.md](dependency-assessment.md) | Pre-existing software |
| [tool-qualification.md](tool-qualification.md) | The tools |
| [release-policy.md](release-policy.md) | Versions, branches, releases |
| [isa-checklist.md](isa-checklist.md) | The clauses of the pre-assessment audit, and the format of its findings |
| [rail-standards.md](rail-standards.md) | The map to EN 50159 and EN 50716 |

## 7. Open items

| Item | Issue |
|---|---|
| Name an independent verifier, and review the safety subset, the failure analysis and the safety manual | #855 |
| Name an independent functional safety assessor | #855 |
| The impact check names no requirement a change affects | #855 |
