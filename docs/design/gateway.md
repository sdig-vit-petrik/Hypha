# Schema-driven fieldbus gateway (UDP, TRDP, CAN)

Status: implemented by milestone 19 (#629 to #643). The operating reference, with every
manifest key, is [../gateway.md](../gateway.md). This note keeps the design and what is
left out.

## 1. Why

Vehicles and trains exchange binary datasets over UDP, TRDP (IEC 61375-2-3) and CANopen
with external ECUs. User nodes speak ROS 1 payloads over shared memory and stay free of
sockets and wire-protocol state. A bridge relays both sides with no compiled-in message
type: the dataset layout comes from a TOML manifest and the message schema from the bus or
from `.msg` files at run time.

## 2. Architecture and placement

1. `crates/hypha_fieldbus` owns the logic: manifest parsing, schema loading, the transfer
   plan, the integrity check and supervision. It is I/O-free, forbids `unsafe`, and depends
   on `hypha_msgdef`, `hypha_wire` and `toml`. `hypha_wire` owns the IEEE CRC-32
   (`crc32.rs`) beside CRC-32C.
2. `crates/hypha_node/src/fieldbus.rs` binds a plan to the node: it resolves the schema of
   a route's topic from the retained schema store, and reads the framework clock for
   supervision. `hypha_node::safe` re-exports it.
3. `crates/hypha_ffi/src/fieldbus.rs` holds the opaque, transport-agnostic C ABI of #634:
   twelve `hypha_fieldbus_*` functions over two handles, `HyphaFieldbusManifest` and
   `HyphaFieldbusPlan`.
4. `<hypha/fieldbus.h>` is the C++ facade: `Manifest`, `Route`, `Endpoint`, `Plan`.
   `<hypha/raw_publisher.h>` is public (#630) so a bridge publishes the bytes a plan wrote.
5. `apps/hypha_gateway` is a C++ CMake project over the SDK. It holds the `Bridge` interface,
   `EndpointParams`, `runGateway()`, sockets, built-in UDP/TRDP/CANopen bridges, and no
   translation rule.

```text
apps/hypha_gateway/
  include/hypha_gateway/  bridge.h, endpoint_manager.h, udp.h, trdp.h, can.h,
                          trdp_driver.h and can_driver.h (all installed with hypha::gateway)
  src/                    hypha::gateway static library and bus_udp_bridge main
  test/                   gtest under ASan and UBSan, mock drivers and custom bridge
```

No vendor stack is in the repository. `hypha::gateway` installs with the SDK (`find_package(hypha)`):
an end user implements `ITrdpDriver` or `ICanOdDriver` — or subclasses `Bridge` for any custom
transport `endpoint.kind` — links `hypha::gateway` and their vendor stack, and calls
`hypha::gateway::runGateway()`.

## 3. Compiled transfer plan

`Plan::compile(route, schema, silence_ms, stagnation_ms)` runs once per route. It refuses a
schema whose type is not the route's, a mapped path that the schema lacks or that names
no number, and a path inside a variable array.

The plan is a tree of steps over the ROS 1 layout: fixed bytes, a mapped scalar, a string,
a fixed or variable sequence. Execution allocates nothing.

- RX (`execute_rx`): check the dataset size (exact, or at least `min_len`), then the CRC,
  then write one message. Unmapped strings and arrays are written empty, so an incoming
  message always has the same length.
- TX (`execute_tx`): zero the dataset, write each mapped field, seal the CRC, then record
  the arrival and the alive field's value for supervision. A message of another length, a
  trailing byte, or a variable count above the bytes left is refused.

Each field is a container at a byte offset, optionally a bit range, with a scale. A value
that does not fit is refused, never clamped.

## 4. Schema resolution

The node collects the distinct schema hashes of the route's topic from the service list.
One hash resolves through the retained schema store; two are refused; none falls back to the
manifest's `msg_paths`. The loaded definition is checked against its MD5, and its nested
types are loaded breadth first, at most 1024 types.

A topic with no stream and no `.msg` file cannot be bridged. Synthesizing a `.msg` from the
dataset (the old Tier 3) and binding fields by name (Tier 1) are left out.

## 5. Transports

- UDP: non-blocking IPv4 sockets. `BoundPortRegistry` shares one socket per local address
  and port; it is mutex-protected and releases a socket with its last route. A multicast
  address joins the group on every interface. A datagram longer than 64 KiB is refused.
- TRDP PD: through `ITrdpDriver`, not a framer of our own. The bridge gives the driver a
  runtime `DataSet` built from the route's layout (each container once, in offset order, the
  gaps as `UINT8` arrays), and reads back the state, size and sequence counter of each sink.
  The PD header, its FCS and the topology counters stay in the vendor stack.
- CANopen: through `ICanOdDriver`, Object Dictionary entries by index and subindex. A
  route's dataset is its fields packed in manifest order, little-endian. Raw CAN, CAN-FD
  and DBC are left out.
- Integrity: `Integrity::None` or `Integrity::Fcs32` (IEEE CRC-32 over a configured range,
  either byte order) in the Rust core. `sdtv2` is refused until its reference vectors and
  safety requirements exist (#633).

## 6. Runtime and supervision

A bridge is one thread. A WaitSet timer at `rate_hz` runs one cycle: fieldbus input to the
bus, then bus input to the fieldbus. `EndpointManager` holds one plan and one raw endpoint per
route. Routes are added before `run()` or between two `runFor()` slices, and removed with no
handle left open.

An outgoing route keeps the newest bus message and translates it once. It sends only while
its plan's health is `Fresh`: `silence_ms` bounds the gap between messages and
`stagnation_ms` bounds how long the `alive_field` keeps one value, both on the framework
clock, so simulated time drives them in tests. This is the plan-side choice of #636: raw
subscribers get no `hypha_cycle` binding.

Each route counts `received`, `forwarded`, `refused` and `stale`. Publishing them on
`~/status`, a `--check` mode and `emit-msgs` are left out.

## 7. Verification

- `hypha_wire`: IEEE CRC-32 check values and a TRDP header vector computed with zlib.
- `hypha_fieldbus`: golden MD5s, the manifest refusal table, the coverage × byte order ×
  endianness matrix, variable arrays, and `proptest` round trips.
- `hypha_ffi`: the boundary contract of the eleven functions.
- `hypha-cxx`: the facade against a live stream and against `.msg` files.
- `apps/hypha_gateway`: a 127.0.0.1 loopback, mock TRDP and CANopen drivers, and supervision
  on the simulated clock, all under ASan and UBSan.
