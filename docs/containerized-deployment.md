# Containerized deployment

How to run a hypha system with its nodes in Docker containers, split over
several Compose projects that are started, stopped and updated independently.

## 1. What the containers share

A container runs Linux, so hypha's transport there is `hypha_shm`: shared memory on
one host ([architecture/shm-transport.md](architecture/shm-transport.md)). One directory makes up the bus, and every
container of a system mounts it:

| Path in the container | Holds | Shared as |
|---|---|---|
| `/dev/shm` | one directory per domain, `hypha-<domain>/`: the message payloads, the stream and node registry, and the bell files that wake subscribers | Docker tmpfs volume `hypha-shm` |

Nothing else is shared. The containers need no common network, no `ports:`,
and no shared PID or IPC namespace. The volume is a Docker-managed tmpfs
volume: it lives in kernel memory, has its own size limit, and is not the
host's `/dev/shm`.

Every container of one system also has:

- The same numeric `user:` (UID and GID). `hypha_shm` creates its files
  `0600`, so a process of another UID cannot open them.
- The same `HYPHA_DOMAIN`: a domain is one system. Processes in different
  domains do not see each other, even on the same volume.
- `HYPHA_BOUNDED_MEMORY=1` for a fixed shared-memory budget. In a bounded
  deployment a publisher without a payload limit is refused (`ResourceLimit`). `0` or
  no variable leaves it off; any other value is refused. In every deployment a
  publisher whose segment does not fit into the free space of `/dev/shm` is refused.
- The same service policies. A topic's creator declares its policy (`HyphaQos`, from the
  C ABI or the SDK that wraps it); an opener that declares a different policy is refused with
  `QosMismatch`. A process that publishes a topic without declaring one gives it hypha's
  `default` policy when no process has opened it. A subscriber that declares nothing never
  creates a topic (a framework topic excepted): it waits until a publisher opens it.
- The same hypha build. The first endpoint of a topic fixes the stream
  layout, and a different build refuses to open it.

## 2. Example: three Compose projects

```text
deploy/
├── bus/compose.yaml          owns the volume; brought up first
├── producers/compose.yaml    sensor nodes
└── consumers/compose.yaml    planning and control nodes
```

### `bus/compose.yaml`

The bus project creates the volume and keeps it mounted. Its only service
holds the mount, so the bus keeps its contents while every node project is
restarted.

```yaml
name: robot-bus

services:
  holder:
    image: busybox
    command: ["sleep", "infinity"]
    init: true
    restart: unless-stopped
    volumes:
      - shm:/dev/shm

volumes:
  shm:
    name: hypha-shm
    driver: local
    driver_opts: { type: tmpfs, device: tmpfs, o: "size=2g,mode=1777" }
```

### `producers/compose.yaml`

```yaml
name: robot-producers

x-hypha: &hypha
  image: registry.example/robot-nodes:1.4.2   # the same hypha build everywhere
  init: true
  user: "1000:1000"                           # the same UID/GID everywhere
  restart: unless-stopped
  stop_grace_period: 5s
  environment:
    HYPHA_DOMAIN: robot                       # the same domain everywhere
  volumes:
    - hypha-shm:/dev/shm

services:
  camera:
    <<: *hypha
    command: ["camera_node", "/etc/robot/camera.toml"]
  lidar:
    <<: *hypha
    command: ["lidar_node", "/etc/robot/lidar.toml"]

volumes:
  hypha-shm: { external: true }
```

### `consumers/compose.yaml`

Identical in its shared part; only the services differ.

```yaml
name: robot-consumers

x-hypha: &hypha
  image: registry.example/robot-nodes:1.4.2
  init: true
  user: "1000:1000"
  restart: unless-stopped
  stop_grace_period: 5s
  environment:
    HYPHA_DOMAIN: robot
  volumes:
    - hypha-shm:/dev/shm

services:
  planner:
    <<: *hypha
    command: ["planner_node", "/etc/robot/planner.toml"]

volumes:
  hypha-shm: { external: true }
```

### Running it

```sh
docker compose -f bus/compose.yaml up -d          # once; creates hypha-shm
docker compose -f producers/compose.yaml up -d
docker compose -f consumers/compose.yaml up -d

docker compose -f consumers/compose.yaml down     # the producers keep running
docker compose -f consumers/compose.yaml up -d    # the consumers rejoin
```

The node projects can start in any order. A subscriber that starts before its
publisher waits for it, and a latched topic hands its last sample to a
subscriber that joins later.

Without the bus project, create the volume once by hand and keep the
`external: true` declaration:

```sh
docker volume create --driver local --opt type=tmpfs --opt device=tmpfs \
  --opt o=size=2g,mode=1777 hypha-shm
```

## 3. Sizing the volume

`hypha-shm` holds one data segment per publisher. A segment has slots for every
subscriber's queue, each of 2 borrowed samples, plus history and loans, each slot the
size of the topic's payload limit and 56 B of frame header, rounded up to 8 B. The `default` policy (8
publishers, 16 subscribers, depth 32) gives 16 × (32 + 2) + 1 + 2 = 547 slots, so a topic
bounded to 64 KiB needs about 36 MB. The framework topics (`/clock`, `/clock_progress`, 32 subscribers,
depth 32) give 1091 slots. The table is for the 1091 slots:

| Payload limit of the topic | Segment, at most |
|---|---|
| 8 B (`/clock`, exact for a fixed-size message) | 0.07 MB |
| 256 B | 0.3 MB |
| 64 KiB | 72 MB |
| 1 MiB | 1.1 GB |

A segment is sparse. A publisher reserves a slot (`posix_fallocate`)
the first time it uses it, and uses the lowest free slot first. So a topic costs the slots
its subscribers hold at once, not the table's size. The nav2d system of the playground
(12 nodes, 73 streams) uses 9 MB of /dev/shm; with each pool reserved whole it used 925 MiB.

- **A full volume fails the loan, not the node.** A loan that needs a slot not used
  before fails with `ResourceLimit` when `/dev/shm` has no room, and logs `cannot reserve
  slot <n> of <b> bytes in /dev/shm`. No write can fail, so no node dies of SIGBUS.
- At creation a publisher whose full pool exceeds the free space logs `a full publisher
  pool needs <n> bytes …; /dev/shm has <f> bytes free`. It is a warning: size the volume
  for the slots in use, or lower the topic's payload limit
  (`hypha::maxPayloadDynamic(bytes)`) or the limits of its policy (`hypha::Qos`).
- Growable publishers (a variable-size message without `maxPayloadDynamic`) start with
  small slots. A larger loan replaces the segment with one of twice the slot size; the
  loan fails with `ResourceLimit` when that segment does not fit. A bounded deployment
  (`HYPHA_BOUNDED_MEMORY=1`) refuses them. hypha's own topics are bounded, so every node
  starts there: per publisher, `~/state` takes 1.2 MB (64 KiB, 18 slots) and `/tf` and
  `/tf_static` 19.6 MB (16 KiB, 1193 slots). A larger message is refused (`TooLarge`), not grown
  (`docs/cpp-api/qos.md` §7.1).
- The `size=` of a tmpfs volume is a cap, not a reservation.
- Memory limits: a tmpfs page counts against the memory limit (`mem_limit`)
  of the container whose process reserved it. That is the publisher, for its
  segments. Include all of its segments in that limit.

## 4. Lifecycle

### Crashes and restarts

A node that crashes or is killed leaves its files on the volume. The next node
start in the domain removes the resources of nodes whose process is gone: the
kernel releases a dead process's lock on its node file. A restarted container
rejoins without cleanup. `restart: unless-stopped` is enough.

`docker stop` sends SIGTERM. The C++ SDK stops the node's run loop and releases
its endpoints. `init: true` forwards the signal and reaps child processes.

### Updating a project

You can stop, pull and restart one node project while the others run, as long
as the new image carries the same hypha build. To change the hypha version,
stop every project of the domain and reset the volume (§4) first.

### Host reboot, or a restart of Docker

A tmpfs volume keeps its **definition** across reboots, but not its
contents. The contents exist while at least one container mounts the
volume, and vanish when the last one unmounts it.

After a reboot:

1. The Docker daemon starts the containers whose restart policy is `always` or
   `unless-stopped`. `unless-stopped` skips a container that was stopped by
   hand before the reboot.
2. The first container that mounts `hypha-shm` gets a new, empty tmpfs. The
   volume is still defined, so the `external: true` projects find it.
3. The nodes start on an empty bus, in whatever order Docker starts them. This
   is the same as a first start, and no stale state from before the reboot can
   exist.

Nothing is needed at boot beyond the restart policies. The bus project's
`holder` is not needed for a reboot either. It only keeps the bus contents when
every node project is down at the same time.

Docker Desktop (macOS, Windows) runs the volume and the containers inside its
Linux VM, so they use `hypha_shm` too. Quitting Docker Desktop is a reboot in this
sense.

### Resetting the bus

Stop every project of the domain, including the bus project, then remove and
recreate the volume:

```sh
docker compose -f consumers/compose.yaml down
docker compose -f producers/compose.yaml down
docker compose -f bus/compose.yaml down
docker volume rm hypha-shm
docker compose -f bus/compose.yaml up -d
```

This is the container equivalent of `./clean-shm.sh`.

## 5. Security

Any process that can write to `hypha-shm` can change a sample:

- before its publisher seals it. The frame CRC then certifies the changed
  bytes.
- after a subscriber validated it, while the application reads it in place.
  Delivery is zero-copy.

The frame CRC detects neither change (`docs/architecture.md` §3.4). `hypha_shm`
maps the payload of a publisher's segment read-only in every subscriber, so another
hypha node cannot make such a change. But nothing locks the files: any process
with the domain's UID, or root, can open a segment for writing. One UID is one
trust domain, and the CRC catches faults, not a deliberate writer, who simply
recomputes it. Access control is the defence:

- Mount `hypha-shm` only into hypha containers.
- Run them under one dedicated UID that no other container or host process
  uses.
- Do not mount the host's `/dev/shm` into the containers.
- An application that needs end-to-end protection against a faulty writer
  checksums its own payload.

## 6. When it does not work

Every node logs to its container's stderr (`docker compose logs <service>`).

| Message or symptom | Cause | Fix |
|---|---|---|
| `hypha_shm: cannot open the registry lock: Permission denied (os error 13)` at node creation | a container runs with another `user:` | give every container of the domain the same numeric `user:` |
| `no publisher connected to topic '<t>' in domain '<d>' after <n> ms` | the publisher is not running, runs in another domain, is on another `hypha-shm`, or sends another type or version of the type (another MD5) | check `HYPHA_DOMAIN` and that every container mounts the same `hypha-shm`; `hypha topic list -v` shows the types and MD5s published on the topic |
| `<n> topics of another hypha build are in this domain: they are not visible to this build` | containers run hypha builds from before and after the streams of #209 | use one hypha build in all containers; reset the bus |
| `cannot reserve slot <n> of <b> bytes in /dev/shm` or `cannot reserve <n> bytes of shared memory` (`ResourceLimit`) | `hypha-shm` is full | enlarge `size=`, or lower the topic's payload limit or its policy |
| `depth <d> exceeds the <n> the stream's QoS policy allows` | a subscriber asks for a queue deeper than the topic's policy allows | use depth 0 (the stream's depth) or at most `<n>`; a deeper queue needs a creator that declares a deeper policy |
| `topic '<t>' refused a frame: CRC mismatch` | something writes into `hypha-shm` | see §5 |
| `refuses loans although this publisher is below its loan limit` | the publisher's pool is exhausted or corrupted | restart that node |
| `another hypha build or a stale domain made it (run hypha clean …)` | containers run different hypha builds, or a segment is damaged | use one hypha build in all containers; reset the bus (§4) |
| `another process held the registry lock of … for … ms` | a node stopped while it held the domain's registry lock | find the stopped process; otherwise reset the bus (§4) |

## 7. Setups that do not work across projects

- `tmpfs:`, `--tmpfs` or `shm_size:` on each service. Every container gets
  its own private tmpfs, so nothing is shared.
- `ipc: shareable` with `ipc: container:<x>`. This shares `/dev/shm`
  through one container's IPC namespace. Every other project then depends on
  that container.
- The host's `/dev/shm` as a bind mount. This works, but it exposes the bus to
  every host process with the UID. Prefer the tmpfs volume.
