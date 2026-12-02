# hypha_node agent rules

The node runtime as safe Rust functions (`hypha_node::safe`), under the C wrappers of `hypha_ffi` and the Rust SDK `hypha_sdk`. The root `AGENTS.md` applies as well.

- Build a `WaitSet` once per run loop.
- Wildcard subscriptions resolve once, at creation.
- The runtime spawns no OS thread in `src/`. Threads belong to `apps/`.
- Before a change to the run loop, services or replay, read the matching entries of `docs/engineering-traps.md` and `docs/execution-model.md`. Verify runtime behaviour with a binary or bus traffic as well as the tests.
- A behaviour test of the runtime is a module of `tests/runtime.rs`, written through the fixture in `tests/common/` and run with `cargo nextest` (`docs/architecture.md` §7).
