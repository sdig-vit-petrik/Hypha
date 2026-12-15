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

## Parts

| File | Holds |
|---|---|
| [calls and nodes](interface-specification/calls.md) | Return convention; Rules that apply to every call; Process and node; Transforms; Functions of the test endpoints; Headless step cycle |
| [clocks, counters, streams, wire and threading](interface-specification/runtime.md) | Clocks and send times; Counters; Service limits and wildcards; Streams; Wire frame; Logging engine; Threading |
