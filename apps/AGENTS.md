# apps agent rules

CLI tools, the load generator and the ROS bridge. The root `AGENTS.md` applies as well.

- A Rust tool depends on `hypha_sdk` alone and uses its Rust SDK, with message types through `hypha_sdk::msgs`. `scripts/check-deps.sh` allows `hypha_sdk` and `hypha_testkit` and refuses every other workspace crate.
- A tool's test may take `hypha_node` as a dev-dependency to stand up what the SDK lacks, such as a service server.
- `hypha_msggen` is the one exception: it generates messages.
- OS threads are allowed here and nowhere under `crates/*/src/`.
- `apps/hypha_tools/tests/example_configs.rs` checks every TOML file under `examples/`. Run it after any change there; `scripts/affected.py` names it.
