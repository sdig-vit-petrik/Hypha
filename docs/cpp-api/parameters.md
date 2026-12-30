# C++ API: Parameters

Part of the [C++ API guide](../cpp-api.md) (sections 9). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 9. Parameters

A node reads one TOML file: the program argument of `runNode`, or the second argument of `Node`.

```toml
rate_hz = 50
weights = [0.5, 1.5, 2.5]
# old_gain = 2.0       a key the node does not read is commented out

[controller]
kp = 1.2

[[sensors]]
topic = "/imu"
```

```cpp
const auto config = hypha::config();
const double rate = config.required<double>("rate_hz", hypha::constraints::positive());
const double gain = config.optional<double>("gain", 1.0);  // 1.0 when the file does not set it
const auto weights = config.required<std::vector<double>>("weights");
const double kp = config.required<double>("controller.kp");
for (const auto sensor : config.list("sensors")) {
    const auto topic = sensor.required<std::string>("topic");
}
```

These calls are enough for most nodes. Three rules hold for all of them:

- Read every parameter in the constructor or in `setup()`. The file is read once, at start. There is no
  parameter server.
- A value that does not fit stops the node at start: a wrong type, a number out of range, `nan` or `inf`.
- A key that nothing read stops the node at start, so a misspelt key cannot leave a default in force
  unseen. Correct the key, delete it or comment it out.

Each refusal returns exit code 78 and names the file or the key:

```text
unread parameter(s) in /etc/hypha/control.toml: max_sped (did you mean `max_speed`?), old_gain; delete or comment out a key the node does not need
```

The rest of this section is reference. `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` reads checked
scalars, and `crates/hypha-cxx/test/test_config_views.cpp` a `[[sensors]]` list.

### Reads and types

- `required<T>(key)` refuses an absent or malformed value. `optional<T>(key)` gives `std::nullopt` only
  for an absent key, and `optional<T>(key, fallback)` the fallback. A value that is set and does not read
  as `T` throws `ParameterError` in every form.
- `T` is `bool`, an integer, `float`, `double` or `std::string`, or an array of these:
  `std::vector<U>`, or `std::array<U, N>` for exactly `N` elements.
- A value keeps its TOML type: `"5"` is no number, `5` no text, `1` no `bool`. A whole number reads as a
  floating-point type. An integer out of the range of `T` throws. `${NAME}` always gives text.
- A number in a file is finite. `nan` or `inf` refuses the file when it is loaded.
- A constraint is the last argument: `positive()`, `nonNegative()`, `negative()`, `nonPositive()`,
  `range(min, max)` or `nonempty()`. It checks the fallback too, and each element of an
  array. `range` is inclusive. Two integer bounds compare an integer exactly
  (`required<uint8_t>("channels", constraints::range(1, 8))`). Relations between fields are the
  application's to check.
- A key in `[section]` is the name `section.key`. `config().required<T>("section.key")` and
  `config("section").required<T>("key")` read the same value. Use it to keep a ROS name such as
  `probability_matrix.free_to_free` unchanged.
- An error of an array names the key and the element: `hypha: parameter 'voxel_weights[2]': expected a
  number, found "x"`, or `hypha: parameter 'extrinsic_t': expected 3 elements, found 4`. An empty array is
  an empty vector.

### Lists of tables

- A TOML array holds scalars or tables (`[[name]]`), never both and never another list. A ROS matrix
  parameter is a flat list.
- `list(name)` throws for a missing or scalar name, and `at(index)` past the end. An entry is read like
  any view: a field by name, a nested table by dotted name (`limits.max`). The key `""` reads a scalar
  element.
- An entry may hold arrays and lists of its own: `sensor.required<std::vector<double>>("weights")`,
  `sensor.list("points")`. Errors and `unreadKeys()` name them by entry: `sensors[1].weights`.
- A list name may not equal a scalar name or be a dotted prefix of one (`InvalidArgument`).
- C ABI: `hypha_config_list_len(config, "sensors[1].weights")`, and `hypha_config_value` for a scalar of
  an entry.

### Keys that are not set, or not read

- A key written after a `[table]` header belongs to that table. When a required key is not set, but the
  file sets the same last name in another table, the message names the nearest one: `hypha: required
  parameter not set: max_queue_size (found in [height_filter])`, or `(found at the top level)`. C ABI:
  `hypha_config_key_hint` (`abi.revision` 24).
- `runNode` checks for unread keys after `setup()` and cycle start. The message names a key that an
  included file sets with that file. It suggests a name that the node asked for and did not find: a near
  spelling in the same table, or the same name in another table. A custom `main()` checks
  `hypha::config().unreadKeys()` itself, which lists the names in sorted order. `node.name` is never unread.
- `config.ignore(key, reason)` is for a key that a run-time choice skips, such as
  `config().ignore("model_params", "no TensorRT in this build")` (#119). It covers a key, a table or a list
  entry, and is logged once at info. A key the file does not set is accepted. An empty key or reason throws
  `ParameterError`. C ABI: `hypha_config_ignore`.

### Names of the framework

- `node`, `ports` and `log` are the framework's: `node.name` (section 2), the port tables, and `[log]`
  (section 11), whose keys the parameter API does not return. The top-level key `include` is no parameter.
  Simulated time is `HYPHA_USE_SIM_TIME` only; a `use_sim_time` key is ordinary.
- A bare string names `[ports.inputs.<name>]` or `[ports.outputs.<name>]`, which hold `topic`
  (section 5.3). An input and an output may share a name. A plain entry `speed = "/odom_speed"` is
  `InvalidArgument`.
- A port table may hold a key of the application's, such as the `priority` of each input of a
  multiplexer. Read it with `config("ports.inputs.<name>")`, so no second table names every input. A cycle
  input accepts such a key only if the application read it before `start()` (constructor or `setup()`;
  `started()` comes after); else `start()` fails as unknown key (section 5.4). Framework keys are never
  application keys: `silence_mss`, or `stagnation_ms` without `setAlive()`, is refused even when read. An
  output's table, or a subscriber's of an `ApplicationNode`, has no check at `start()`: a key never read
  there is an unread key.

### Files

- A process has one parameter file, whatever its `Node`s and `ConfigContext`s. The first one that names a
  file loads it. Each later one names no file, to share it, or the same file. A different file throws
  `hypha::StatusError` naming both (`hypha: node 'beta' creation failed: InvalidState: the process already
  loaded '/etc/a.toml', so '/etc/b.toml' is refused: a process reads one parameter file; name
  '/etc/a.toml' or no file to share it`), and so does a file after a first `Node` that named none (#208). A
  test's client `Node` therefore needs no file of its own.
- Any string value (list elements, `[log]` and `include` too) may hold `${NAME}`, expanded when its file is
  read. An unset or empty variable fails node creation: ``could not load TOML configuration `<file>` at
  `<key>`: environment variable `<NAME>` is unset`` (or `is empty`). `$NAME` stays literal. An empty
  variable does not switch off an optional port: its topic is refused.
- `hypha::ConfigFile file(path)` loads another TOML file with the same loader (`include`, `${NAME}`), apart
  from the node's configuration. `file.view(prefix)` reads it with every `ConfigView` reader. `path()`
  resolves against that file's directory, and `unreadKeys()` lists its unread keys. A missing or non-TOML
  file throws `ConfigError`; the loader logs the reason and line. Views borrow the file. C ABI:
  `hypha_config_create` and the configuration readers.
- `hypha param validate` checks a file and `hypha param dump` prints it (#333). A `hypha::ConfigContext`
  serves `hypha::config()` in a test without a bus.
- Camera calibration in TOML as `sensor_msgs::CameraInfo` (`readCameraInfo`, `writeCameraInfo`) is
  application code over `ConfigFile`: Hypha-playground's `ports/hypha_companions` has it
  (`hypha/camera_info.h`, #550).

### Composing files

`include = ["system.toml"]` at the top level merges files in the listed order; it is not a parameter. A
relative path in `include`, in `path(key)` or in a `[log]` sink resolves against the directory of the
file that wrote it. Tables merge key by key. Each file overrides its own includes, and its includer
overrides it in turn: the nearest file wins. An overriding scalar or list replaces the key at any depth,
with one debug line `hypha: <key> from <file> overrides <included file>`. So a variant of a config
includes it and sets only the keys it changes (`examples/sensor_pipeline/config/processor_slow.toml`). One file may appear in two branches with disjoint keys.

Nodes of one kind share one parameter file, with an environment variable for what differs. `${NAME}` gives
text, so a number that differs comes from a file that the variable names:

```toml
# uav.toml, started with UAV=1, UAV=2, ...
include = ["aircraft${UAV}.toml"]   # aircraft2.toml holds: aircraft = 2
[node]
name = "uav${UAV}"
[ports.outputs.odom]
topic = "/uav${UAV}/odom"
```

`UAV=2 hypha param dump uav.toml` prints what one of them reads.

Node creation fails with `InvalidArgument`, naming file and key, for:

- a file that cannot be read, or an `include` that is not an array of strings;
- a scalar or list key set by two includes of one file, or a key that changes kind between a file and
  its includes;
- an include cycle, a chain deeper than 16, or more than 256 included files in one load (a file included
  twice counts twice).

Reference: `hypha/config.h` and `hypha/config_list.h`, which it includes.

### 9.1 Node state

The step returns the state of its node, and that return is the state:

```cpp
hypha::State step(const hypha::CycleTime&) override {
    if (!gps.usable()) return hypha::waiting("no fix yet");
    if (satellites < 4) return hypha::degraded("only 3 satellites");
    return hypha::ready();
}
```

- `ready()`: the node can do its work now. It takes an optional reason, for a node that is healthy and
  idle: `ready("idle: no job")`.
- `waiting(reason)`: not yet. A start passes through it. A condition that must not last gets a check
  (section 2.7).
- `degraded(reason)`: the node cannot do its work as it should.
- No input and no check changes the state. A step that ignores a stale required input returns `READY`,
  and `hypha doctor` warns about it.
- The reason is copied, so it may be built at run time, and the return allocates nothing. One over 256
  bytes is cut and ends in `...`.
- With several cycles the state is the worst they returned last, `DEGRADED`, then `WAITING`, then
  `READY`, and the reason names the cycle. A cycle that has not stepped is `WAITING`, "not stepped yet".
- A cycle that stops stepping keeps the state it returned last. `NodeState.cycles` has the age of each
  cycle's last step, and `hypha doctor` warns when one is overdue.
- A node without a cycle calls `hypha::setState(hypha::ready())`, from any thread. The state holds until
  the next call, and is `WAITING`, "no state set yet", until the first. A node with a cycle throws
  `std::logic_error`.
- The 1 s report tick logs the state when it changed since the tick before. A state that lasts less
  than that may show neither in the log nor on `~/state`. A new reason alone logs nothing.

`hypha::nodeState()` returns the `hypha_msgs::NodeState` that `runNode` publishes on `~/state`.

A cycle's step times are `cycle.health()` (steps, last and longest step, overruns), in the
process only. `hypha topic delay <input> <output>` gives the time from an input to an output
([tools.md](../tools.md)).

A program with its own `main()` publishes the state itself. `hypha top` ([tools.md](../tools.md))
shows it. The fields are in `crates/hypha_msgs/msg/hypha_msgs/NodeState.msg`, `NodeCycle.msg`,
`RequiredInput.msg` and `NodeCheck.msg`. C ABI: `hypha_step_set_state` in a step,
`hypha_node_set_state` for a node without a cycle; `hypha_node_state` reads the record and returns
`TooLarge` with the needed length.

`hypha::listTopics()` (`hypha/raw_api.h`) lists every stream of the domain with its publishers and
subscribers outside this node; it throws before a Node exists. `hypha node info` and `hypha top`
build the graph of the nodes from the same listing.
