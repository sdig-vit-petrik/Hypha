# Command-line tools

hypha ships thirteen tools in one executable, `hypha <tool>`: `topic`, `top`, `node`, `doctor`, `record`,
`play`, `convert`, `intercept`, `foxglove`, `launch`, `param`, `clean` and `load`.
`hypha --help` lists them, and `--help` on a tool gives its exact options: the binary is the
authority on its flags, and this page is a map.

- Short names: `hy` is `hypha` (`hy play --input run.mcap`), and each tool has a link
  `hy<tool>`: `hytopic`, `hytop`, `hynode`, `hydoctor`, `hyrecord`, `hyplay`, `hyconvert`,
  `hyintercept`, `hyfoxglove`, `hylaunch`, `hyparam`, `hyclean`, `hyload`. The install makes them;
  the old names `hypha_<tool>` are gone. Messages say `hypha play: ...` whatever name started the
  tool. In CMake, `hypha::<tool>` (`hypha::topic`, ...) runs a tool's link. `hypha_ros_bridge`,
  `hypha_msggen` and the fieldbus bridges ([gateway.md](gateway.md)) are separate executables.
- Bus nodes: the tools join the bus through the framework, never around it. `hypha convert` and
  `hypha param` work on files and do not join; `hypha clean` removes a domain's resources without
  joining.
- Names: `hypha top`, `topic`, `node` and `record` without `--sync` join as CLI tool
  nodes, `_hyphacli_<tool>`: any number may run in one domain, `hypha top` does not list them, and
  the next node that starts reclaims a dead one. `hypha play`, `hypha record --sync`,
  `hypha intercept` and `hypha foxglove` use a name of their own, so a second one with the same name
  in a domain is refused.
- Build. `./build.sh` puts `hypha` in `target/release/`; the build tree links `hy` and the
  `hy<tool>` names to it in `build/apps/tool-links/`.
- Colours: `hypha top`, the `hypha launch` tmux session and the `hypha play` progress line share
  one palette, Mycelium (`apps/hypha_tools/src/theme.rs`). It needs a truecolor terminal and no
  special font. State shows in form as well as colour (`✗`, `[PAUSED]`), so each view reads without
  colour.

## Parts

| File | Holds |
|---|---|
| [observing the bus](tools/observing.md) | Observing the bus |
| [recording and replay](tools/recording.md) | Recording and replay |
| [running a system](tools/running.md) | Running a system |
| [testing and measuring](tools/testing-and-measuring.md) | Testing communication; Measuring the framework |
| [bridging](tools/bridging.md) | Bridging |
| [diagnostics](tools/diagnostics.md) | Diagnostics for technicians: the health and load of every node, and the fault memory |
