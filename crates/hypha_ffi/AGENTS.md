# hypha_ffi agent rules

This crate holds the C wrappers over `hypha_node::safe` and the `cxx` bridge, and nothing else. The C functions move to the bridge step by step (#939); until the last step, both stay in the library. The root `AGENTS.md` applies as well.

- A wrapper converts raw pointers and status codes and calls one safe function. Policy, state machines and retry loops belong below it.
- A file stays at 500 lines or fewer, but `bridge.rs` (bridge rule 7).
- `include/hypha/hypha_ffi.h` is generated. Change the Rust declaration, then run `./scripts/gen-ffi-header.sh`; `./check.sh` refuses a header that differs from its source.
- A new `extern "C" fn` needs the owner's approval and a `docs/features.md` row.
- An ABI change updates the header, `abi.revision`, the C++ backend headers, the Rust bindings and the tests in one change. `./check.sh` fails when the header's declarations differ from develop and `abi.revision` does not (`scripts/check-abi-revision.py`).
- Beside each changed declaration and wrapper, state the buffer sizes, who owns each pointer, what a null argument does and who destroys what.
- Tests here cover the boundary contract only: null and invalid arguments, status mapping, buffer sizes, ownership and drop. The logic is tested once in the crate that owns it; node runtime behaviour goes to `crates/hypha_node/tests/runtime/` (`docs/architecture.md` §7).
- A change to `src/` reaches every C++ test. Run `ctest --test-dir build -R '^test_hypha'` after `./build.sh --tests`, and use the installed SDK flow (`scripts/test-installed-sdk.sh`) when installed headers change.

## Rules for new and changed functions

Every function that the pull ABI adds or keeps (#649, #666 to #670) follows these rules, and so does any other function an ABI change touches. Older functions that break them stay until a pull ABI step replaces them; do not copy their habits.

1. The caller owns every handle and frees it with that handle's own destroy. Nothing changes owner only on success. No function returns a pointer into another object.
2. Data that lives for one work item is plain data in the item (`{ptr, len}` views) or an id the library checks, never a pointer to a Rust object.
3. A struct the caller fills starts with `uint32_t size`. Bits or fields the library does not know are refused.
4. One string type, `{ptr, len}`. A null pointer with a nonzero length is `InvalidArgument`. "Absent" is a separate flag, not null.
5. One flag shape, a `uint8_t` that is 0 or 1; any other value is refused. One destroy shape: it returns `void` and takes null.
6. `Ok` means every output is filled. A message that was dropped is a status, not `Ok` with a null output.
7. Every status that is not `Ok` records a reason, and every call clears the last reason on entry. One call leaves the reason as it is: `hypha_last_error`, which reads it. One status enum, `HyphaStatus`, for every function.
8. An unknown value in any enum-like field is refused with `InvalidArgument`.

Each pull ABI pull request lists the rules it applies.

## Rules for bridge functions

`src/bridge.rs` is the one `#[cxx::bridge]` module of the crate. It holds declarations only, and each function is an adapter in the module of its topic (`clock.rs`, `log.rs`, ...) or a function of `hypha_node::safe` that needs no adapter. Every function that moves from the C ABI to the bridge, and every new one, follows these rules.

1. A call that cannot fail returns its value. A call that can fail returns the shared struct `Status { code, reason }`, or a shared struct that holds a `Status` and the outputs. Code 0 is `Ok`; the other codes are those of `HyphaStatus`. A refusal that has outputs leaves them at their zero value.
2. No `Result` crosses the bridge, so no call throws. The reason of a refusal travels in its `Status`. A bridged call does not record `hypha_last_error`, and the C++ code of a bridged call does not read it. An adapter over a function of `hypha_node::safe` that records its reason there clears that record on entry and takes the reason from it into the `Status` (`Status::recorded`); the record is a hand-over inside the thread, not an interface.
3. Text and bytes that the application supplies cross as `&[u8]` (C++ `rust::Slice<const uint8_t>`, made by `hypha::bridge::bytes`), never as `&str`: `rust::Str` throws on bytes that are not UTF-8. Rust validates them and answers `InvalidArgument`.
4. A function is `unsafe fn` only where C++ keeps a slice after the call returns. Its declaration states the contract.
5. A feature gate is a `#[cfg(feature = "...")]` on the bridge item, and the C++ caller stays behind the matching `#ifndef HYPHA_VEHICLE` or `#if defined(HYPHA_FEATURE_...)`. `scripts/check-vehicle.sh` shows that the vehicle build has none of the gated functions.
6. An adapter converts values and calls one function of `hypha_node::safe` or `hypha_log`. Policy, state machines and retry loops belong below it. A function whose arguments and result already cross the bridge is declared from `hypha_node::safe` itself.
7. `bridge.rs` stays at 1,000 lines or fewer. `cxx` takes one bridge module, and `cxx-build` reads the file as text, so it cannot be split. It holds declarations and their contracts only. The adapters of a topic stay in its module.
8. The glue and the library must come from one build. `build.rs` hashes the generated header and source into `build_id()`, and the SDK compares it with `HYPHA_BRIDGE_ID` in `hypha/backend/abi.h`. A change to `bridge.rs` changes the hash; nothing else needs to.
9. Tests of an adapter are unit tests beside it, for the rules and the status it returns. A test whose subject is a null pointer, a size or the C calling shape has no subject on the bridge.
10. A handle is a type that the crate defines: `cxx` implements a trait for each `type X;`, so the type cannot be one of `hypha_node`. It is `#[repr(transparent)]` over the `hypha_node` type (`Config` over `HyphaConfig`). While a C call of the node still returns or takes the handle, the C++ SDK casts between the C pointer and the bridge pointer, and both are the same object.
11. A function is a free function. Its name is the C name without `hypha_`, and the handle comes first: `config_value(config, name)`. There are no methods.
12. A call that makes a handle returns a shared struct with a `Status` and a raw pointer made by `Box::into_raw(Box::new(..))`. The pointer is null unless the status is `Ok`. C++ adopts it into a `rust::Box` with `hypha::bridge::adopt`. There is no destroy function: the box drops the object. `cxx` emits `rust::Box<X>` only for a type that a bridge declaration names as `Box<X>`, so a handle type that no function takes or returns in a box has one line `impl Box<X> {}` in the bridge module.
13. Every call that returns text returns the shared struct `Text { status, text }`. A bridged call does not use the two-call buffer protocol of `backend/text_readers.h`.
14. A call that cannot fail, or whose callers only test for success and never show a reason, returns `bool` or its value, not a `Status`. Check each call site before choosing: a reason that a caller shows to the user keeps the `Status`.
15. A handle that owns a node-level object and has a destroy in Rust is a type of this crate over an `Arc` or a `Box` (`Node` over `Arc<HyphaNode>`). Its `Drop` does what the C destroy did, and a creating call returns it as in rule 12. An object that its owner lends is a `#[repr(transparent)]` type over the `hypha_node` type that no call returns in a `Box` (`WaitSet`): C++ borrows it and never adopts it. Until the last C function that takes the node or the `WaitSet` has moved, `node_c_handle` and `WaitSet::c_handle` give that function the C pointer.
16. A call on the hot path of a run (`waitset_next`, `waitset_done`) returns a shared struct of plain values, without `String`, `Vec` or `Box`, so a turn allocates nothing in the bridge. It carries the status code alone. A pointer it hands out, the sample of a `Work`, names an object that the library keeps at one address until the matching `waitset_done`.
