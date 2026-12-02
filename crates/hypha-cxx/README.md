# hypha-cxx

The C++ SDK: nodes, publishers, subscribers, parameters and timers, over
the C ABI exported by the hypha shared library.

One include gives you the whole API:

```cpp
#include <hypha/hypha.h>
```

The optional robotics companions (`DiagnosticUpdater`, the PointCloud2 helpers) are in
`companions/`: built on the public SDK, with no C ABI of their own, and included one by one
(`#include <hypha/diagnostic_updater.h>`).

Documentation:

- [Getting started](../../docs/getting-started.md)
- [C++ API](../../docs/cpp-api.md) — the task guide; the public headers' comments are the reference
- [Doxygen reference](../../docs/Doxyfile) — generate with `doxygen docs/Doxyfile`
- [Architecture](../../docs/architecture.md) — where this sits in the stack

The [scan_cycle example](../../examples/scan_cycle/README.md)
is a complete node package built against the SDK.
