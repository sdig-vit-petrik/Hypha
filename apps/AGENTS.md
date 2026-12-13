# apps agent rules

CLI tools, the load generator, the ROS bridge and the fieldbus gateway. The root `AGENTS.md` applies as well.

- A Rust tool depends on `hypha_sdk` alone and uses its Rust SDK, with message types through `hypha_sdk::msgs`. `scripts/check-deps.sh` allows `hypha_sdk` and `hypha_testkit` and refuses every other workspace crate.
- `hypha_msggen` is the one exception: it generates messages.
- `hypha_gateway` (the Rust crate) may also depend on `hypha_fieldbus`: it holds the route manifest and the translation plans. `scripts/check-deps.sh` names this exception (`APP_EXCEPTIONS`).
- `hypha_gateway` is Rust over `hypha_sdk`: the endpoint manager, the run loop and the UDP, TRDP and CANopen bridges. Every translation rule lives in `crates/hypha_fieldbus`. The crate builds `bus_udp_bridge` and the static library `libhypha_gateway.a`, which installs as `hypha::gateway`.
- An adapter process links `hypha::gateway` and fills the tables of `include/hypha_gateway/plugin.h`, or uses the C++ wrappers `bridge.h`, `trdp_driver.h` and `can_driver.h`. These headers hold no SDK type. An adapter process must not load the C++ SDK: one process uses one SDK. No vendor fieldbus stack enters the repository.
- A change to `plugin.h` changes `src/plugin/` and the C++ wrappers together, and a change that breaks an adapter raises `HYPHA_GATEWAY_PLUGIN_REVISION`. `unsafe` in this crate lives only in `src/plugin.rs` and `src/plugin/`.
- OS threads are allowed here and nowhere under `crates/*/src/`.
- `apps/hypha_tools/tests/example_configs.rs` checks every TOML file under `examples/`. Run it after any change there; `scripts/affected.py` names it.
