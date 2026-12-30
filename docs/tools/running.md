# Command-line tools: running a system

Part of [Command-line tools](../tools.md).

## Running a system

### `hypha launch` — run a set of nodes in one tmux session

```text
hypha launch up     <file.toml> [--session <name>] [--attach]
hypha launch attach <file.toml> [--session <name>]
hypha launch down   <file.toml> [--session <name>]
```

`up` starts each unit in its own window of a detached tmux session, so every node's output is in one
place. An operator connects over SSH, runs `hypha launch attach fleet.toml`, and moves between windows
with `Ctrl-b n` and `Ctrl-b p`, or `Ctrl-b w` for a list. `Ctrl-b d` detaches and leaves the fleet
running. `down` stops every unit and removes the session.

- Status line: `hypha` and the session name on the left, host and time on the right, one entry per
  unit, in the Mycelium palette. A unit whose process ended for good shows in the error colour with `✗`.
  These options apply to this session and its windows only; the user's tmux configuration is untouched.
- Session name: the file name without its extension (`fleet.toml` gives `fleet`), or `--session`.
  Names hold only ASCII letters, digits, `_` and `-`. `up` refuses a session that exists. `attach` and
  `down` use the file name only and do not read the file.
- At boot, start the fleet from the target's init script: `hypha launch up /etc/hypha/fleet.toml`.
- tmux 3.0 or newer is required; there is no mode without tmux.

#### Units file

```toml
[session]
historyLimit = 10000        # scrollback lines per window, 100..1000000

[[units]]
name = "planner"            # also the window name
exec = "/opt/hypha/bin/planner"
args = ["--rate", "50"]
workingDirectory = "/var/lib/hypha"  # default: the directory of `up`
restart = "on-failure"      # no (default), on-failure, always
restartDelaySeconds = 1.0   # finite, 0 or more: the first delay, doubled up to 30 s
after = ["lidar"]           # window and start order only; no readiness check

[units.env]
HYPHA_MLOCK = "1"
```

Scheduling keys (#369) let a unit run before or after the other load of the machine, with no change
to the node. The supervisor sets them in the node's process before it runs:

```toml
[[units]]
name = "controller"
exec = "/opt/hypha/bin/controller"
nice = -5              # -20 (first) to 19 (last); setpriority
scheduler = "fifo"     # Linux: "other", "fifo" or "rr"; sched_setscheduler
priority = 20          # 1..99, with "fifo" or "rr" only
cpus = [2, 3]          # Linux: the CPUs it may run on; sched_setaffinity
```

- A key the platform does not have is refused at `up` with its name: `scheduler`, `priority` and
  `cpus` off Linux. `qos` is refused everywhere for now, because macOS refuses a QoS class set in the
  child before it runs.
- Lowering a unit (`nice` above 0) needs nothing. Raising one (`nice` below 0, `fifo`, `rr`) needs the
  privilege (root, or `CAP_SYS_NICE` on Linux).
- A refused setting, or a CPU the system does not have, ends the unit with exit 78, the configuration
  class, and it is not restarted:
  `[hypha launch] 'controller' cannot run with its nice, scheduler or cpus: Permission denied ...`.
  With scheduling keys set, an `exec` the system refuses to run (`EACCES`) is reported the same way.
- Page-locking a node's memory (`mlockall`) runs in the node's own process and is not a unit key: set
  `HYPHA_MLOCK=1` in `[units.env]`. Node creation then locks the memory now and in the future. A refusal
  (`EPERM` without `CAP_IPC_LOCK`, `ENOMEM` past `RLIMIT_MEMLOCK`) logs the system's error and fails node
  creation: `runNode` exits 70, like any refused creation, and the supervisor restarts the unit. A page is locked when it is first touched. The
  limit is counted on the whole mapping, so it must hold the process's baseline, the publisher row of
  every port it owns and the subscriber row of every port it reads (`hypha topic pool`). A subscriber
  that cannot map a chunk fails its receive with `ResourceLimit` and tries again each second. An owning receive returns it. A drain of a callback subscription, a cycle
  input or a framework input ends as on an empty queue and logs the failure once at ERROR, again after
  a receive that did not fail.

A unit may not be named `hypha_launch_setup`: `up` uses that window while it builds the session. Every
unit starts in the directory of the `up` command and with its environment (also when a tmux server
already runs), plus its own `[units.env]`. `TMUX` and `TMUX_PANE` are left out, and a variable that is
not UTF-8 fails `up`. `workingDirectory` names another directory; a relative one counts from that of
`up`, and `${VAR}` in it is not expanded.

A `[units.env]` value may name a variable of that environment (#407):

```toml
[units.env]
HYPHA_OPEN_LOOP = "${AUTOWARE_EKF_OPEN_LOOP:-0}"
```

- `${VAR}` is the variable's value. `${VAR:-default}` is the default when the variable is unset or
  empty.
- `$$` is one `$`. Any other `$` stays as written, `$VAR` without braces included.
- A `${VAR}` with no default whose variable is unset or empty fails `up`, naming the unit and the key.
  So does a `${` with no `}` or with no variable name.
- `exec` and `args` are not expanded. A `/bin/sh -c` unit expands its own command.

#### What runs in a window

Each window runs `hypha launch unit <file> <name>`, a supervisor for one unit. At startup each unit
waits at a tmux barrier until its window has `remain-on-exit`, then runs the supervisor; this avoids
replacing a live pane's PTY on macOS and keeps even immediate failures visible. The node writes straight
to the window, so its scrollback holds all runs.

- Exit lines: on each exit the supervisor prints one line, for example `[hypha launch] 'planner'
  killed by SIGSEGV; restarting in 1.0 s (attempt 3)`. A unit that ends for good keeps its window, and
  tmux shows its exit status. A unit that cannot start reports exit code 127 and follows its restart
  policy.
- Back-off: the delay starts at `restartDelaySeconds` and doubles per restart up to 30 s (a first
  delay above 30 s stays). A run of at least 60 s (host monotonic time) resets delay and count. After 10
  restarts with no 60 s run the supervisor prints `[hypha launch] '<name>' gave up after 10 restarts with
  no 60 s run` and exits with the node's last exit code, so a node that keeps dying after 59 s is given up
  too. With `restartDelaySeconds = 0` the 10 restarts happen at once.

The node's exit code decides before the restart policy does:

| Exit | Meaning | `hypha launch` |
|---|---|---|
| 0 | clean stop | restarted only under `always`, counted |
| 78 | configuration refused at start | never restarted, under any policy; `hypha launch unit` exits 78 |
| 70, other, signal | runtime failure | restarted under `on-failure` and `always`, counted |

A systemd unit that runs a node directly gets the same rules with `RestartPreventExitStatus=78`.
Example units: [examples/systemd](../../examples/systemd/README.md).
A backward `/clock` ends no process: `runNode` builds the node again in place. The library picks the
code for a C++ and a Rust node alike (`hypha_lifecycle_end`, [calls.md](../interface-specification/calls.md)).
The gateway (`bus_udp_bridge` and `hypha::gateway`, [gateway.md](../gateway.md)) builds itself again
in place and exits with the same codes, 2 for wrong arguments. `hypha_ros_bridge` gives 2 for a
malformed command line, 78 for an empty master URI or node name and 70 for any failure of a run.
It cannot rebuild its ROS node and threads in place, so a backward `/clock` ends it with 70 and the
supervisor starts it again.

Signals: each node runs in its own process group, so `Ctrl-c` in a window reaches only the
supervisor, which stops that unit without a restart. SIGTERM, SIGINT and SIGHUP to the supervisor send one
SIGTERM to the node's process group (the node and its children), then SIGKILL after 5 s. `down` sends
SIGTERM to every supervisor, waits up to 10 s, SIGKILLs a supervisor still alive, then removes the
session.

On Linux a node gets SIGTERM when its supervisor dies, even by SIGKILL (for example from the OOM killer);
its children get nothing then, and a node that ignores SIGTERM survives. The supervisor watches the node
through a pidfd and reaps it only after its last signal, so a signal never reaches a reused process id.
macOS has neither: a supervisor killed by SIGKILL leaves its node running.

#### Limits

- The fleet depends on the tmux server. If it stops, every window gets SIGHUP and every node stops.
  `tmux kill-session` does the same, without `down`'s ordered stop.
- Log output can block a node. A node writes to a terminal, and one tmux thread reads all windows. A
  node that logs faster than tmux reads blocks in `write()`. A slow attached client does not cause this.
  Do not log at a high rate on a hot path.
- C and C++ stdio is line-buffered on a terminal, so a `printf`-heavy node makes more write calls
  than with a pipe or file.
- Scrollback uses memory per window. Set `historyLimit` for the target's RAM.
- A node that calls `setsid` or `setpgid` leaves its process group, and the supervisor's group
  signals miss it.
- A node does not own the terminal. It runs in a background process group of its window and gets no
  keys: a terminal read stops it with SIGTTIN, or fails with `EIO` if it ignores or blocks that signal.
  Output is unaffected. `hypha play` as a unit takes no keys and prints plain lines.

#### Measured cost

macOS 26.6, Apple M1 Pro (10 cores), tmux 3.4, debug build of `hypha launch`, 20 `fluid_particle` nodes
(`--count 20 --seed 1`). CPU is the CPU time used in a 15 s window, as a percentage of one core. The rate
is the last `hypha topic hz /fluid/p/0` report.

| Run | Particle CPU (sum) | `hypha launch unit` CPU / RSS (sum) | tmux server CPU / RSS | `/fluid/p/0` rate |
|---|---|---|---|---|
| Direct, no tmux | 15.1 % | — | — | 19.998 Hz |
| `hypha launch up` | 15.3 % | 0.0 % / 49.9 MB | 0.0 % / 3.9 MB | 20.003 Hz |
| `hypha launch up` + one unit running `yes` | 4.7 % | 0.0 % / 38.1 MB | 99.5 % / 23.5 MB | 20.013 Hz |

- Against the direct run, `hypha launch up` changed particle CPU by 0.2 percentage points and the rate by
  0.005 Hz. The supervisors used no measurable CPU. The cost is 49.9 MB of supervisor memory and 3.9 MB
  for the tmux server.
- With a unit that writes lines without limit, the tmux server used 99.5 % of one core and `yes` only
  5.9 %: the writer was mostly blocked in `write()`. The particles do not log, and their rate stayed at
  20.0 Hz. Particle CPU was 4.7 %; this measurement does not show why it is lower.
- `fluid_particle` does not exit on SIGTERM, so `hypha launch down` took 5 s, the supervisor grace
  period, and the supervisors stopped the particles with SIGKILL.

### `hypha param` — inspect a configuration file

```text
hypha param dump <file>                every scalar key=value pair, sorted
hypha param get <file> <key>           one value, or exit 1 if absent
hypha param validate <file>            prints "<file>: valid", or the refusal and exit 1
```

All three load the file as a node does: its `include` files, `${NAME}` references, relative paths, and
the refusal of a key two files set. A file `validate` accepts is one a node can load; a refusal prints the
node's message after `hypha param: `. Whether the node reads every key is checked only when it starts.
The tool does not touch the bus or write the file: edit it by hand, so comments and key order stay. There
is no live parameter server; parameters are read at node start-up.

### `hypha clean` — remove the shared memory of domains nobody uses

```text
hypha clean --domain <prefix>   every domain whose name starts with <prefix>
hypha clean                     the domain of HYPHA_DOMAIN, the domain "none" when unset
```

A process that ends without cleanup (a crash, a kill) leaves its domain's resources behind, and
a segment made by another hypha build or with other limits fails the next open
(`docs/engineering-traps.md`). `hypha clean` removes every resource of a domain nobody uses. A domain
is one directory, `/dev/shm/hypha` for the domain "none" and `/dev/shm/hypha-<domain>` for
another (under `/tmp` on macOS), and `hypha clean` removes it whole. `./clean-shm.sh` removes
the domains of the whole host. It kills nothing.

- What keeps a domain. A live node: the lock a live process holds on its node file, which the kernel
  releases when the process ends. A node of another user, or one with inconsistent files, also keeps
  its domain. Under `--domain`, a domain is also kept while its run lives: the process whose id
  follows the prefix in the name, so a test domain `t_<pid>_<n>` stays between the tests of a running
  suite.
- Blind spots: a process that holds a resource without a node of the domain is not seen. A node in the
  middle of its start is not yet listed, so cleaning a starting domain can remove what that node just
  made.
- `hypha clean` without `--domain` never touches another domain, even one whose name starts with this
  one.

It prints a line per domain removed (with its resource count), per domain kept and why, and per resource
it could not remove, then a summary:

```text
hypha clean: removed domain t_4711_3 (21 resources)
hypha clean: kept domain t_5120_1: node sensor_driver of pid 5133 is alive
hypha clean: of the domains under 't_', removed 1, kept 1, failed 0
```

Exit codes: 0 when nothing removable is left (every covered domain removed, or nothing to remove), 2 when
it kept a domain in use (it may have removed others), 1 on a failure (a refused command line, a resource
it could not read or remove). The printed lines tell a removal from nothing to remove. A caller decides
what a kept domain means: `test.sh` and `examples/check.sh` accept 2, since a kept test domain belongs to
another live run, and fail on 1.

To wipe every domain of the host and kill the processes that still hold a resource, the repository keeps
`./clean-shm.sh [--force]`, which needs `lsof`.
