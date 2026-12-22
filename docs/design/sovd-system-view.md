# System data for the medkit clients

Status: approved by the owner on 2026-12-21. Steps 1 and 2, system data and parameters, are built
(#822, #984); step 3, logs, is not. It continues [sovd.md](sovd.md): it replaces the order of its §5
for logs and parameters and the wire rule of its §6. Fold it into
[tools/diagnostics.md](../tools/diagnostics.md) and delete it once the work lands.

## 1. Intent

The ros2_medkit web UI and the medkit extension of Foxglove are the technician's screens. Today they
connect and are mostly empty: an app shows topic names and nothing of its health, its inputs, its
load, its settings or its log.

`hypha_sovd` already receives most of this. Every node sends its state, its required inputs and
its checks once a second; the server keeps the failing checks and drops the rest.

Users: technicians first, then the developers and maintainers who use the same screen.

## 2. Goals

- An app answers: is it healthy, what is it waiting for, what does it read and write, what does it
  cost, how is it set up, what did it log.
- The host answers: how loaded is this computer, how many nodes are in which state.
- Both clients show it. The web UI is "the viewer" below; §8 says where Foxglove differs.
- A node needs no change, and the server needs no configuration file.

Not goals, now:

- Strict SOVD conformance. No client needs it. The docs say "medkit-compatible, based on SOVD".
- Writing a parameter, starting an operation, changing a log level.
- The fault page: snapshots, recordings, history after a clear, fault titles. It is the next design.
- Grouping nodes into areas. hypha records no group today; it is a decision of its own.
- Hosting a viewer, such as the web UI in an iframe on a tram's computer. That is a later topic.
- A web page of our own, or a fork of a client.
- False `NODE_DEAD` under a replay that stalls. It is a bug with its own issue and fix.

It fails even if it works when: a value is shown that the node does not use and nothing says so; or
the server adds load a node can feel.

## 3. Approaches

| Way | Trade-off | |
|---|---|---|
| medkit's shape on `/api/v1`, extended with what hypha knows | Fills the screen that exists. medkit is young and may change its API, so one version is pinned | Picked by the owner, 2026-12-21 |
| Strict SOVD on `/sovd/v1`, medkit as a translation beside it | A standard interface, but a second form of faults, logs, errors and version info with no client | Later, when a client asks |
| A page of our own | Free layout; a second frontend to maintain | Rejected |

The owner also picked the scope: system data, then parameters, then logs, all read-only.

## 4. Wire rules

1. Use a field medkit defines. If it has none, use one of SOVD. If neither has one, use a name with
   the prefix `x-hypha`.
2. Where medkit leaves a choice open, follow SOVD. Load is category `sysInfo`.
3. The fault memory and the system data hold no wire format. Only `api.rs`, and modules split from
   it, know medkit. A later `/sovd/v1` is one more mapping.
4. The pinned versions are ros2_medkit_clients `0245d2c0` (`spec/openapi.yaml`),
   ros2_medkit_web_ui `c3ec5c65` and ros2_medkit_foxglove_extension `00e5372e`. `contract_tests.rs`
   checks that the answers hold the fields that specification requires, with their types; a new kind
   of answer joins it. The viewer also reads two fields that specification does not name,
   and the server sends both: `value` in a data list item, and `x-medkit.access`.
5. Every data item has `x-medkit.access: "read"`. Without it the viewer offers a form to publish.

## 5. Step 1: system data

Built: [tools/diagnostics.md](../tools/diagnostics.md) holds what the server answers. The model of the
system is in `system.rs`, its form for medkit in `data.rs`.

## 6. Step 2: parameters, read-only

Built (#984): [tools/diagnostics.md](../tools/diagnostics.md#parameters) holds what the server
answers. `parameters.rs` reads the file of a process, and `configurations.rs` is its form for medkit.
The owner decided on 2026-12-22 that parameters stay read-only for now.

## 7. Step 3: logs

`GET /apps/{id}/logs` answers the newest entries of the node's log files, oldest first, with
medkit's `severity` and `context` filters.

- The files are the enabled sinks of the `[log]` table of the parameter file of §6, with their
  rotated files. With several sinks, the one with the lowest level is read: it holds the most.
- A line is parsed by the format of `hypha_log` (`render.rs`). A line with no prefix belongs to the
  entry before it. The reader stands beside `render.rs` in `hypha_log`, so one crate owns the format;
  `hypha_node::safe` and `hypha_sdk::log` pass up the reader and the sinks of a table. The module is `context.function`; the node is `context.node`. `trace` is sent as
  `debug` and `warn` as `warning`, medkit's words.
- An answer holds at most 200 entries and reads at most 1 MiB from the end of the files. The viewer
  asks again on a timer, so the bound is on every request. The entry id is stable between requests.
- `GET /logs/configuration` answers the bounds. A `PUT` answers 501.
- A node logs to a file only when its parameter file has a `[log.sink]`. None of the Autoware nodes
  has one, so there the tab stays "not available" until sinks are added.
- A node with no log file answers 404, which the viewer shows as "not available for this entity".
  Capturing the console is not built: the server is not the nodes' parent.
- The host's logs are not merged; they answer 404.

## 8. Foxglove

The extension reads the same routes. It differs from the web UI in these points, read in its code:

- It ignores the inline `value`, so each row is read with a click. That is its own design.
- It reads a type only from `x-medkit.ros2.type`. It offers Publish on a topic with a type that the app
  subscribes; a `PUT` is answered 501 and changes nothing.
- It names the app of a fault with `-` for `_`, so clearing a fault of `ekf_localizer` asks for
  `ekf-localizer`. A node name never holds `-`, so the server reads `-` in an app's id as `_`.
- It shows a fault that passed (`PREPASSED`) as active. No status of medkit's changes that without
  calling it cleared; it goes to the design of the fault page.

## 9. Checks

- Table tests on the pure mappings: state to rows, state to lamp, log line to entry, host figures.
- The contract test of §4.
- By hand at the end of each step: both clients against the Autoware stack of the playground. A
  screenshot goes in the pull request.
- Cost: `hypha top` of the server with 26 nodes, before and after, in the pull request.

## 10. Delivery

One issue per step, under #822. Each pull request stays under the size gate.

Left to the builder: module names, wording of the values, number formats, the fixture's form.

## 11. Open question for the owner

Where do the nodes of a tram log: to files, or to the console that systemd or `hypha launch`
collects? §7 as written reads files. If the answer is the console, step 3 reads the systemd journal
or waits. Steps 1 and 2 do not depend on it.
