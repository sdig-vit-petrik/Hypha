# C ABI specification

The contract of the C ABI: the entry points of the shared library `libhypha_ffi`, through which
the C++ SDK reaches the runtime. IEC 61508-3:2010 §7.4.4 (detailed design) is a background
reference; hypha claims no compliance with it.

This document holds the conventions every call follows. The contract of each function, type and
constant (null behaviour, buffer sizes, ownership, destruction, ordering, the statuses it
returns) is its comment in the generated header `crates/hypha_ffi/include/hypha/hypha_ffi.h`,
which `scripts/gen-ffi-header.sh` copies from the `///` comment of the Rust wrapper
(`crates/hypha_ffi/src`) or C type (`crates/hypha_node/src`). The run loop, cycles and input
supervision are in [execution-model.md](execution-model.md); the C++ view, parameters and logging
in [cpp-api.md](cpp-api.md).

To list the exports of a built library:

```sh
nm -D --defined-only target/release/libhypha_ffi.so | grep ' T hypha_'
```

## The cxx bridge

The C functions move to a bridge that the `cxx` crate generates, step by step (#939). A function that has moved is declared in `crates/hypha_ffi/src/bridge.rs` and has no C declaration. The C++ SDK calls it as `hypha::bridge::<name>`. The clock, log, configuration, parameter and topic-name checks have moved. Until the last step, the header and the bridge live side by side.

- A call that cannot fail returns its value. A call that can fail returns `hypha::bridge::Status { code, reason }`, or a struct that holds a `Status` and the outputs. Code 0 is `Ok`; the other codes are those of `HyphaStatus`. No call throws and no call touches `hypha_last_error`.
- Text and bytes cross as `rust::Slice<const uint8_t>` (`hypha::bridge::bytes(std::string_view)`), never as `rust::Str`, which throws on bytes that are not UTF-8. Rust refuses bytes that are not UTF-8 with `InvalidArgument`.
- A function is `unsafe fn` only where C++ keeps a slice after the call returns.
- A feature gate is a `#[cfg(feature = ...)]` on the bridge item. The four simulated-time setters exist only in a build with `replay`.
- The generated C++ and the `cxx` runtime compile into the SDK library. The generated header and `bridge_id.h` are installed as `hypha/bridge.rs.h` and `hypha/bridge_id.h`. An installed SDK needs no cargo.
- The glue and the library must come from one build. `build.rs` hashes the generated header and source (FNV-1a, 64 bit) into `build_id()` and into `HYPHA_BRIDGE_ID`. `runNode()` and `testing::Bus` refuse a library whose `build_id()` differs, where they compare `abi.revision`, and the diagnostic names both ids. A library built with another `cxx` version lacks the symbol, and the loader refuses it.
- The shims of the bridge carry the `cxx` version in their names (`cxxbridge1$`). `exported-symbols.txt` lists the C functions only, and `scripts/check-exported-symbols.sh` fails on any other export that is not a bridge shim.

The rules for a bridge function are in `crates/hypha_ffi/AGENTS.md`.

## Parts

| File | Holds |
|---|---|
| [calls and nodes](interface-specification/calls.md) | Return convention; Rules that apply to every call; Process and node; Transforms; Functions of the test endpoints; Headless step cycle |
| [clocks, counters, streams, wire and threading](interface-specification/runtime.md) | Clocks and send times; Counters; Service limits and wildcards; Streams; Wire frame; Logging engine; Threading |
