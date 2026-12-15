# hypha_ros_bridge

`hypha_ros_bridge` is a temporary ROS 1 Noetic migration bridge. It connects
ROS 1 topics to same-name hypha topics in one process, without configuration.

The bridge carries every message body as opaque bytes. It never decodes a
field and has no compiled-in message types, so any ROS 1 message type works,
including types private to the migration that were never known to this
repository. For a hypha to ROS 1 route, the bridge resolves the compact frame
schema hash against the publisher's retained schema record. It takes the type,
md5 and definition that ROS needs in its connection header from that record.
The ROS publisher for `/tf_static` is also created with ROS 1 latching, so RViz can join after playback starts. The bridge never
parses message fields as a schema.

A ROS 1 message carries no send time on the wire. The bridge therefore
publishes each ROS 1 sample on hypha as a new frame, and hypha stamps its
transport send time then. The transport age of a bridged sample starts at
the bridge, not at the ROS 1 publisher. A hypha node that must judge the age
at the source reads the stamp in the message header.

The bridge discovers both graphs continuously. It creates
a ROS 1 to hypha data pipe only for `ROS publisher + hypha subscriber`. For
hypha publishers, it advertises the matching ROS 1 topic after it resolves
the first complete retained schema, so ROS tools such as RViz can discover the
topic before they subscribe. It sends data only for `hypha publisher + ROS
subscriber` and removes the ROS advertisement when the hypha publisher
disappears.

A hypha topic name may carry several streams (two versions of a message during a migration),
while a ROS 1 topic carries one type: the bridge follows every stream and
bridges the first one that delivers a sample on a name. It drops the samples of the others
and says so once for each stream, naming both types: `<topic> carries more than one stream
and a ROS 1 topic carries one type: bridging <type> (<md5>), the first; not bridging <type>
(<md5>)`. The choice on the hypha side ends when no publisher of the bridged stream is left, and the
next stream to deliver is the new first. A ROS 1 topic keeps its type under its subscribers,
so the type first advertised to ROS stays while the topic is advertised: a sample of another
version is dropped and a WARNING says once, naming both types, that it is not bridged. A
name counts as published or subscribed when any of its streams is. This was tested on a bus
without a ROS master: the choice, the once-only report and the take-over; the ROS side of
it (the first type staying advertised, the ROS 1 to hypha route of a topic with several versions) was read,
not run.

Automatic ROS 1 to hypha routes carry the ROS publisher's real type, md5 and
expanded definition. A typed hypha subscriber accepts a frame only when its
schema hash matches the md5 of its generated type, so the bridge does not use
a placeholder. Before it routes a topic, the bridge asks the master for the
URI of each publisher node (`lookupNode`), asks each publisher for its TCPROS
endpoint (`requestTopic`), and reads the publisher's connection header on a
short connection of its own. It routes the topic only when every publisher
reports the same valid identity and that type agrees with the master. Else it
logs one error for each failure and tries again on the next graph poll.

The bridge looks up the publisher URIs again on every graph poll, every
500 ms. A new URI means that a publisher restarted, possibly with a changed
message definition. The bridge then drops samples on that topic until it has
read the identity again, and replaces its hypha publisher when the identity
changed. The ROS 1 client library does not report the connection that a
sample came from. Thus samples that arrive after a restart, but before the
next poll finds the new URI, keep the old identity.

Every topic that the bridge publishes on the hypha bus retains its schema
record, so readers in other processes, such as `hypha topic echo` and
`hypha record`, can resolve the definition of a bridged topic.

Start it with:

```sh
cargo run -p hypha_ros_bridge -- --master-uri http://localhost:11311
```

## Exit codes

The bridge exits with the classes of every node ([running.md](../../docs/tools/running.md)): 0 after a
clean stop or `--help`, 2 for a malformed command line, 78 for an empty `--master-uri` or
`--node-name` (a supervisor does not restart it), and 70 for any failure of a run: no ROS master, a lost
worker, a bus error. A backward `/clock` ends the run with 70, because the bridge cannot rebuild its ROS
node, its runtime and its threads in place; a supervisor restarts it. The bridge has no parameter file,
so there is no unread-key check.

## Manual ROS 1 end-to-end test

This test needs ROS 1 Noetic and is not part of CI.

1. Start `roscore` in one shell, or use the running master at
   `http://localhost:11311`.
2. Start the bridge.
3. Start an hypha subscriber on a topic that the bag publishes, for example
   with `hypha topic echo /legacy/text`.
4. Confirm that the bridge discovers the matching ROS publisher and forwards
   the body to hypha.
5. Publish a value from ROS 1:

   ```sh
   rostopic pub -1 /legacy/text std_msgs/String '{data: hello}'
   ```

6. Publish the same body from an hypha node while `rostopic echo` is active.
7. Observe the ROS 1 topic with `rostopic echo /legacy/text`.
8. Send `SIGTERM` and confirm that the bridge exits without a worker error.

The test is successful when both directions carry the same message body and
the bridge exits cleanly.
