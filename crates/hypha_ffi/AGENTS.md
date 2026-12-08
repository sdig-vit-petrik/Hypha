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
