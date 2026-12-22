# ISA checklist

The fixed clause list of the pre-ISA gap audit (#567): what a reviewer who plays an
independent safety assessor checks in this repository before a real one does. It audits
the item of [safety-manual.md](safety-manual.md) §1 and §2 (`libhypha_ffi` on Linux, its
C interface and the C++ SDK, vehicle build) against IEC 61508-3:2010 for the goal of SIL 1
([safety-plan.md](safety-plan.md) §1).

This audit does not replace an assessment by a human independent assessor. It makes no
claim of certification or compliance, and the claim of hypha stays SIL 0
([safety-manual.md](safety-manual.md) §1). One author wrote the checklist; the clause
numbers and the mapping are the author's, and an assessor checks them.

Readers: the auditor of the audit loop, and the engineer who closes a finding.

## 1. How the audit runs

1. `scripts/isa-evidence.py` writes the evidence snapshot: JSON, deterministic, no model.
   Its checks are named in the Evidence column below. It reuses `scripts/traceability.py`,
   `scripts/check-exported-symbols.sh` and `scripts/check-abi-revision.py`. A check that
   cannot run has the status `missing`, which is not a pass.
2. The auditor reads this checklist, the snapshot and the repository, with read-only
   tools and without the conversation of whoever wrote the code.
3. The auditor writes the finding log of §3. A finding that closes is closed by
   regenerating the snapshot and running the audit again, never by a summary.

## 2. The clauses

| ID | Area | IEC 61508-3 | What is audited | Evidence | Tag |
|---|---|---|---|---|---|
| ISA-01 | Scope and item boundary | 7.1, Annex D | Item, build and platform read the same in the safety manual, safety plan and verification plan | [safety-manual.md](safety-manual.md) §1, §2 | Technical |
| ISA-02 | Safety subset | 7.4.2, Annex D | Every C function is in the subset or marked `not needed`; the non-safety parts are excluded | [safety-manual.md](safety-manual.md) §4; `scripts/check-features.sh` | Technical |
| ISA-03 | Assumptions of use | Annex D | Each failure mode of class U has an assumption of use that covers it | [safety-manual.md](safety-manual.md) §7, §8; [failure-analysis.md](failure-analysis.md) §3 | Technical |
| ISA-04 | Requirements | 7.2 | Every requirement has an ID, a class and a method; no entry without a requirement | `traceability`; [requirements-specification.md](requirements-specification.md) | Technical |
| ISA-05 | Traceability | 7.9, Table A.9 | Each requirement reaches a test or an analysis that exists; no stale link | `traceability`; [traceability.toml](traceability.toml) | Technical |
| ISA-06 | Failure modes and black channel | 7.4.2, 7.4.3 | Every failure mode of class C, R or F has a safety requirement; transport and residual-error limits are stated | `traceability`; [failure-analysis.md](failure-analysis.md); [communication-integrity.md](communication-integrity.md) | Technical |
| ISA-07 | Open items | 6, 7.8 | No open item cites a closed issue; each names an owner issue | `issue-references`; the open-item sections of the safety documents | Technical |
| ISA-08 | Architecture and resource bounds | 7.4.3, Table A.2 | Layering and single-owner rules hold; loops and memory on the data path are bounded | [architecture.md](architecture.md); `scripts/check-deps.sh`; [dependency-assessment.md](dependency-assessment.md) §3 | Technical |
| ISA-09 | Coding standard | 7.4.7, Table A.4 | The Rust and C++ rules are enforced by a tool, not by prose | [rust-style.md](rust-style.md); [cpp-style.md](cpp-style.md); clippy, `scripts/clang-tidy.sh` | Technical |
| ISA-10 | `unsafe` code | 7.4.7, Table A.4 | Every shipped `unsafe` is in a place [rust-style.md](rust-style.md) allows and carries a safety argument | `unsafe` | Technical |
| ISA-11 | Testing | 7.4.8, 7.4.9, Table A.5 | The tests that the traceability names ran and passed on this commit | `qualification` | Technical |
| ISA-12 | Structural coverage | Table B.2 | Coverage of the item's crates is reported; each unrun line carries a reason | `qualification`; `scripts/traceability.py uncovered` | Technical |
| ISA-13 | Dynamic analysis and proof | 7.9, Tables A.5, A.9 | Miri, sanitizers, loom, Kani and fuzzing ran with no finding | `qualification`; [verification-plan.md](verification-plan.md) §2 | Technical |
| ISA-14 | Verification plan | 7.9 | Each technique has a pass criterion, and the report is for the commit under audit | `qualification`; [verification-plan.md](verification-plan.md) §3 | Technical |
| ISA-15 | Support tools | 7.4.4 | Each tool has a class and an argument that its output is verified | [tool-qualification.md](tool-qualification.md) | Technical |
| ISA-16 | Pre-existing software | 7.4.2.12, 7.4.2.13 | The documented crates and versions are those that `cargo tree` gives | `dependencies`; [dependency-assessment.md](dependency-assessment.md) §2 | Technical |
| ISA-17 | Configuration management | 6 | The lock file pins every crate; a release is a tag; the report names commit and image | [safety-plan.md](safety-plan.md) §5; `cargo deny` in `./check.sh` | Technical |
| ISA-18 | C interface and modification | 7.8 | The header, `exported-symbols.txt`, `abi.revision` and the SDKs agree | `abi`; `scripts/check-features.sh` | Technical |
| ISA-19 | Safety manual | Annex D | The manual states claim, scope, subset, assumptions, reaction to faults and how to report a defect | [safety-manual.md](safety-manual.md) §1 to §10 | Technical |
| ISA-20 | Independent verification | 7.9 | A verifier independent of the author reviews the analyses (#855) | [safety-plan.md](safety-plan.md) §3 | Organizational |
| ISA-21 | Functional safety assessment | IEC 61508-1 clause 8, Table 5 | An assessor who is independent of the author and competent signs the assessment (#855) | [safety-plan.md](safety-plan.md) §3 | Organizational |
| ISA-22 | Compiler qualification | 7.4.4 | A qualified compiler is procured for the claim | [tool-qualification.md](tool-qualification.md) | Organizational |
| ISA-23 | Target hardware and kernel | 7.5, IEC 61508-2 | The hardware and the kernel of the target are validated | [safety-manual.md](safety-manual.md) §7 | Organizational |
| ISA-24 | System hazard analysis | 7.7, IEC 61508-1 clause 7 | The integrator's hazard analysis and system safety validation exist | [safety-manual.md](safety-manual.md) §1 | Organizational |

An Organizational clause always gets the severity `OUT_OF_SCOPE_ORG`. The audit never
writes its evidence and never counts it against the repository.

## 3. The finding log

One entry per finding, in this form:

```
ID:        F-<number>
Clause:    ISA-<number>
Severity:  MAJOR | MINOR | OBS | OUT_OF_SCOPE_ORG
Cite:      <file>:<line>, or the collector key and check that is missing
Finding:   one or two sentences
Closing check: <a test, a coverage threshold or a collector assertion>   (MAJOR only)
```

| Severity | Meaning |
|---|---|
| MAJOR | The evidence contradicts the code, or a requirement of the clause has no evidence. It blocks readiness |
| MINOR | A gap or an inconsistency that does not contradict the claim |
| OBS | An observation with no required action |
| OUT_OF_SCOPE_ORG | A clause of the Organizational tag |

Rules:

- Every finding cites an exact `file:line`, or the collector key of a check that is
  `fail` or `missing`. A finding without a citation is discarded.
- Every MAJOR finding names a closing check that a machine runs. A prose edit is not one.
- A `missing` check is a finding at least MINOR for its clause: the evidence was not
  produced.
- The loop stops when no Technical clause has a MAJOR finding. Items that the owner
  deferred with an assumption of use or an open issue are not counted.
