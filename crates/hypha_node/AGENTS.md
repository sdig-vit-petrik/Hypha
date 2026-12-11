# hypha_node agent rules

The node runtime as safe Rust functions (`hypha_node::safe`), under the C wrappers of `hypha_ffi` and the Rust SDK `hypha_sdk`. The root `AGENTS.md` applies as well.

- Build a `WaitSet` once per run loop.
- A wildcard subscription matches its pattern again only when the registry epoch moved (`docs/engineering-traps.md`); never on a receive whose epoch stood still.
- Before a change to the run loop or replay, read the matching entries of `docs/engineering-traps.md` and `docs/execution-model.md`. Verify runtime behaviour with a binary or bus traffic as well as the tests.
- A behaviour test of the runtime is a module of `tests/runtime.rs`, written through the fixture in `tests/common/` and run with `cargo nextest` (`docs/architecture.md` §7).
