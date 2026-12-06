# Fieldbus gateway

Three bridges connect a fieldbus to hypha topics: `bus_udp_bridge`, `bus_trdp_bridge` and
`bus_can_bridge`. Each reads a TOML manifest of routes. A route maps the bytes of one
fieldbus dataset to the fields of one ROS 1 message type. No message type is compiled into a
bridge: the schema comes from the bus or from `.msg` files at run time. The design is in
[design/gateway.md](design/gateway.md).

## 1. Running a bridge

```sh
bus_udp_bridge examples/gateway/udp.toml [node name]
```

The bridge joins the bus as the node `bus_udp_bridge`, or the name given. It opens every
route of its own endpoint kind and skips the others, so one manifest may serve all three
bridges. It runs one cycle each `1 / rate_hz` on the framework clock and stops on SIGINT or
SIGTERM.

| Exit code | Meaning |
|---|---|
| 0 | Stopped normally. |
| 1 | The manifest, a route or the run was refused; the reason is on stderr. |
| 2 | Wrong arguments. |

`bus_udp_bridge` always builds. `bus_trdp_bridge` and `bus_can_bridge` need an adapter: a
CMake target outside this repository that implements the installed header
`hypha_gateway/trdp_driver.h` or `hypha_gateway/can_driver.h` and defines
`createTrdpDriver()` or `createCanOdDriver()`. Name it at configure time:

```sh
cmake -DHYPHA_GATEWAY_TRDP_ADAPTER=my_trdp_adapter -DHYPHA_GATEWAY_CANOPEN_ADAPTER=my_od_adapter ..
```

Without the option, configure skips that bridge and says so.

## 2. Schema of a route

A route compiles against the schema of its topic's live stream when a publisher or subscriber
has opened it. A topic with streams of two schemas is refused (`InvalidSchema`). With no
stream, the bridge reads `<dir>/<package>/msg/<Name>.msg`, then `<dir>/<package>/<Name>.msg`,
for each directory of `msg_paths`. A relative directory is relative to the manifest file.

## 3. Manifest keys

An unknown key is refused. Each refusal names the key.

| Key | Meaning |
|---|---|
| `msg_paths` | Directories of `.msg` files, searched in order. Optional. |
| `[cycle] rate_hz` | Cycles per second, at least 1. Required. |
| `[supervision] silence_ms` | The longest gap between two bus messages of an outgoing route. 0 or absent: not checked. |
| `[supervision] stagnation_ms` | The longest time an outgoing route's `alive_field` may keep one value. 0 or absent: not checked. |

Each `[[routes]]` entry:

| Key | Meaning |
|---|---|
| `name` | Unique in the manifest. Required. |
| `direction` | `in` (fieldbus to topic) or `out` (topic to fieldbus). Required. |
| `shm_topic` | The hypha topic. Required. |
| `msg_type` | `package/Name` of the message. Required. |
| `qos_depth` | Queue depth of an outgoing route's subscriber, at least 1. Default 4. |
| `endpoint` | `{ kind = "udp", ip, port, min_len? }`, `{ kind = "trdp", com_id, ip, period_ms }` or `{ kind = "canopen", node_id }` with `node_id` 1 to 127. Required. |
| `endianness` | `be` or `le` for the dataset's scalars. Default `be`; a CANopen route is `le`. |
| `dataset_size` | Dataset bytes, at most 65507. Required, except on a CANopen route, whose dataset is its fields packed in order. |
| `alive_field` | The `msg` of a field of an outgoing route that changes with each message. An integer field only. |
| `[routes.integrity]` | `kind = "fcs32"`, `crc_offset`, `coverage` (`before_crc`, `after_crc` or `all_except_crc`), `byte_order` (`le` default, or `be`). Not on CANopen. |

`min_len` lets a UDP datagram be longer than `dataset_size`; the bridge reads its first
`dataset_size` bytes. Without it, a datagram of another length is refused.

Each `[[routes.fields]]` entry:

| Key | Meaning |
|---|---|
| `msg` | The message field: a dotted path, `name[i]` for an element of a fixed array, `.secs` or `.nsecs` of a `time` or `duration`. Not inside a variable array. Required. |
| `type` | The dataset container: `bool`, `u8` to `u64`, `i8` to `i64`, `f32`, `f64`. Required. |
| `offset` | The container's first byte. Required, except on CANopen. |
| `od` | The CANopen entry, `"0xIIII:SS"`. CANopen only, required there. |
| `bit`, `bits` | A bit field inside an integer container: first bit and width. |
| `scale` | The dataset holds `value / scale`, rounded. Default 1. |

Fields may not overlap, bit by bit, and may not cover the CRC. Message fields with no
mapping are zero, empty strings or empty arrays on an incoming route.

## 4. What a bridge refuses and counts

An incoming dataset is refused, counted and never published when its size is wrong, its
CRC fails, or a value does not fit its message field. A TRDP telegram longer than the dataset
is refused before any byte is read; a telegram with the sequence counter of the previous one
is not published again. A TRDP sink that timed out publishes nothing, so the subscribers'
own input supervision sees the silence.

An outgoing route sends only while its bus input is fresh under `[supervision]`. A TRDP
source stops sending while it is not, so the peer's timeout fires. On a CANopen bus fault
the bridge reads and writes nothing and drops each outgoing route's cached dataset; after
recovery it writes again once a new bus message arrives.

The examples are in `examples/gateway/`.
