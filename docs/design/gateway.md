# Schema-driven fieldbus gateway (UDP, TRDP, CAN)

Status: proposed. Needs the owner's yes before edits: it adds `apps/hypha_gateway`, four
external crates in `apps/hypha_gateway/Cargo.toml` (`socket2`, `polling`, `roxmltree`,
`socketcan`), one safe helper on `hypha_sdk::RawPublisher`, and one allowlist entry in
`scripts/check-deps.sh`. It adds no C ABI symbol, changes no header, and puts no network
code or OS thread under `crates/`.

## 1. Why

Deployed vehicles and trains exchange binary packets over UDP, TRDP (IEC 61375-2-3), and
CAN/CAN-FD with external ECUs and sensors. User nodes in hypha speak ROS 1 payloads over
local shared memory and must stay free of network sockets and wire-protocol state.

A single relay process in `apps/hypha_gateway` bridges both sides without compile-time
knowledge of either schema and without `.msg` files on disk. External packets are
described by TRDP XML, DBC, or TOML layout files; hypha message schemas are discovered
live from the domain's retained schema store, written by whichever compiled C++ publisher
or subscriber opens the stream.

## 2. Architecture and placement

1. Owning package: a new workspace app `apps/hypha_gateway`, peer to `apps/hypha_ros_bridge`
   and `apps/hypha_tools`.
2. Why a sibling app: `hypha_ros_bridge` is a temporary ROS 1 Noetic migration bridge that
   carries opaque bytes and links `tokio`, `roslibrust`, and `reqwest`. `crates/hypha_node`
   and `libhypha_ffi` forbid network code and OS threads.
3. Logic vs. thin wrapper: schema parsers, the transfer-plan compiler, the packet VM,
   protocol framers, and staleness/assembly state machines live in pure, I/O-free modules
   inside `apps/hypha_gateway`. Socket/CAN I/O and `hypha_sdk` bus endpoints are thin
   adapters around those modules.
4. Reused helpers and crate touches: reuses `hypha_sdk` (`BusNode`, `RawPublisher`,
   `RawSubscriber`, `StreamFollower`, `SchemaIdentityCache`, `WaitSet`, `msgdef`, `codec`,
   `parameters`, `sys::set_scheduling`). Adds one safe helper on `hypha_sdk::RawPublisher`
   (`publish_with`) for direct encoding into an iceoryx2 loan, and adds `hypha_gateway` to
   `hypha_sdk`'s allowlist in `scripts/check-deps.sh`.

```text
apps/hypha_gateway/src/
  schema/      hypha .msg loader, TRDP XML reader, zero-dep DBC parser, TOML layout, .msg synthesizer
  plan/        TransferPlan IR, fail-closed compiler, op coalescer, static/dynamic VM, --check dumper
  codec/       UDP framing & CRCs, TRDP PD header/alignment/TrailerHook, CAN/CAN-FD bit packer & N:1 assembly
  transport/   UDP socket, TRDP multicast/unicast, Linux SocketCAN (#[cfg(target_os = "linux")]), virtual loopback
  runtime/     Hypha WaitSet thread, polling I/O + timer-wheel thread, per-schema_hash plan cache, ~/status
  main.rs      CLI (run, --check, emit-msgs)
```

External crates requested in `apps/hypha_gateway/Cargo.toml` (beside workspace `clap`,
`toml`, `log`):

| Crate | Purpose | Alternative without it |
|---|---|---|
| `socket2` | Multicast interface binding (`IP_MULTICAST_IF`), `SO_REUSEADDR`, TTL | New `unsafe` wrappers in `hypha_sys` |
| `polling` | Cross-platform non-blocking epoll/kqueue readiness | One blocking thread per socket with `SO_RCVTIMEO` |
| `roxmltree` | Zero-alloc, `#![forbid(unsafe_code)]` TRDP XML reader | Custom minimal XML parser |
| `socketcan` | Linux `AF_CAN` CAN 2.0 and CAN-FD sockets (`target_os = "linux"` only) | New `unsafe` `AF_CAN` wrappers in `hypha_sys` |

The DBC parser is written in pure Rust inside `apps/hypha_gateway` with no extra crate so
Intel/Motorola bit numbering and error messages stay under full control. `apps/hypha_gateway`
inherits `#![forbid(unsafe_code)]` and all workspace panic/indexing/arithmetic lints.

## 3. Compiled transfer plan

Decoding packets through a dynamic `HashMap<String, Value>` tree per frame causes heap
churn and jitter at 1 kHz CAN or 100 Hz TRDP rates. The gateway splits schema work into a
cold compile step and a hot execution step.

At startup, or when a new `schema_hash` appears on an egress hypha topic, the compiler
takes `(Hypha .msg AST, External Schema AST, Route Config)` and emits an immutable
`TransferPlan { mode, src_size, dst_size, ops: Vec<Op> }`. Compilation fails closed on any
unknown field, unmapped required field, overlapping external bit range, out-of-range
constant, or unsafe narrowing without an explicit `clamp` or cast rule.

### Static fast path

`hypha_msgdef::size::verified_encoded_size` identifies fixed-size hypha messages. Every
CAN/CAN-FD frame and most TRDP PD and UDP ICD packets are also fixed-size. When both sides
are fixed-size, the compiler resolves every byte and bit offset once and emits straight-line
ops:

- `CopyBytes { src, dst, len }`: coalesces adjacent matching-endian, unscaled primitives.
- `Swap16` / `Swap32` / `Swap64` / `SwapArray { elem, count }`: big-endian to little-endian
  conversion (TRDP/UDP network order to ROS 1 little-endian).
- `ExtractBits { bit_off, bit_len, order, signed, scale, offset, overflow } -> WriteRos`:
  extracts 1..64 bits (Intel or Motorola), sign-extends if signed, applies `raw * scale + offset`,
  and writes a ROS scalar. Classic CAN (<= 8 bytes) loads into one `u64`.
- `ReadRos -> PackBits { ... }`: inverse path with configurable overflow rule (`reject` by
  default, opt-in `clamp`).
- `StampHeaderNow`, `IncSeq32`, `ConvertTimeDate48`, `ConvertTimeDate64`: time and header
  conversion between `std_msgs/Header`, ROS `time`, and TRDP time formats.
- `AntiValent8ToBool` / `BoolToAntiValent8`: IEC 61375-2-3 2-bit antivalent booleans
  (`01` false, `10` true; `00` and `11` fail the frame).
- `CheckConst` / `WriteConst`: fixed magic bytes, protocol constants, or default values.
- `BranchOnField { read, arms }`: dispatches CAN multiplexed signals (`M` / `mN`) or UDP
  in-band discriminators.

Hot-path execution runs `for op in &plan.ops` over `&[u8]` and `&mut [u8]` with zero heap
allocations and zero string lookups. On ingress, `RawPublisher::publish_with(dst_size, |buf| ...)`
writes directly into the iceoryx2 shared-memory loan without an intermediate copy. On
egress, `ReceivedSample::bytes()` reads directly from the received loan into the TX buffer.

### Dynamic general path

When either side holds `string`, ROS `T[]`, or a TRDP variable array (`array-size="0"`),
the same VM tracks `(src_cursor, dst_cursor)` with `LoopCount`, `AlignSrc`, `AlignDst`,
`CopyLenPrefixedBytes`, and `CopyFixedString { len, pad }`. All loops enforce hypha's
existing bounds (`MAX_NESTING_DEPTH`, `MAX_EXPANDED_MESSAGES`, `MAX_UNBOUNDED_ARRAY_ELEMENTS`).
Every slice access uses checked helpers (`get`, `split_at_checked`) so malformed packets
return a typed decode error and never panic.

## 4. Schema resolution and binding tiers

In normal operation the gateway needs no `.msg` files on disk in either direction. In
hypha, both typed publishers (`crates/hypha_iceoryx2/src/transport.rs:255`) and typed
subscribers (`crates/hypha_iceoryx2/src/transport.rs:436`) write the full `(data_type,
md5, definition)` record into the domain's retained schema store and emit a `GraphWatch`
event when they open a stream:

- Egress (hypha -> external): the gateway follows the topic with `StreamFollower` and
  resolves `(data_type, md5, definition)` via `SchemaIdentityCache`. It compiles one
  `TransferPlan` per `schema_hash` and caches it. If a publisher restarts with a new
  `schema_hash`, the gateway recompiles if mapped fields still match, or quarantines that
  stream, logs once, and increments an error counter.
- Ingress (external -> hypha): the gateway watches `GraphWatch` and `BusNode::list_topics`.
  As soon as a C++ typed subscriber opens the target topic, its stream `(topic, schema_hash)`
  and retained schema record exist on the bus. The gateway resolves `(data_type, md5,
  definition)` via `SchemaIdentityCache`, compiles the ingress `TransferPlan`, and opens a
  `RawPublisher` (undeclared QoS, adopting the subscriber's policy) with that exact
  identity. If a subscriber is replaced by a new `schema_hash`, the gateway compiles the
  new plan and retires the old publisher once its external subscriber count drops to zero.
- Standalone ingress without a C++ subscriber (for example, recording raw TRDP/CAN with
  `hypha record` or inspecting with `hypha topic echo`): the route can synthesize a `.msg`
  under Tier 3 (still zero `.msg` files on disk) or optionally read from `msg_paths`.
  `msg_paths` is otherwise only needed for offline `--check` against `.msg` files before
  any C++ node runs.

Three progressive binding tiers reduce config boilerplate:

1. Tier 1 (auto-bind by name): matches fields by dotted path (`a.b.c`) between the external
   schema and the discovered `.msg`. On ingress, fills `header.stamp`, `header.seq`, and
   `header.frame_id` automatically if present. On egress, ignores `header` unless mapped.
   Any other unmapped field fails compilation unless marked `ignore` or given a `default`.
2. Tier 2 (explicit mapping): TOML table mapping external signals or fields to hypha field
   paths, with optional `scale`, `offset`, `bit`, `clamp`, `const`, and N:1 / 1:N fan-in
   and fan-out rules.
3. Tier 3 (runtime `.msg` synthesis): when an ingress route has no C++ subscriber on the
   bus and enables `synthesize = true`, the gateway generates a valid ROS 1 `.msg`
   definition from the TRDP dataset or DBC message and computes its MD5 via `hypha_msgdef`.
   `hypha_gateway emit-msgs --config gw.toml --out-dir DIR` writes those exact `.msg` files
   so C++ nodes can run `hypha_generate_messages` against the identical MD5 if desired.

## 5. Transports and wire rules

### UDP

Supports unicast, multicast (with explicit interface binding), and broadcast sockets. A
socket may bind one packet schema or multiplex many schemas via a fixed-offset
`discriminator` field (`HashMap<u64, RouteId>`). TOML packet schemas declare byte order
(`be` or `le`), `packed` or aligned layout, bitfields, fixed/variable strings and arrays,
optional `magic`, length checks, and checksums (`crc32_ieee`, `crc32c`, `crc16_ccitt`,
`crc16_modbus`, `sum8`, `xor8`) over a configured byte range. A `passthrough` mode forwards
raw bytes (`uint8[]` or opaque ROS 1 payloads) without field transcoding.

### TRDP PD (IEC 61375-2-3)

Pure-Rust PD over UDP (default port 17224, no C `libtrdp` dependency):

- Header: 40 bytes big-endian (`sequenceCounter`, `protocolVersion = 0x0100`, `msgType`
  `Pd`/`Pr`/`Pp`/`Pe`, `comId`, `etbTopoCnt`, `opTrnTopoCnt`, `datasetLength <= 1432`,
  `reserved`, `replyComId`, `replyIpAddress`, `headerFcs`). `headerFcs` is IEEE 802.3
  CRC-32 over bytes `0..36`, encoded little-endian on the wire per IEC 61375-2-3.
- Dataset alignment: big-endian scalars with Table A.3 natural alignment (`BOOL8`/`INT8`/
  `UINT8`/`CHAR8`/`BITSET8`/`ANTIVALENT8` = 1; `INT16`/`UINT16`/`UTF16`/`TIMEDATE48` = 2;
  `INT32`/`UINT32`/`REAL32`/`TIMEDATE32` = 4; `INT64`/`UINT64`/`REAL64`/`TIMEDATE64` = 8),
  nested dataset alignment, trailing 4-byte packet zero-padding, and variable arrays
  (`array-size="0"`) whose count comes from the immediately preceding integer field.
- Schema input: TRDP XML (`<data-set-list>`, `<telegram>`) or inline TOML datasets.
- Cyclic TX supervision: each TX ComId sends at `cycle_ms` with an incrementing
  `sequenceCounter`. If no fresh hypha sample arrives within `source_timeout_ms`, the route
  applies `on_stale = "stop_tx" | "hold_last" | "send_defaults"`. Stopping TX lets the
  remote ECU's TRDP RX timeout fire cleanly.
- RX supervision: checks `headerFcs`, `protocolVersion`, `datasetLength`, optional topo
  counters, sequence jumps/duplicates, and `timeout_ms`. Corrupted or timed-out PD packets
  are counted and never published to hypha, so downstream `hypha_cycle` input supervision
  marks the input stale.
- SDTv2 safety trailer hook: the PD framer exposes an object-safe `TrailerHook` trait
  invoked after dataset serialization and before dataset deserialization. It reads or
  appends trailing safety fields (SMI, UDV, SSC, safety CRC) on the raw dataset bytes
  without coupling safety logic into the dataset `TransferPlan`.

TRDP MD (Message Data request/reply) is out of initial scope and can layer onto the same
dataset compiler later.

### CAN and CAN-FD

Supports classic CAN (0..8 bytes, 11-bit and 29-bit IDs) and CAN-FD (0..64 bytes, discrete
DLC rounding with configurable pad byte, BRS flag).

- DBC parser: handles `BO_`, `SG_`, `SIG_VALTYPE_`, `VAL_`, Intel (`@1`) and Motorola
  (`@0` sawtooth MSB) bit layouts, arbitrary 1..64-bit signed/unsigned values, IEEE-754
  floats, linear scaling, and multiplexed signals (`M` / `mN`).
- Multi-frame aggregation (N:1): maps several CAN IDs into one hypha message. Holds a
  staging buffer and per-frame freshness timestamps; emits on `trigger = "on_id(ID)"`,
  `"on_all_fresh"`, or `"periodic_ms(N)"` only while every contributing frame is within
  `frame_timeout_ms`.
- Fan-out (1:N): maps one hypha message into multiple CAN frames, sent on change or
  cyclically.
- Portability: the DBC parser, bit codec, N:1 assembler, and a virtual loopback CAN backend
  compile and test on both macOS and Linux. Real `SocketCAN` (`AF_CAN`) compiles under
  `#[cfg(target_os = "linux")]`. J1939 and ISO-TP multi-frame transport are out of initial
  scope.

## 6. Runtime, supervision, and diagnostics

The process uses two deterministic domains and no `tokio` runtime:

- Hypha thread: runs `hypha_sdk::WaitSet`, `StreamFollower`, and `SchemaIdentityCache`.
- External I/O thread(s): non-blocking `polling` loop plus a monotonic timer wheel for
  cyclic TX ticks and RX watchdogs. Can apply `SCHED_FIFO` via `hypha_sdk::sys::set_scheduling`.

Between domains, event-driven routes use bounded queues (drop-oldest or count overflow,
never unbounded growth) and cyclic TX routes use a single latest-value slot per ComId or
CAN ID. Bidirectional routes on the same topic ignore frames whose `publisher_id` matches
the gateway's own publisher to prevent loops.

Operational tools built into the binary:

- `hypha_gateway --config gw.toml --check`: validates all schemas and routes, compiles
  every `TransferPlan`, and prints the full offset and bit-range table without opening
  sockets or joining the bus.
- `hypha_gateway emit-msgs --config gw.toml --out-dir DIR`: writes Tier 3 synthesized `.msg`
  files and prints their MD5s.
- Health reporting: publishes per-route counters (`rx_ok`, `rx_crc_err`, `rx_decode_err`,
  `rx_timeout`, `tx_ok`, `tx_stale`, `schema_hash`) at 1 Hz on `~/status`.
- Replay compatibility: standard `hypha record` captures bridged ingress and egress traffic
  in MCAP, and `hypha play` drives live HIL traffic back out through the gateway.

## 7. Phased rollout and verification

1. Phase 1 (Core IR + UDP): add `RawPublisher::publish_with` in `hypha_sdk`, add
   `apps/hypha_gateway` skeleton and `scripts/check-deps.sh` entry, build `TransferPlan`
   compiler and VM, TOML packet schema, `.msg` resolver + Tier 3 synthesizer, `--check`,
   `emit-msgs`, and UDP transport.
2. Phase 2 (TRDP PD): implement 40-byte PD header + little-endian IEEE CRC-32 + Table A.3
   alignment + `ANTIVALENT8` + `TIMEDATE*`, `roxmltree` TRDP XML loader, cyclic TX and RX
   supervision, and `TrailerHook` (SDTv2 seam).
3. Phase 3 (CAN / CAN-FD): implement zero-dep DBC parser, Intel/Motorola bit ops, mux
   branching, N:1 freshness assembler, 1:N fan-out, virtual CAN backend, and Linux
   `SocketCAN` transport.

Verification follows hypha's onion testing pyramid (`docs/architecture.md` §7) and avoids
wall-clock timing assertions (`#64`):

- Pure unit and table-driven tests on `plan/` and `codec/`: golden IEC 61375-2-3 PD bytes
  (including little-endian `headerFcs`, alignment padding, `ANTIVALENT8`), golden DBC
  Intel/Motorola/negative-sign-extend/mux vectors checked against Vector CANdb++ rules,
  synthetic clock tests for cyclic TX staleness and N:1 freshness timeouts.
- Property tests (`proptest`) proving encode/decode round-trip invariants and fail-closed
  error handling on truncated or out-of-range inputs.
- Fuzz targets for the DBC parser, TRDP XML/PD framer, and `TransferPlan` VM.
- Integration tests against a live `hypha_sdk` bus using UDP loopback and the virtual CAN
  backend on macOS/Linux, plus `vcan0` tests on Linux.
