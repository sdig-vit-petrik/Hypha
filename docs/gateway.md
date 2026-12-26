# Fieldbus gateway

The fieldbus gateway is a transport-agnostic bridge between binary fieldbuses and hypha topics,
driven by a TOML manifest of routes. A route maps the bytes of one fieldbus dataset to the
fields of one ROS 1 message type. No message type is compiled into a bridge and no `.msg`
files are needed at run time: the schema comes directly from the topic's live stream on the
bus. `bus_udp_bridge` ships ready to run; the CMake
target `hypha::gateway` installs with the SDK so an application can link a proprietary TRDP or
CANopen stack, or add a `Bridge` for any custom fieldbus (MVB, EtherCAT, Modbus, serial),
without changing or rebuilding hypha.

The translation is in the Rust crate `hypha_fieldbus`: the manifest, the schema, the
translation plan, the integrity check and the supervision. The gateway is the Rust crate
`apps/hypha_gateway` over the Rust SDK: the endpoints, the run loop, and the UDP, TRDP and
CANopen bridges. It holds no translation rule. Neither is part of the C ABI or the C++ SDK.

## 1. Running a bridge

```sh
bus_udp_bridge examples/gateway/udp.toml [node name]
```

The gateway joins the bus as `bus_udp_bridge`, or the name given. It opens every route matching
its registered bridges and skips the others, so one manifest may serve separate bridges or one
combined node. Each skipped route is named in the log, because a misspelt `kind` looks the same. It runs one cycle each `1 / rate_hz` on the framework clock and stops on SIGINT
or SIGTERM.

| Exit code | Meaning |
|---|---|
| 0 | Stopped normally. |
| 2 | Wrong arguments. |
| 70 | The run failed, the node could not start, or the bus, the OS or a driver refused a route (the cause `Backend`). A supervisor restarts it. |
| 78 | The manifest, a bridge or a route was refused, for any other reason. A supervisor does not restart it. |

These are the exit classes of every node ([running.md](tools/running.md)). The gateway asks the
SDK for each code (`hypha_sdk::lifecycle`).
A refused manifest ends *configuration loading*, a refused bridge or route ends *setup*, and a
run that ended is *run*. A line `node failed in <phase>: <reason>` on stderr names the cause. A
route that is refused after the run has started (a late binding) is a failed run: 70. A backward
`/clock` ends no process: the gateway builds its node and bridges again from the same manifest,
as `runNode` does.

## 2. Linking proprietary stacks and custom transports

No vendor fieldbus stack enters hypha. Install the SDK and link `hypha::gateway` via
`find_package(hypha CONFIG REQUIRED)`. `hypha::gateway` is the static library
`libhypha_gateway.a` and its plugin headers. The library holds the gateway and the node
runtime.

An adapter process must not load the C++ SDK. One process uses one SDK, and the gateway's
library already holds one. Link `hypha::gateway` alone: not `hypha::sdk`, and not through
`hypha_add_node`. The plugin headers hold no SDK type.

The plugin headers, under `hypha_gateway/`:

| Header | Holds |
|---|---|
| `plugin.h` | The C interface: the tables an adapter fills, the functions a table function calls, and `hypha_gateway_run()`. Its revision is `HYPHA_GATEWAY_PLUGIN_REVISION`, now 1. |
| `bridge.h` | The C++ wrapper: `Bridge`, `Endpoints`, `Route`, `EndpointParams`, `customBridge()`, `udpBridge()`, `runGateway()`. |
| `trdp_driver.h` | `trdp::ITrdpDriver` and `trdpBridge()`. |
| `can_driver.h` | `canopen::ICanOdDriver` and `canBridge()`. |

For TRDP or CANopen, implement `hypha::gateway::trdp::ITrdpDriver` or
`hypha::gateway::canopen::ICanOdDriver` and pass its factory to `trdpBridge(...)` or
`canBridge(...)`. The bridge itself is in the gateway's library.

For any other transport, subclass `hypha::gateway::Bridge` and register it with
`customBridge("<kind>", factory)`. The kind is the `endpoint.kind` of its routes, such as
`"mvb"`. In `add()`, read the route's parameters with `EndpointParams`, open the fieldbus
side, then call `endpoints.add(route)`. Return an error of `finish()` or `endpoints.add()`
as it is: its reason is empty because the gateway already holds it.

```cpp
#include <hypha_gateway/bridge.h>
#include <hypha_gateway/trdp_driver.h>
#include "my_mvb_bridge.h"
#include "my_trdp_driver.h"

int main(int argc, char** argv)
{
    return hypha::gateway::runGateway(argc, argv, "my_gateway", {
        hypha::gateway::udpBridge(),
        hypha::gateway::trdpBridge([] { return createMyTrdpDriver(); }),
        hypha::gateway::customBridge("mvb", [] { return createMyMvbBridge(); }),
    });
}
```

```cmake
find_package(hypha CONFIG REQUIRED)
add_executable(my_gateway src/main.cpp src/my_trdp_driver.cpp src/my_mvb_bridge.cpp)
target_link_libraries(my_gateway PRIVATE hypha::gateway my_vendor_trdp my_vendor_mvb)
```

The gateway calls every function of a bridge or a driver from one thread. The `Endpoints`
and the `Route` a bridge function receives are valid only inside that call. A table of another plugin
revision, or with a null function, is refused at start with exit code 78.

No exception crosses the plugin interface. The C++ wrappers catch one that escapes a bridge,
a driver or a factory (`guarded.h`):

- Thrown by a factory, by `Bridge::add()` or by a driver's open function, it refuses the
  start. The gateway logs "`<function>` threw: `<what()>`" and exits with code 70.
- Thrown during the run, it faults that bridge or driver. The wrapper writes the same text
  to standard error once and calls no function of the object again but its destructor.
- A faulted custom bridge reads as `ERROR` with the text in its health check.
- A faulted TRDP driver refuses each put with the text, and each sink reads as corrupt.
- A faulted CANopen driver refuses each read and write with the text, and the bus reads as
  faulted.

The process keeps running, and the other bridges keep their routes. Only a restart clears a
fault. An adapter in C must not let an exception or a `longjmp` reach the gateway.

An adapter in C, or in any language with a C interface, fills the tables of `plugin.h`
itself and calls `hypha_gateway_run()`.

Updating hypha requires only installing the newer SDK and relinking your gateway binary; you do
not build hypha from source. A change of `HYPHA_GATEWAY_PLUGIN_REVISION` needs the adapter
rebuilt against the new headers.

## 3. Schema of a route

A route compiles against the schema retained by its topic's live stream on the bus once a
typed publisher or subscriber has opened it. No `.msg` files are read from disk. A topic
with streams of two schemas is refused (`InvalidSchema`). If no peer has opened the topic
yet, `runGateway()` keeps the route pending (reporting `gateway/pending` at `Warn`) and
retries between cycles until a peer joins. Setting `msg_type` on a route is optional and
acts as a guard that refuses the route if the live stream carries a different ROS type.

## 4. Manifest keys

An unknown key is refused. Each refusal names the key.

| Key | Meaning |
|---|---|
| `[cycle] rate_hz` | Cycles per second, 1 to 1 000 000 000. Required. |
| `[supervision] silence_ms`, `stagnation_ms` | The limits of every outgoing route that does not set its own. The route keys below say what each one checks. |

Each `[[routes]]` entry:

| Key | Meaning |
|---|---|
| `name` | Unique in the manifest. Required. |
| `direction` | `in` (fieldbus to topic) or `out` (topic to fieldbus). Required. |
| `shm_topic` | The hypha topic, non-empty. Required. |
| `msg_type` | Optional `package/Name` guard. When set, the route is refused if the live stream on `shm_topic` carries another ROS type. |
| `qos_depth` | Queue depth of an outgoing route's subscriber, 1 to 256. 0 or absent is the default, 32. A depth above 256 refuses the route. |
| `endpoint` | `{ kind = "<bridge>", ... }`: `kind` selects the bridge and any scalar keys (`string`, `int`, `float`, `bool`) pass to it. Built-in bridges: `udp` (`ip`, `port`), `trdp` (`com_id`, `ip`, `period_ms`), `canopen` (`node_id` 1 to 127). Required. |
| `endianness` | `be` or `le` for the dataset's scalars. Default `be`; CANopen routes require `le`. |
| `dataset_size` | Dataset bytes, at most 65507. Omit it (and field `offset`s) to byte-pack fields in order, or omit `[[routes.fields]]` altogether to byte-pack every field of a fixed-size `.msg` schema automatically. |
| `min_len` | Incoming routes with `dataset_size` only: accept payloads of at least `min_len` bytes (`>= dataset_size`, at most 65507) and read the first `dataset_size` bytes. Refused on a TRDP and a CANopen route: neither takes more than the dataset. |
| `silence_ms` | Outgoing routes only: the longest gap between two bus messages; a gap of exactly the limit still holds. 1 ms to one hour. Absent: the value of `[supervision]`. An `out` route with no limit in either place is refused: a dead publisher's last dataset would be sent for ever. |
| `alive_field` | The `msg` of a field of an outgoing route that changes with each message. An integer only, in the message and in the dataset. It needs a `stagnation_ms` above 0, in the route or in `[supervision]`. |
| `stagnation_ms` | Outgoing routes with an `alive_field` only: the longest time that field may keep one value; exactly the limit still holds. 1 ms to one hour. Absent: the value of `[supervision]`. |
| `[routes.integrity]` | `kind = "fcs32"`, `crc_offset`, `coverage` (`before_crc`, `after_crc` or `all_except_crc`), `byte_order` (`le` default, or `be`). Requires `dataset_size`. Refused on a CANopen route: only the entries of its fields cross the bus. |

`[[routes.fields]]` is optional. When omitted, the gateway derives the byte-packed dataset
layout from the ROS 1 `.msg` schema in declaration order (fixed-size messages only, including
nested messages, fixed arrays, `time` and `duration`). Such a route has no fields and a
dataset size of 0 in `hypha::gateway::Route`; `Endpoints::datasetSize()` gives its size
once the route is added. Add `[[routes.fields]]` when a fieldbus protocol needs explicit offsets,
bit fields, scaling, a subset of fields, or transport-specific `address` entries:

| Key | Meaning |
|---|---|
| `msg` | The message field: a dotted path, `name[i]` for an element of a fixed array, `.secs` or `.nsecs` of a `time` or `duration`. Not inside a variable array. Required. |
| `type` | The dataset container: `bool`, `u8` to `u64`, `i8` to `i64`, `f32`, `f64`. Required. |
| `offset` | The container's first byte. Required when `dataset_size` is set; forbidden on a packed route. |
| `address` | Optional transport-specific address string (e.g. `"0x2000:01"` for CANopen OD entries, required by the CANopen bridge). |
| `bit`, `bits` | A bit field inside an integer container (`bits = 1` for `bool`): first bit and width. Requires `dataset_size`. Refused on a CANopen route: an Object Dictionary entry is a whole value. |
| `scale` | The dataset holds `value / scale`, rounded. Default 1. Any other scale is computed as a 64-bit float, so an integer above 2^53 loses its last digits. |

A slow route sets its own limit next to the shared one:

```toml
[supervision]
silence_ms = 50

[[routes]]
name = "speed_limit"
direction = "out"
silence_ms = 1500
# ...
```

Fields may not overlap, bit by bit, and may not cover the CRC. Message fields with no
mapping are zero, empty strings or empty arrays on an incoming route.

### 4.1 Message annotations on an auto-packed route

A `.msg` file can describe wire gaps and a checksum for a route without `[[routes.fields]]`.
Both annotations are comment lines (`##@`), so other ROS tools ignore them. They do not change
the message's MD5 or its ROS serialization.

| Annotation | Meaning |
|---|---|
| `##@Padding <type> <name>` | A private field in the dataset, at its place among the fields; it may be the last. It is zero on an outgoing route and has no ROS field. |
| `##@CRC fcs32` | The next field is the checksum. It must be a scalar `uint32`. It holds the CRC-32 of the dataset bytes before it, at least one, written in the route's `endianness`. An outgoing route writes it. An incoming route checks it, and refuses the dataset when it does not match (section 5). Only `fcs32` is known. One per message, in the route's own message type (not a nested one). |

`##@CRC` needs an auto-packed route: a route with `[[routes.fields]]` is refused.

The gateway reads the annotations from the definition that the live stream of the topic retains
(section 3). The definition of the first endpoint on the stream counts. Generated message code,
`hypha topic pub` and `hypha play` keep the annotations. Because the MD5 does not change, a node
built before the annotation was added opens the same stream without it, and the gateway then runs
the route without the padding and the check. Rebuild every node of the topic when you add an
annotation. A checksum in `[routes.integrity]` does not depend on the stream.

Use the annotation when the checksum is part of the message and sits at a fixed place in it.
Use `[routes.integrity]` when the layout has explicit offsets, when the checksum covers bytes
after it (`coverage`), or when you cannot change the `.msg` file. Both give the same CRC-32
value. A route declares its checksum in one of the two places. When it has both, both are
checked, and the checksum of `[routes.integrity]` must lie after the annotated one.

## 5. What a bridge refuses and counts

An incoming dataset is refused, counted and never published when its size is wrong, its
CRC fails, or a value does not fit its message field. It is counted, too, when the bus does not
take the message. A TRDP telegram longer than the dataset
is refused before any byte is read; a telegram with the sequence counter of the previous one
is not published again. A TRDP sink that timed out publishes nothing, so the subscribers'
own input supervision sees the silence.

Incoming UDP routes may share a local address and port only when no datagram length fits
two of them; `add()` refuses the second route otherwise. The bridge does not set
`SO_REUSEADDR`: a port another process holds refuses the route. A datagram goes to the one route
that takes its length. A datagram that no route of the port takes counts as refused on each
of them. A multicast `ip` binds the port on every interface and joins the group on the
kernel's default interface.

A TRDP driver gets each port's dataset as opaque bytes of a fixed size. The plan has
already written every field in the route's byte order, so the driver must not marshal.

An outgoing route sends its newest dataset each cycle, only while its bus input is fresh
under its limits: the verdict of a cycle input (`NeverArrived`, `Stale` once the last
message is older than `silence_ms`, else `Usable`) and no stagnation. Stagnation is judged
apart from the verdict, so a silent input can be stagnant too. The age of a message counts
from the gateway cycle that took it, not from its send time. It is measured on the monotonic
clock, or on simulated time while `/clock` runs, so a step of the wall clock does not change it. A bus message that the plan refuses drops the dataset: the route
sends nothing until the next accepted message. A frame that cannot be read is counted and passed
over. A TRDP
source stops sending while it is not, so the peer's timeout fires. On a CANopen bus fault
the bridge reads and writes nothing and drops each outgoing route's cached dataset; after
recovery it writes again once a new bus message arrives.

## 6. Health, diagnostics and deployment

Every `Bridge` implements `health()`, which returns a `hypha::gateway::HealthCheck` with a
`HealthLevel` (`Ok`, `Warn`, `Error`, `Stale`) and a short status message. The gateway
collects these checks at 1 Hz off the packet path and publishes them on the node's `~/state`
topic. The gateway sets its state itself: `DEGRADED` while a check is at `Error` or `Stale`, with the
name and message of the first one as the reason, else `READY`. `hypha top`, `hypha inspect` and external supervisors read it.
The gateway declares each check on the node the first time it is reported (`hypha_msgs/NodeCheck`,
[cpp-api/nodes.md](cpp-api/nodes.md) §2.7). A check name is 1 to 128 bytes of `[a-z0-9_/]`; the
node refuses any other name and the gateway logs the refusal. A bridge's `Stale` shows as `ERROR`
in `~/state`: there `STALE` is the node's verdict on a check that was not set for 3 s.

| Check name | Meaning |
|---|---|
| `gateway/routes` | Aggregated outgoing route supervision (`Stale` on silent or stagnant, `Warn` while waiting) and route counters. |
| `gateway/cycle` | `Warn` when the cycle timer missed a cycle since the last report. |
| `gateway/pending` | `Warn` while routes wait for a peer on the bus to publish their schema, with their names. |
| `bridge/udp` | `Error` on a socket error in the last cycle; `Warn` on a socket error since the last report. |
| `bridge/trdp` | `Error` on a source `put()` failure; `Stale` on a timed-out sink; `Warn` on corrupt or awaiting data. |
| `bridge/canopen` | `Error` on `BusState::Fault`; `Warn` on an Object Dictionary read or write error in the last cycle. |

### 6.1 Diagnostics topic

The gateway publishes `diagnostic_msgs/DiagnosticArray` on its `~/diagnostics` topic, once a
second. It builds and sends an array only while the topic has a subscriber. The counters are
always kept, so a subscriber that joins later reads the totals since the start.

The array holds one status for each check of the table above, named `<node>: <check>`, and
one status for each open route, named `<node>: route <name>`. A route's `hardware_id` is its
endpoint: the kind and its parameters, such as `udp ip=127.0.0.1 port=5001`.

| Level of a route | Meaning |
|---|---|
| `OK` | Nothing was refused since the last report. |
| `WARN` | The route refused an input since the last report, or an outgoing route waits for its first bus message. The message names the count and the last cause. |
| `STALE` | An outgoing route's bus input is silent or its alive field does not change. |

| Key of a route | Meaning |
|---|---|
| `direction`, `topic` | As the manifest names them. |
| `forwarded`, `received`, `stale`, `refused` | The route's counters. `refused` is the sum of the six below. |
| `refused_size` | Inputs of the wrong size. |
| `refused_crc` | Datasets whose CRC did not match: the one of `[routes.integrity]` or of `##@CRC`. |
| `refused_range` | Inputs with a value its target cannot hold. |
| `refused_malformed` | Inputs that end inside a field or have bytes after the message. |
| `refused_bus` | Bus messages that could not be read, and messages that the bus did not take. |
| `refused_fieldbus` | Refusals the bridge counted on its fieldbus side, such as a UDP datagram of no route's length. |
| `last_refusal`, `last_refusal_age_ms` | The newest refusal in words, and its age. Present after the first refusal. |
| `crc_computed`, `crc_received` | The two CRC values, when the newest refusal is a CRC mismatch. |

### 6.2 Log

The gateway writes to the node's log under the module `gateway`. A route that refused an
input logs one warning per report, so a faulty peer at any rate gives one line a second:

```text
[WARN] [gateway] route `door_status`: refused 20 since the last report (size=0 crc=20 range=0 malformed=0 bus=0 fieldbus=0 in all); last: CRC mismatch: computed 0xa0735b7d, received 0x00000000
```

A skipped route and a report that was not sent are warnings of the same module.

### 6.3 Deployment

For fault and scheduling isolation in production, run one gateway process per fieldbus under
`hypha launch` against the same manifest. Each binary registers only its own bridge and skips
routes of other kinds, so a segfault, bus stall or restart in one vendor stack never disrupts
other buses and each process can run at its own `rate_hz`, CPU affinity and RT priority.

`Bridge::cycle()` runs on the node event loop and must not block. When wrapping a blocking
vendor stack (such as serial I/O or a synchronous fieldbus SDK), run the blocking calls on a
private thread owned by the `Bridge` and exchange latest frames with `cycle()` via a lock-free
or short-locked buffer. Call `Endpoints` only inside the bridge function that received it.

The example manifests and a standalone C++ starter node (`hypha_custom_gateway`) are in
`examples/gateway/`.

## 7. What is left out

- `sdtv2` integrity is refused until its reference vectors and safety requirements exist
  (#633). `kind = "none"` passes a safety trailer through as bytes.
- A topic with no live stream cannot be bridged: no schema is read from `.msg` files on disk,
  no schema is invented from a dataset, and no field is bound by name alone.
- Raw CAN, CAN-FD and DBC files.
- A `direction = "bidirectional"` route: write one `in` and one `out` route.
- A `--check` mode and an `emit-msgs` tool.
