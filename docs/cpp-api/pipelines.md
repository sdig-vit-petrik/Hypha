# C++ API: Event-driven sensor pipelines

Part of the [C++ API guide](../cpp-api.md) (sections 12). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 12. Patterns for event-driven sensor pipelines

A sensor pipeline is a chain of processes; each stage is a triggered node (section 5.4): an
`Arrivals` input that steps the node, and an `Output` that sends the result (section 5.2).
`examples/large_payload` sends megabyte frames on loans; `examples/sensor_pipeline` runs an IMU and
point clouds through a driver thread that rings a bell.

### 12.1 Every publisher notifies; the reader decides

A sample is sent before its wake. A wake carries no sample and no count, several sends may coalesce, and
the reader drains its queue. Which readers wake: [execution-model.md](../execution-model.md) §7. A latched
topic wakes a late joiner with the retained sample; a join with no retained sample wakes nobody.

### 12.2 Callbacks and thread ownership

The node's thread runs every step: once per trigger sample, per tick of a rate or per ring of a bell.
A send in a step wakes the next process; it never runs downstream code on its own stack. One port
belongs to the step thread: a driver's thread rings the bell and never sends (section 2.5). Destroy
the node after the run returns. A worker thread that feeds a step:
[ros1-migration-guide.md](../ros1-migration-guide/application-node.md#106-threads).

### 12.3 Failure and ordering contract

- One subscription's surviving samples arrive in FIFO order. Order across topics or processes is not
  defined, so correlated data carries its acquisition stamp.
- A failed notification after a sent sample degrades a diagnostic; it is not a failed publish, and a
  retry would duplicate a visible sample. It is logged and counted (`hypha_shm::failed_notifications`, Rust only);
  the sample waits for the topic's next notification.
- An undecodable cycle input sample ([features.md](../features.md)) logs `hypha: cycle '<cycle>' input
  '<port>' (<topic>): a sample did not decode as <type>; dropped (<n> so far)`. A `Latest` keeps its
  earlier value; an `Arrivals` delivers the others.
- A shutdown or an endpoint change is reported before queued data, so a busy topic cannot starve a stop.
  Each subscriber has its own bounded queue: a stalled consumer paces nobody, and a loss the transport
  cannot count is reported as not available.

### 12.4 Shared-memory lifetime

A `View` input's bytes live as long as its `ViewPtr` (section 5.0); an `Arrivals<M>` input decodes
into an owning message. A wake does not synchronize streams: a deskew stage keeps its own bounded IMU history and,
without coverage, sends an explicit rejected output, never an uncorrected scan.

### 12.5 Sizing and validation

Depth one fits only when the newest frame replaces all older work; otherwise size for the measured
jitter and stay bounded, so overload is counted loss. Validate with separate processes:
publish-to-callback latency at p50 and p99 (the target is under 500 µs at p99), burst loss, idle CPU,
shutdown latency, one stalled consumer.
