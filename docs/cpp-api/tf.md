# C++ API: Coordinate frame transforms

Part of the [C++ API guide](../cpp-api.md) (sections 10). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 10. Coordinate frame transforms (TF)

TF is a convention on ordinary topics: `/tf` and `/tf_static` carry `tf2_msgs/TFMessage`. Hypha ships
the message and its policy, and no TF buffer or broadcaster (#550).

- Dynamic transforms go to `/tf` when they change; transforms that share a stamp go in one message.
- Static transforms go to a `latched` `/tf_static`. A late subscriber gets only the last message, so a
  static publisher keeps every static transform it owns, keyed by child frame, and sends the whole set
  each time.
- The stamp is the time the transform describes; a listener interpolates between stamps. A rotation is
  a unit quaternion (`w = 1` for none).
- `tf2_msgs::TFMessage` maps to `hypha::tfQos` (`hypha/qos.h`): a message is at most 16 KiB, about 140
  transforms whose two frame names have 20 bytes each. A topic that a tool or a raw endpoint created
  first with the `default` policy refuses a typed endpoint with `QosMismatch`.
- A cycle reads TF as two `Arrivals<tf2_msgs::TFMessage>` inputs on `/tf` and `/tf_static`, so a
  replay step sees the transforms it saw in the recording ([execution-model.md](../execution-model.md)
  §6.7). A plain node subscribes to both topics.

The buffer, the lookups, the broadcasters, the transform check and the `StepHarness` and `McapReplay`
helpers are application code. Hypha-playground's `ports/hypha_companions` has them (`hypha/tf/*.h`),
with their tests, and twelve ports use them.
