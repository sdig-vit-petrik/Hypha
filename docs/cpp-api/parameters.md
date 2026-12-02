# C++ API: Parameters

Part of the [C++ API guide](../cpp-api.md) (sections 9). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

## 9. Parameters

A node reads its one parameter file (the program argument of `runNode`, or the second argument of
`Node`) through `hypha::config()`. `examples/scan_cycle/inc/scan_cycle/scan_cycle.h` reads checked
scalars, `examples/sensor_fusion/src/sensors_main.cpp` a `[[sensors]]` list, and
`examples/sensor_pipeline/config/processor_slow.toml` includes another file. The file is read once, at start:
there is no parameter server and no mutation API.

A process has one parameter file, whatever its `Node`s and `ConfigContext`s. The first one that names a
file loads it; each later one names no file (to share it) or the same file (to join it). A different
file throws `std::runtime_error` naming both (`hypha: node 'beta' creation failed: InvalidState: the
process already loaded '/etc/a.toml', so '/etc/b.toml' is refused: a process reads one parameter file;
name '/etc/a.toml' or no file to share it`), and so does a file after a first `Node` that named none
(#208). A test's client `Node` therefore needs no file of its own.

```cpp
const auto settings = hypha::config();                       // config("controller") scopes reads
const double rate = settings.required<double>("rate_hz", hypha::constraints::positive());
const double gain = settings.optional<double>("gain", 1.0);  // the fallback only when absent
for (const auto sensor : settings.list("sensors")) {
    const auto topic = sensor.required<std::string>("topic", hypha::constraints::nonempty());
}
```

- Reads: `required<T>()` refuses an absent or malformed value. `optional<T>()` gives `std::nullopt`
  or the fallback only for an absent key; a present value that does not read as `T` throws
  `ParameterError`. The fallback is validated too. Integers read by width and signedness; out of range
  throws. `constraints::range(min, max)` is inclusive: two integer bounds compare an integer exactly
  (`required<uint8_t>("channels", constraints::range(1, 8))`); a floating-point bound gives a
  floating-point range, which also refuses non-finite values. Relations between fields are the
  application's to check.
- Dotted names: a key in `[section]` is the name `section.key`, so `config().required<T>("section.key")` and `config("section").required<T>("key")` read the same value. Use it to keep a ROS name such as `probability_matrix.free_to_free` unchanged.
- Types: a value keeps its TOML type: `"5"` is no number, `5` no text, `1` no `bool`. A whole number
  reads as a floating-point type. `${NAME}` always gives text.
- One of a list. `constraints::oneOf({4800, 9600, 19200})` accepts the listed values
  (`required<uint32_t>("baud_rate", constraints::oneOf({4800, 9600, 19200}))`, or `oneOf({"fast",
  "slow"})`), numbers compared exactly whatever the width. It refuses with the list: `hypha: parameter
  'baud_rate' must be one of 4800, 9600, 19200`. `optional<T>(key, fallback, oneOf(...))` checks the
  fallback too.
- Lists: an array is a list of scalars or of tables (`[[name]]`), never mixed and never a list of
  lists (a matrix is a flat list, below); an empty array has length zero. `list(name)` throws for a
  missing or scalar name, `at(index)` past the end. A scalar element reads with the key `""`, a table
  element by field, a nested table by dotted name (`limits.max`). Elements read as `bool`, `int64_t`,
  `double` or `std::string`. A list name may not equal a scalar name or be a dotted prefix of one
  (`InvalidArgument`). Errors name the entry: `sensors[2].topic`.
- Lists in a list entry. An entry of a table list may hold arrays or `[[sensors.points]]` tables,
  read through the entry: `for (const auto sensor : cfg.list("sensors")) { auto w =
  sensor.requiredArray<double>("weights"); for (const auto point : sensor.list("points")) ... }`.
  Errors name them (`sensors[1].weights[2]`), and `unreadKeys()` lists them as `sensors[1].weights`. The
  C ABI reads them by entry name: `hypha_config_list_len(config, "sensors[1].weights")`, and
  `hypha_config_value` a scalar of an entry the same way.
- Arrays of scalars: `cfg.requiredArray<T>(key)` returns `std::vector<T>`;
  `cfg.requiredArray<T, N>(key)` returns `std::array<T, N>` and refuses another length.
  `optionalArray<T>` and `optionalArray<T, N>` return a `std::optional`, empty only when the key is
  absent. `T` is any type `required<T>` reads, with the same conversion and range check per element. A
  non-array, an element of the wrong type, an array of tables or a wrong length throws `ParameterError`
  in both forms, naming the key and the element's index (`hypha: parameter 'voxel_weights[2]': expected
  a number, found "x"`; `hypha: parameter 'extrinsic_t': expected 3 elements, found 4`). An empty array
  is an empty vector (a length error for N > 0). Reading an array marks it read.
- One value or a list. `cfg.requiredScalarOrArray<T>(key)` returns a `std::vector<T>` for a key
  given as one value or an array (`topic = "/a"` or `topic = ["/a", "/b"]`), the ROS parameter that
  takes one or many; `optionalScalarOrArray<T>` is empty only when absent. An array reads as
  `requiredArray<T>()`; another type throws `ParameterError` naming the key.
- A matrix: `cfg.requiredMatrix<double>("mixer", rows, cols)` reads the flat row-major list a ROS
  matrix parameter is (`mixer = [1, 0, 0, 1, 0.5, 0.5]`) into a `hypha::Matrix<T>` (`rows`, `cols`,
  `values`, `at(row, col)`; `<hypha/config_matrix.h>`, included by `config.h`). A 0 for `rows` or
  `cols` takes that size from the length: `requiredMatrix<double>("mixer", 0, 6)` is any number of rows
  of 6. A length that does not fit throws `ParameterError`: `hypha: parameter 'mixer': expected 4 x 2 =
  8 elements, found 6`. A TOML list of lists (`[[1, 0], [0, 1]]`) is not read; write the flat list, as
  ROS does. With Eigen,
  `Eigen::Map<const Eigen::Matrix<double, -1, -1, Eigen::RowMajor>>(m.values.data(), m.rows, m.cols)`
  views it without a copy.
- Tables under a scope. `cfg.tables()` is a `std::vector<ConfigView>`, one per table directly under
  the scope, sorted by name; `key()` is its name. Where ROS reads a parameter namespace, a node reads
  its tables: `for (const auto& input : hypha::config("ports.inputs").tables()) {
  priority[input.key()] = input.required<int>("priority"); }`, so the tables are the list and a test
  file with other inputs works with no second list of names. A key that holds a value or list is no
  table, and a table with no key is not there. It reads nothing: a key the node does not read stays
  unread. It works in a list entry too (`sensor.tables()`). C ABI: `hypha_config_table_names(config,
  prefix, ...)`, names joined by `'\n'` (`abi.revision` 14).
- A required key that is set in another scope. A key written after a `[table]` header belongs to that
  table. When `required<T>()`, `requiredArray<T>()` or `list()` finds the key unset, but the file sets
  the same last name in other tables, the message names the nearest ones:
  `hypha: required parameter not set: max_queue_size (found in [height_filter])`, or `(found at the top
  level)` when a section's key is set at the top level. It reads nothing. C ABI: `hypha_config_key_hint(config,
  key, ...)` (`abi.revision` 24).
- Environment: any string value (list elements, `[log]` and `include` too) may hold `${NAME}`,
  expanded when its file is read. An unset or empty variable fails node creation: ``could not load TOML
  configuration `<file>` at `<key>`: environment variable `<NAME>` is unset`` (or `is empty`). `$NAME`
  stays literal. An empty variable does not switch off an optional port: its topic is refused.
- Port tables. A bare string names `[ports.inputs.<name>]` or `[ports.outputs.<name>]`, which hold
  `topic` (section 5.3); an input and an output may share a name. A plain entry `speed = "/odom_speed"`
  is `InvalidArgument`. A table may hold a key of the application's, such as each input's `priority`
  in a multiplexer; read it with `config("ports.inputs.<name>")`, so no second table names every input.
  A cycle input accepts such a key only if the application read it before `start()` (constructor or
  `setup()`; `started()` comes after), else `start()` fails as unknown key (section 5.4). Framework keys
  are never application keys: `silence_mss`, or `stagnation_ms` without `setAlive()`, is refused even
  when read. An output's table, or a subscriber's of an `ApplicationNode`, has no check at `start()`: a
  key never read there is an unread key (below).
- Reserved names: `node`, `ports` and `log` are the framework's: `node.name` (section 2), the port
  tables, and `[log]` (section 11), whose keys the parameter API does not return. The top-level keys
  `include` (below) and `unused` are not parameters either. Simulated time is `HYPHA_USE_SIM_TIME` only;
  a `use_sim_time` key is ordinary.
- Unread keys: `unreadKeys()` lists, sorted, the keys under a view that nothing read (`node.name`
  excluded; a list field as `list[index].field`). `runNode` exits 78 if one remains after `setup()` and
  cycle start; a custom `main()` checks `hypha::config().unreadKeys()` itself. The parameter file is
  the node's configuration: `hypha param dump <file>` reads it, and `~/introspection` holds no copy
  (#333).
- Keys set on purpose and not read (#119). Two ways keep a key out of `unreadKeys()` without
  deleting it; a typo beside them is still refused. Each is logged once at info with its reason.
  - In code, `cfg.ignore(keyOrPrefix, reason)` marks a key, table or list entry as read by a branch the
    code did not take (`config().ignore("model_params", "no TensorRT in this build")`). A key the file
    does not set is fine. An empty key or reason throws `ParameterError`.
  - In the file, a top-level `unused = ["pose_measurement.pose_measure_uncertainty_time"]` lists keys
    or tables a vendored file sets and this node does not read. Every file of a composition may list
    its own. An entry the composed file does not set (a typo) refuses the file at load, so the list
    cannot go stale.

  The check is in the C ABI layer (`hypha_config_ignore`; `hypha_config_unread_keys` leaves ignored
  keys out), so every SDK has it.
- Another TOML file: `hypha::ConfigFile file(path)` loads a TOML file with the parameter-file loader
  (`include`, `${NAME}`), apart from the node's configuration; `file.view(prefix)` reads it with every
  `ConfigView` reader. `path()` resolves against that file's directory, `unreadKeys()` lists its unread
  keys, and its reads are not node parameters. A missing or non-TOML file throws
  `ConfigError` (the loader logs the reason and line). Views borrow the file. C ABI:
  `hypha_config_create` and the configuration readers.
- An optional file name. `cfg.optionalPath(key)` is `path(key)`, or no value when `key` is not set;
  a set but empty key throws as `path()` does.
- Camera calibration (#265, #316). The companion `<hypha/camera_info.h>` reads a calibration into a
  `sensor_msgs::CameraInfo`, from a table of the parameter file or from its own file, both TOML with the
  keys of the ROS calibration file:

  ```toml
  image_width = 640
  image_height = 480
  camera_name = "narrow_stereo"           # optional
  distortion_model = "plumb_bob"
  distortion_coefficients = [-0.3635, 0.1619, -0.0001, 0.0003, 0.0]   # any length
  camera_matrix = [                       # 3 x 3, row-major (ROS's K)
      430.215, 0.0, 306.691,
      0.0, 430.532, 227.225,
      0.0, 0.0, 1.0,
  ]
  rectification_matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]   # 3 x 3 (R)
  projection_matrix = [432.0, 0.0, 306.0, 0.0, 0.0, 432.0, 227.0, 0.0, 0.0, 0.0, 1.0, 0.0]  # 3 x 4 (P)
  binning_x = 0                           # optional, 0 when absent
  binning_y = 0                           # optional, 0 when absent
  [roi]                                   # optional; each key optional, 0 or false
  x_offset = 0
  y_offset = 0
  height = 0
  width = 0
  do_rectify = false
  ```

  - A matrix is the flat row-major array (the `data` of the ROS file), checked against its shape.
  - In the node's own file the keys sit in `[camera_info]` (and `[camera_info.roi]`), read with
    `hypha::readCameraInfo(hypha::config("camera_info"))`. A file of its own, which `set_camera_info`
    may rewrite at run time, is `hypha::readCameraInfo(hypha::config().path("camera_info_url"),
    &cameraName)`. `readCameraInfoIfPresent(path)` returns no value when nothing is at `path`, so the
    camera runs uncalibrated as with `camera_info_manager` (the driver logs it), and
    `config().optionalPath("camera_info_url")` makes the key itself optional.
  - `hypha::writeCameraInfo(path, info, cameraName)` writes the same TOML (to `<path>.tmp`, renamed over
    `path`, creating missing directories) and refuses a calibration the reader would refuse; what it
    writes reads back equal. Reading uses the parameter-file loader through `ConfigFile`; the SDK holds
    no parser.
  - It is strict, like a bad parameter: a missing or unknown key (a typo, or the ROS `rows`/`cols`/`data`
    layout, which the message says to flatten), a size of 0, a non-finite number, an empty
    `distortion_model` or a matrix of the wrong length throws `ConfigError` naming the file or table and
    the key, so a bad calibration read in the constructor or `setup()` exits 78: `hypha: camera
    calibration 'left.toml': camera_matrix: expected 3 x 3 = 9 elements, found 8`.
  - The result's `header` is empty: the driver names the frame and stamps each message. The ROS
    calibration YAML is not read: convert it once by hand
    ([ros1-migration-guide.md](../ros1-migration-guide.md), the `camera_info_manager` row).
    `crates/hypha-cxx/companions/test/test_camera_info.cpp` tests it.
- Porting: a ROS 1 list parameter, with the fixed-size form:
  [ros1-migration-guide.md](../ros1-migration-guide/application-node.md#108-a-list-of-scalars-in-the-parameter-file).
- Without a bus: a `hypha::ConfigContext` serves `hypha::config()` in a test;
  `hypha param validate` checks a file.

### Composing files

`include = ["system.toml"]` at the top level merges files in the listed order; it is not a parameter. A
relative path in `include`, in `path(key)` or in a `[log]` sink resolves against the directory of the
file that wrote it. Tables merge key by key. The root file overrides its includes: its scalar or list
replaces the key at any depth, with one debug line `hypha: <key> from <root file> overrides <included
file>`. One file may appear in two branches with disjoint keys. Node creation fails with
`InvalidArgument`, naming file and key, for:

- a file that cannot be read, or an `include` that is not an array of strings;
- a scalar or list key set by two included files, or a key that changes kind between files (root file
  included);
- an include cycle, a chain deeper than 16, or more than 256 included files in one load (a file included
  twice counts twice).

Reference: `hypha/config.h`, `hypha/config_list.h` and `hypha/config_matrix.h`, which it includes.

### 9.1 Node introspection

`hypha::introspect()` returns the node as a `hypha_msgs::NodeIntrospection`: its identity and every
live endpoint, cycle and cycle input binding with its effective settings.
`hypha::nodeState()` returns the `hypha_msgs::NodeState` that `runNode` publishes on `~/state`. Its
`state` is `WAITING` while a required input never arrived, else `DEGRADED` while one is not ok or an
application check is at `ERROR` or `STALE` (`hypha::reportChecks`, section 2.7), else `INPUTS_USABLE`.

Each `CycleState` row carries the step-time distribution, in host monotonic nanoseconds: median, 90th
and 99th percentile of every step since commit (`step_p50_nanos`, `step_p90_nanos`, `step_p99_nanos`),
the same for the last 10 to 20 seconds with their longest (`recent_step_*`), and `last_step_nanos` and
`max_step_nanos`. A quantile is the upper edge of a bucket of a fixed histogram (16 buckets per power of
two): at most 1/16 above the true value, never below. `hypha topic delay <input> <output>` gives the
time from an input to an output instead ([tools.md](../tools.md)).

A program with its own `main()` publishes both itself. `hypha node` and `hypha top`
([tools.md](../tools.md)) show them. The fields are in
`crates/hypha_msgs/msg/hypha_msgs/NodeIntrospection.msg`, `NodeState.msg` and the row messages; row
rules and counters in `hypha/introspection.h`. C ABI: `hypha_node_introspect` and `hypha_node_state`
return `TooLarge` with the needed length.
