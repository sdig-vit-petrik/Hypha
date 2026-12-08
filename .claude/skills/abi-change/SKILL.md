---
name: abi-change
description: Use before changing the C ABI of hypha: a function, struct, enum or constant in crates/hypha_ffi/src that reaches include/hypha/hypha_ffi.h, or a backend header under crates/hypha-cxx/include/hypha/backend/.
---

# Changing the C ABI

An ABI change is one change: header, revision, SDKs and tests together. `crates/hypha_ffi/AGENTS.md` holds the rules; this is the order.

1. Placement. A new public C symbol needs the owner's approval and a `docs/features.md` row before any edit. Ask first, naming the symbol and the question it answers.
2. Logic goes in the crate that owns it and in `hypha_node::safe`. The wrapper in `crates/hypha_ffi/src/` converts pointers and status codes and calls one safe function.
3. Beside each changed declaration, state buffer sizes, pointer ownership, what null does and who destroys what. Check the declaration against the eight rules for new and changed functions in `crates/hypha_ffi/AGENTS.md`.
4. Regenerate the header: `./scripts/gen-ffi-header.sh`. Never edit `include/hypha/hypha_ffi.h` by hand.
5. Raise the integer in `abi.revision` by one. `crates/hypha_ffi/build.rs` reads it into `hypha_abi_revision()`, the header carries it as `HYPHA_ABI_REVISION`, and `hypha/backend/abi.h` refuses a library whose revision differs.
6. Update the C++ backend header under `crates/hypha-cxx/include/hypha/backend/` and the facade that uses it. Keep the existing Rust bindings correct.
7. If the exported symbols changed on purpose, rewrite `crates/hypha_ffi/exported-symbols.txt` with `./scripts/check-exported-symbols.sh --update`. It reads `nm -D`, so it runs on Linux: use `./scripts/in-image.sh` on macOS.
8. Tests: the boundary contract in `crates/hypha_ffi/tests/` (null and invalid arguments, status mapping, ownership), and the C++ wiring. `python3 -I scripts/affected.py` lists the runs; the C ABI pulls in the whole `test_hypha` suite.
9. When installed headers changed, run the installed SDK flow: `scripts/test-installed-sdk.sh` (part of `./test.sh cpp`).
10. The PR's Change section names every symbol added or removed and the new `abi.revision`.
