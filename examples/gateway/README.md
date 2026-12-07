# Fieldbus gateway example

This directory holds example manifests (`udp.toml`, `trdp.toml`, `canopen.toml`, `custom.toml`)
and a self-contained C++ starter node (`hypha_custom_gateway`) that links `hypha::gateway`.
Schemas come directly from live peers on the bus; no `.msg` files are needed at run time.

`hypha_custom_gateway` combines hypha's built-in `udpBridge()` with a minimal custom
`hypha::gateway::Bridge` (`demo_bus` in `inc/demo_bus_bridge.h`) to show how an application
plugs in a proprietary fieldbus or vendor stack without modifying hypha.

## Build standalone against an installed SDK

```sh
cmake -S examples/gateway -B build -DCMAKE_PREFIX_PATH=/path/to/hypha
cmake --build build
ctest --test-dir build --output-on-failure
```

## Run

```sh
./build/hypha_custom_gateway examples/gateway/custom.toml
```

Full manifest reference and TRDP/CANopen driver wiring: [docs/gateway.md](../../docs/gateway.md).
