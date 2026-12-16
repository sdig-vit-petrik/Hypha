# Rust style

How hypha's Rust code is written. Read it before writing or reviewing Rust in
`crates/` or `apps/`. C++ follows its own rules ([cpp-style.md](cpp-style.md)).

## Sources, in order of precedence

When two sources disagree, the earlier one wins.

1. The hypha rules in `AGENTS.md` (architecture, unsafe policy, fail-explicit).
2. This file.
3. Clippy and rustc as configured: `[workspace.lints]` in `Cargo.toml`, the
   `[lints]` tables of the crates (see Lint tiers), and `clippy.toml`.
4. The [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/).
5. The [Safety-Critical Rust Coding Guidelines](https://coding-guidelines.arewesafetycriticalyet.org/)
   (SCRC). hypha's rules are loosely based on SCRC: we take the guidelines we
   want and do not claim compliance. The table below says which.

Effective Rust and Rust Design Patterns are a reading list, not a rule source.

Code is idiomatic Rust: iterators, combinators, `?`, `let-else` and closures
where they read naturally. Global "embedded C" or lambda-restriction style rules
do not apply to Rust in this repository.

## Lint tiers

Every crate takes the lints of one tier (#692).

| Tier | Crates | Lints |
|---|---|---|
| A | The shipped library and the SDK: every crate of `crates/` except the two below | `[workspace.lints]` in `Cargo.toml` |
| B | `apps/hypha_tools`, `apps/hypha_ros_bridge`, `hypha_testkit`, `hypha_testing_mcap` | Tier A with `missing_docs`, `clippy::indexing_slicing` and `clippy::arithmetic_side_effects` allowed |

The tools carry no safety claim. In them, an index out of range panics instead of
being read as zero. A crate of tier A takes `[lints] workspace = true`. A crate that
needs an exception, and every crate of tier B, keeps a table of its own equal to its
tier's. The exceptions are `unsafe_code` in `hypha_ffi`, `hypha_sys`, `hypha_wire`,
`hypha_testkit`, `hypha_testing_mcap` and `hypha_gateway`, and `multiple_unsafe_ops_per_block` in the
SIMD kernels of `hypha_wire`. A crate may also deny a lint its tier does not set, as
`hypha_wire` and `hypha_testing_mcap` deny `as_conversions`. `scripts/check-size-and-boundaries.sh`
refuses a table that differs from its tier other than by these exceptions. It also
refuses a new `unwrap_or(0)`, `unwrap_or(false)`, `unwrap_or("")` or
`unwrap_or_default()` in tier A production code: the count may only fall.

## House rules

These are not visible from the lint configuration alone.

- **Errors are typed enums, not strings.** A fallible function returns
  `Result<T, E>` with an `E` that names each failure as a variant carrying the
  data a caller needs. A `String` or `Box<dyn Error>` error is for a tool's
  `main` at most. A message is formatted where the error is displayed.
- **Locks.** A mutex is taken through `hypha_core::locked`, never with a recovery
  from poisoning written at the call site. `hypha_log` and `hypha_time` lie below
  `hypha_core` and keep one helper each. A shipped build aborts on a panic
  (`panic = "abort"`, NFR-09), so no lock is ever poisoned there. In a debug or test
  build, which unwinds, a poisoned lock fails a `debug_assert!`. `check.sh` refuses
  a recovery anywhere else under `crates/*/src`.
- **No `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!` or
  `unimplemented!` in shipped code.** Clippy denies them. `clippy.toml` allows
  `unwrap_used`, `expect_used` and `panic` in tests (`allow-*-in-tests`); a
  test does not need a typed error.
- **A broken invariant stops the process.** Bad input from outside is an error.
  A state that the code itself guarantees and finds broken calls
  `hypha_sys::fail_stop(reason)`: it writes `hypha: fail-stop: <reason>` to
  standard error and aborts. A default value (`unwrap_or(0)`,
  `unwrap_or_default()`) never stands in for "cannot happen". A default is allowed
  only where it is the documented meaning, such as an absent value in a C struct
  with its flag cleared, and a comment says so (#652).
- **Fallible conversions use `TryFrom` and report the failure.** A length, an
  index or a C enum value from outside is converted with `try_from`; the error
  becomes a status or an error variant, never a silent truncation or a default.
  A saturating conversion is allowed only where saturation is the documented
  meaning, with a comment that says why.
- **No raw arithmetic on integers.** `arithmetic_side_effects` is denied: use
  `checked_*` and report the overflow, or `saturating_*` / `wrapping_*` where
  that is the meaning. `clippy.toml` explains the operator cases.
- **No indexing that can panic.** `indexing_slicing` is denied in shipped
  code: use `get`, `split_at_checked`, `chunks_exact` or an iterator.
  `clippy.toml` allows it in tests (`allow-indexing-slicing-in-tests`).
- **Every lint suppression is `#[expect(lint, reason = "...")]`.** The reason
  states the fact that makes the code correct, not "needed" or "clippy". An
  `expect` goes stale loudly when the lint stops firing. An `allow` stays only
  where the lint fires on some `cfg` or test binary and not others, and then it
  carries a `reason` too. Clippy refuses a suppression without a reason
  (`allow_attributes_without_reason`). `scripts/check-size-and-boundaries.sh` caps
  `#[allow]` in shipped code at three.
- **Every `unsafe` block has a `// SAFETY:` comment** naming the invariant it
  relies on: the clause of the function's `# Safety` section, a null checked
  above, a length checked on a named line. Generic text ("pointer is valid") is
  not a reason. One unsafe operation per block. Every `unsafe fn` and every
  `extern "C"` function that takes a pointer has a `# Safety` section, and it names
  each pointer argument the function reads or writes. Clippy enforces the comment and
  the one operation in every crate that allows `unsafe`. One deviation: the CRC-32C
  kernels of `hypha_wire` run many SIMD intrinsics in one block over one bounds check,
  so that crate enforces the comment only.
- **`unsafe` lives in few places:** only in `hypha_ffi` (the C boundary), `hypha_sys`
  (the operating-system calls), the test-only module `hypha_testkit/src/env.rs`,
  whose `set_env` / `remove_env` wrap the edition-2024 `unsafe` `std::env::set_var` /
  `remove_var` for every test, the C boundary module
  `hypha_testing_mcap/src/ffi.rs` of the test-only MCAP reader, the C boundary of the
  gateway's plugin interface (`apps/hypha_gateway/src/plugin.rs` and `src/plugin/`), and
  the hardware CRC-32C
  kernels `hypha_wire/src/crc32c/{aarch64,x86_64}.rs`. This list is the one other
  documents link to. The lint levels hold it: the workspace forbids `unsafe_code`;
  `hypha_ffi` and `hypha_sys` allow it; `hypha_testkit`, `hypha_testing_mcap`,
  `hypha_gateway` and `hypha_wire` deny it and allow it in the modules above; `hypha_node`, `hypha_replay`,
  `hypha_sdk` and `hypha_tools` forbid it, and
  `hypha_tools` reaches its two OS calls through `hypha_sdk::sys`.
- A line of the item that no test runs carries a `// COVERAGE: <reason>` comment. The
  reason names the fact that keeps tests from the line, such as a failure only a faulty
  peer or the kernel can cause. A test that reaches the line, or removing a line nothing
  can reach, comes first. A mark on a line of its own covers that line and the lines
  below it, up to the first line indented less. A mark at the end of a line covers that
  line and the block it opens. `scripts/traceability.py uncovered`, run by
  `scripts/coverage.sh`, fails on an unrun line without a mark and on a mark over lines
  that all run. Code under `#[cfg(test)]` needs no mark.
- **Public items are documented and reachable.** `missing_docs` and
  `unreachable_pub` are denied: an item is `pub` only if a caller outside the
  crate uses it; otherwise `pub(crate)` or private.
- **Test code obeys the same lints** as shipped code, except for the four panic
  lints allowed in `clippy.toml` (`unwrap_used`, `expect_used`, `panic`,
  `indexing_slicing`). Clippy applies those options inside `#[test]` functions
  and `#[cfg(test)]` items, so an integration-test file (`tests/*.rs`) with
  helpers or submodules carries `#![cfg(test)]`. An integration-test file that
  calls the C ABI may carry one crate-level `#![expect(...)]` naming only the
  unsafe and cast lints that fire in it.

## Lints and rules mapped to SCRC

SCRC version 0.1 ("Safety-Critical Rust Coding Guidelines 0.1 documentation"),
read on 2026-11-15. Ids and titles are SCRC's; the text is not copied here
(CC BY 4.0). On that date the Unsafety, FFI, Exceptions And Errors and
Concurrency chapters held no guidelines, so rules in those areas have no SCRC
id. "planned (RSn)" is a phase 7 card that will turn the rule on; it becomes
`enforced` when that card lands.

| hypha lint or rule | SCRC id and title | status |
| ------------------ | ----------------- | ------ |
| `clippy::arithmetic_side_effects` = deny | gui_dCquvqE1csI3 Ensure that integer operations do not result in arithmetic overflow | enforced |
| `clippy::arithmetic_side_effects` = deny | gui_kMbiWbn8Z6g5 Do not divide by 0 | enforced |
| Division by a nonzero constant or through `checked_div` / `checked_rem` | gui_7y0GAMmtMhch Do not use an integer type as a divisor during integer division | partial: integer division is used; the divisor is a nonzero constant or the division is `checked_*`, so a zero divisor is an error, not a panic |
| `clippy::arithmetic_side_effects` = deny (covers `<<`, `>>`) | gui_RHvQj8BHlz9b Do not shift an expression by a negative number of bits or by greater than or equal to the bitwidth of the operand; gui_LvmzGKdsAgI5 Avoid out-or-range shifts | enforced |
| `clippy::as_conversions` = deny | gui_ADHABsmK9FXz The 'as' operator should not be used with numeric operands | enforced in `hypha_wire` and `hypha_shm`; planned elsewhere (RS4) |
| `clippy::as_underscore`, `clippy::ptr_as_ptr` = deny | gui_HDnAZ7EZ4z6G Avoid as underscore pointer casts | planned (RS4) |
| `clippy::as_conversions`, `clippy::fn_to_numeric_cast_any` = deny | gui_PM8Vpf7lZ51U An integer shall not be converted to a pointer; gui_iv9yCMHRgpE0 An integer shall not be converted to an invalid pointer | partial: `as_conversions` in `hypha_wire` and `hypha_shm`; the rest planned (RS4) |
| Fallible conversions use `TryFrom` (house rule) | gui_ADHABsmK9FXz (as above) | partial: `as` denied in `hypha_wire` and `hypha_shm`, allowed elsewhere until RS4 |
| Typed error enums; newtypes for times (`Time`, `Duration`) | gui_xztNdXA2oFNC Use strong types to differentiate between logically distinct values | partial: applied to public types, not to every internal integer |
| No `union` in the code | gui_0cuTYG8RVYjg Ensure reads of union fields produce valid values for the field's type | enforced by absence; no lint guards it |
| Recursion allowed with a depth limit | gui_ot2Zt3dd6of1 Recursive function are not allowed | not adopted: the message-definition resolver recurses over nested types and is bounded by its depth and size limits |
| `#[unsafe(no_mangle)]`, `unsafe extern` (edition 2024) | gui_ZDLZzjeOwLSU Assure visibility of `unsafe` keyword in unsafe code | enforced |
| No macro expands to an `unsafe` block, except `cxx::bridge` in `crates/hypha_ffi/src/bridge.rs` | gui_FRLaMIMb4t3S Do not hide unsafe blocks within macro expansions | enforced by review; no lint guards it; the one exception is below |
| Small `macro_rules!` only where a function cannot do it | gui_2jjWUoF1teOY A macro should not be used in place of a function | partial: by review |
| Macros are used (std formatting, derives, `clap`) | gui_a1mHfjgKk4Xr Shall not invoke macros; gui_WJlWqgIxmE8P Shall not use Function-like Macros; gui_h0uG1C9ZjryA Shall not use Declarative Macros; gui_66FSqzD55VRZ Procedural macros should not be used; gui_13XWp3mb0g2P Attribute macros shall not be used; gui_uuDOArzyO3Qw Shall not write code that expands macros | not adopted: `format!`, `write!`, derives and `clap` are idiomatic and checked by the compiler |
| The few `macro_rules!` use `$crate`/std paths and local names only | gui_SJMrWDYZ0dN4 Names in a macro definition shall use a fully qualified path; gui_8hs33nyp0ipX Shall ensure complete hygiene of macros | partial: by review |
| `unsafe_code` = forbid, except the modules of "`unsafe` lives in few places" (House rules) | none (Unsafety chapter empty) | enforced |
| `clippy::missing_safety_doc` = deny (`hypha_ffi`, `hypha_node`, `hypha_sdk`, `hypha_tools`) | none (Unsafety chapter empty) | enforced |
| `clippy::undocumented_unsafe_blocks`, `clippy::multiple_unsafe_ops_per_block` = deny | none (Unsafety chapter empty) | enforced; `hypha_wire` enforces the first only (house rules) |
| `clippy::non_send_fields_in_send_ty` = deny | none (Concurrency chapter empty) | enforced |
| `clippy::unwrap_used`, `expect_used`, `panic`, `unreachable`, `todo`, `unimplemented`, `exit` = deny | none (Exceptions And Errors chapter empty) | enforced in shipped code; `unwrap_used`, `expect_used` and `panic` allowed in tests (`clippy.toml`) |
| `clippy::indexing_slicing` = deny | none found | enforced in shipped code; allowed in tests (`clippy.toml`) |
| `clippy::allow_attributes_without_reason` = deny | none found (Compliance: Deviation Process is the nearest topic) | enforced |
| `clippy::allow_attributes` = deny | none found | not adopted: a module shared by several test binaries needs `allow(dead_code)`, which no `expect` can state; shipped code is capped at three `#[allow]` by `scripts/check-size-and-boundaries.sh` |
| Nursery: `use_self`, `derive_partial_eq_without_eq`, `or_fun_call`, `redundant_clone`, `needless_pass_by_ref_mut`, `useless_let_if_seq`, `equatable_if_let`, `trailing_empty_array`, `significant_drop_in_scrutinee`, `significant_drop_tightening` = deny | none found | planned (RS5) |
| `clippy::rc_buffer`, `rc_mutex` = deny | none found | enforced |
| `missing_docs`, `unreachable_pub` = deny | none found | enforced |
| `dead_code` = deny | none found | enforced |
| `clippy::all`, `clippy::pedantic`, `rust_2018_idioms` = warn, and the gate runs `-D warnings` | none found | enforced |
| `needless_pass_by_value`, `module_name_repetitions` = allow | none found | not adopted: pedantic lints whose findings are noise here (owned arguments moved into a builder or thread; crate-prefixed type names) |

## Rules no tool enforces

Review checks these, and nothing else does:

- Errors are typed enums, not strings.
- A conversion from outside uses `TryFrom` in the crates that do not deny `as_conversions` yet (RS4).
- A `SAFETY` comment names a real reason, and a `# Safety` section names each pointer
  argument. Clippy checks only that they exist.
- A lint suppression states the fact that makes the code correct. Clippy checks only
  that `expect` is used where the lint fires.
- No `union`, no macro that expands to an `unsafe` block, and the hygiene of the few
  `macro_rules!`. The one exception is the `cxx::bridge` macro in `crates/hypha_ffi/src/bridge.rs`.
  One reviewed generator and its runtime replace about 120 hand-written `unsafe fn` of the C
  functions, and the code it expands from is declarations only. The numbers of the trial are
  on #936. The file carries the `#![expect]` lines that the expansion needs, each with its
  reason, and no lint is weakened. Every other macro that expands to `unsafe` stays refused.
- Strong types for distinct values beyond the public types.

`check.sh` enforces the lock rule (step `lock-helpers`) and formatting. `test.sh` runs
clippy with `-D warnings`, which enforces the places of `unsafe` (the lint levels above)
and every lint of the table that says enforced.

## Lints we decided against

So nobody re-adds them without a new reason:

- `clippy::redundant_pub_crate`: contradicts `unreachable_pub`, which we keep.
- `clippy::missing_const_for_fn`: churn, and every `const fn` becomes a
  promise to keep.
- `clippy::option_if_let_else`: `map_or_else` with two closures usually reads
  worse than the `if let`.
- `clippy::too_long_first_doc_paragraph`: may be taken later in a docs change.

## Formatting

Every crate is edition 2024 (`[workspace.package]` in `Cargo.toml`).
`rustfmt.toml`: stock rustfmt with `max_width = 100` (the C++ tree's column
limit) and `use_small_heuristics = "Max"`. `cargo fmt --all -- --check` is part
of the gate.
