# hypha_iceoryx2 agent rules

The only crate that talks to iceoryx2: services, QoS and loans. Only `hypha_node` depends on it. The root `AGENTS.md` applies as well.

- Use the thread-safe service, the shared QoS builders and the bounded service-open retry. Do not open a service another way.
- Before a transport or concurrency change, read the matching entries of `docs/engineering-traps.md`. Check service creation races, loan lifetimes and shared-memory state.
- Transport tests need writable shared-memory paths: `/dev/shm` and `/tmp/iceoryx2` on Linux, `/tmp/iceoryx2` on macOS. After a capacity change, clear stale segments with `./clean-shm.sh`.
- Upstream iceoryx2 findings are collected for the owner, who reports them. Do not file them upstream.
