# hypha-cxx agent rules

The C++23 SDK: a thin facade over the C ABI. The root `AGENTS.md` applies as well.

- A backend header under `include/hypha/backend/` exists where it adds ownership or conversion. A public header may call a C function whose arguments it already holds. `scripts/check-size-and-boundaries.sh` refuses a backend function that only renames a C call. Runtime logic and OS threads stay out of this crate.
- A public header stays at 400 lines or fewer. `./check.sh` refuses default lambda captures (`[&]`, `[=]`) and `decltype(auto)` in the SDK headers.
- `companions/` holds opt-in robotics helpers on the public SDK. They use no C ABI and are never included from `hypha/backend/`, `hypha_ffi.h` or `hypha/hypha.h`.
- Each installed include directory has one owner. Message headers sit at `<package>/<Name>.h`. This crate owns the directory of each standard package it ships (`std_msgs/`, ..., `hypha_msgs/`). An application owns the directories of the packages it declares with `hypha_generate_messages()`. An application adds to a package of the SDK with that call too (`<package>_additions`), and its headers go to its own output directory, never into the SDK's.
- A test of header-only code that starts no node, touches no bus and calls no C function is that code's lowest layer. It begins with `// test-layer: unit`. `scripts/check-size-and-boundaries.sh` counts it outside the top-layer share and refuses a marked file that uses the bus.
- Most tests build into one gtest binary, `build/crates/hypha-cxx/test_hypha`. Run the suites of a change with `--gtest_filter`; `scripts/affected.py` names them.
