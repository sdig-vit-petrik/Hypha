# apps agent rules

CLI tools, the load generator, the ROS bridge and the fieldbus gateway. The root `AGENTS.md` applies as well.

- A Rust tool depends on `hypha_sdk` alone and uses its Rust SDK, with message types through `hypha_sdk::msgs`. `scripts/check-deps.sh` allows `hypha_sdk` and `hypha_testkit` and refuses every other workspace crate.
- `hypha_msggen` is the one exception: it generates messages.
- `hypha_gateway` (the Rust crate) may also depend on `hypha_fieldbus`: it holds the route manifest and the translation plans. `scripts/check-deps.sh` names this exception (`APP_EXCEPTIONS`).
- `hypha_gateway` moves from C++ to Rust (#847). The shipped gateway is still C++ over the C++ SDK (`hypha::sdk`): its sockets and drivers stay there. The Rust crate in the same directory holds the gateway core over `hypha_sdk`: the manifest file, a route's live schema and plan, the endpoint manager and the endpoint parameter reader. No binary uses it yet. Every translation rule lives in `crates/hypha_fieldbus`. No vendor fieldbus stack enters the repository: `hypha::gateway` installs with the SDK so an external application links it via `find_package(hypha)` and supplies an `ITrdpDriver` or `ICanOdDriver`. Its tests build with ASan and UBSan (`HYPHA_GATEWAY_SANITIZE`).
- OS threads are allowed here and nowhere under `crates/*/src/`.
- `apps/hypha_tools/tests/example_configs.rs` checks every TOML file under `examples/`. Run it after any change there; `scripts/affected.py` names it.
