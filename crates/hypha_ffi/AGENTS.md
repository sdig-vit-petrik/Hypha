# hypha_ffi agent rules

This crate holds the C wrappers over `hypha_node::safe` and nothing else. The root `AGENTS.md` applies as well.

- A wrapper converts raw pointers and status codes and calls one safe function. Policy, state machines and retry loops belong below it.
- A file stays at 500 lines or fewer.
- `include/hypha/hypha_ffi.h` is generated. Change the Rust declaration, then run `./scripts/gen-ffi-header.sh`; `./check.sh` refuses a header that differs from its source.
- A new `extern "C" fn` needs the owner's approval and a `docs/features.md` row.
- An ABI change updates the header, `abi.revision`, the C++ backend headers, the Rust bindings and the tests in one change. `./check.sh` fails when the header's declarations differ from develop and `abi.revision` does not (`scripts/check-abi-revision.py`).
- Beside each changed declaration and wrapper, state the buffer sizes, who owns each pointer, what a null argument does and who destroys what.
- Tests here cover the boundary contract only: null and invalid arguments, status mapping, buffer sizes, ownership and drop. The logic is tested once in the crate that owns it; node runtime behaviour goes to `crates/hypha_node/tests/runtime/` (`docs/architecture.md` §7).
- A change to `src/` reaches every C++ test. Run `ctest --test-dir build -R '^test_hypha'` after `./build.sh --tests`, and use the installed SDK flow (`scripts/test-installed-sdk.sh`) when installed headers change.

## Rules for new and changed functions

Every function that the pull ABI adds or keeps (#649, #666 to #670) follows these rules, and so does any other function an ABI change touches. Older functions that break them stay until a pull ABI step replaces them; do not copy their habits.

1. The caller owns every handle and frees it with that handle's own destroy. A call that consumes a handle consumes it whatever it returns; nothing changes owner only on success. No function returns a pointer into another object. Two calls are the exceptions: `hypha_node_config` and `hypha_node_default_waitset` lend a handle that the node owns and frees.
2. Data that lives for one work item is plain data in the item (`{ptr, len}` views) or an id the library checks, never a pointer to a Rust object.
3. One string type, `{ptr, len}`. A null pointer with a nonzero length is `InvalidArgument`. "Absent" is a separate flag, not null.
4. One flag shape, a `uint8_t` that is 0 or 1; any other value is refused. One destroy shape: it returns `void` and takes null.
5. `Ok` means every output is filled. A message that was dropped is a status, not `Ok` with a null output.
6. Every status that is not `Ok` records a reason, and every call clears the last reason on entry. Three calls leave the reason as it is: `hypha_last_error`, which reads it, and `hypha_log_write` and `hypha_log_enabled`, so a caller may log a failure before it reads the reason. One status enum, `HyphaStatus`, for every function.
7. An unknown value in any enum-like field, and a bit or field the library does not know, is refused with `InvalidArgument`.

Each pull ABI pull request lists the rules it applies.
