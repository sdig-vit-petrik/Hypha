# Applications

The programs that ship beside the hypha SDK:

| Directory | What it is |
|---|---|
| `apps/hypha_tools` | The `hypha` command: introspection, recording, replay, launch, load and the Foxglove adapter ([tools.md](../docs/tools.md)) |
| `apps/hypha_ros_bridge` | The ROS 1 Noetic bridge ([its README](hypha_ros_bridge/README.md)) |

They are members of the repository's Cargo workspace and use only the Rust SDK,
`hypha_node::sdk` (`scripts/check-deps.sh` enforces it), so they always build against the runtime
of the same commit. They link that runtime statically and need no `libhypha_ffi` at run time; the
C++ SDK and its applications do.

## Build and install

`./build.sh` in the repository root builds the library and the applications, and `./test.sh rust`
runs their tests. To build only the applications:

```sh
cargo build -p hypha_tools -p hypha_ros_bridge --release --locked
```

The CMake option `HYPHA_BUILD_APPS` (default `ON`) builds the tools with the SDK and installs them
to `bin/`, as does the CMake `apps` component. `./install.sh` installs them too:

```sh
./install.sh                    # /usr/local; builds as this user, sudo only to install
./install.sh ~/.local           # ~/.local/bin
```

No application image is published.
