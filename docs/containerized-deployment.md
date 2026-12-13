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
- A publisher whose base chunk (its latch and loans) does not fit into the free space of
  `/dev/shm` is refused; a subscriber whose queue does not fit waits (§3).
- The same hypha build. Every topic has one stream shape, so containers start in any order.
  A different build refuses the stream layout with `Backend` (status 6), and the log names the
  segment: processes of abi.revision 44 (`HYCTL002`) and 46 (`HYCTL005`) cannot share a domain,
  and a mixed domain needs `hypha clean` with every process stopped ("Resetting the bus", §4).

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

`hypha-shm` holds the chunks of each publisher's port (`architecture/shm-transport.md` §6.1): a
base chunk of its latch and loans, one chunk of each current subscriber's queue plus 2 borrowed
samples, and one region of each admitted subscriber (8 KiB on 4 KiB pages). Count one more queue
of the largest subscriber per publisher for the cache: a publisher keeps at most one chunk whose
subscriber left (beyond those a waiting subscriber can take), for 10 s, unless a join or a growth
needs its room. Each slot is the size of the topic's payload limit and 56 B of
frame header, rounded up to 8 B. 16 subscribers with the default queue of 32 give 16 × (32 + 2) + 1
+ 2 = 547 slots. The table is for the 547 slots:

| Payload limit of the topic | Slot chunks, about |
|---|---|
| 8 B (`/clock`, exact for a fixed-size message) | 0.04 MB |
| 256 B | 0.2 MB |
| 64 KiB | 36 MB |
| 1 MiB | 574 MB |

`hypha topic pool` prints the exact bytes a port maps and reserves, page rounding included.

- **Each chunk is reserved whole when it is made.** The base chunk at the publisher's creation;
  a subscriber's queue when the publisher admits it, at its next loan or the next housekeeping of
  its node's `WaitSet` (once a second). An idle subscriber therefore holds its whole queue. A
  subscriber that leaves gives its chunk back 10 s later. No write can fail, so no node dies of
  SIGBUS.
- **A full volume stops a join, never a send.** A publisher whose base chunk finds no room is
  refused with `ResourceLimit` and a line that names the stream. A subscriber whose queue finds no
  room waits: every subscriber already admitted keeps every frame, the publisher logs `the
  publisher cannot admit subscriber slot <j>: the shared memory file system, or the memory limit of
  the publisher's control group, has no room: …`, at most once a minute, with the bytes each waiting
  queue needs, and tries again after 1, 2, 4, 8, 16, then every 32 s. A queue larger than the whole
  volume or the memory limit can never fit: the line says so, and it is tried again only when a
  subscriber joins or leaves. The subscriber logs once after 2 s and reports it in
  `waitingPublishers`; `hypha topic list -v` shows `(n waiting)`.
- **A memory limit counts the volume's pages.** A tmpfs page counts against the memory control
  group (`mem_limit`, cgroup v1 or v2) of the process that reserves it. Past the limit the kernel
  does not refuse the reservation: the group's OOM killer ends a process of the group, which need
  not be the one that reserved. Before each reservation a publisher reads its own group and every
  ancestor with a limit, and refuses a file that does not fit each of them with that group's
  margin, an eighth of its limit, at most 16 MiB, as a full volume (`NoSpace`): `a file of <n>
  bytes does not fit the memory limit of <m> bytes of control group <dir> …`. A group's headroom
  is its limit less its working set as the kubelet counts it: the charged memory less the inactive
  file cache, so a container that logs or records to disk is not refused for that cache. A
  process with no limit, or no readable group, is not checked.
- **The check sees one moment.** A reservation is permanent; a process of the group whose memory
  grows later can still pass the limit, and the group's OOM killer then picks a process of the
  group (measured: the growing process, not the hypha node). Size the limit for the peak of every
  process in the container. Under over-demand the room goes to the port that reserves first, so a
  topic can wait while others are admitted, and a refused join may wait for another port's cached
  queue to expire (about 10 s and its back-off).
- **Reservations of one domain take turns.** The check and the reservation hold the domain's
  reservation lock (`reserve.lock` in the domain directory), so two processes of one group never
  both pass the check for room only one of them has. A send never waits for it: a loan tries it
  once and leaves its joins due; the node's housekeeping waits at most about 100 ms, a publisher's
  creation about 2 s. While another node holds it the publisher logs `another node of the domain
  is reserving shared memory; trying again`, never "no room", and nothing backs off. Processes
  of different domains in one container are not serialized: give each domain its own volume and
  limit, or leave room for both.
- At creation a publisher whose port for its current subscribers exceeds the free space logs `a
  full publisher pool needs <n> bytes …; /dev/shm has <f> bytes free`. It is a warning: size the
  volume, or lower the topic's payload limit (`hypha::maxPayloadDynamic(bytes)`) or its
  subscribers' queues (`hypha::queueSize(n)`).
- Growable publishers (a variable-size message without `maxPayloadDynamic`) start with small
  slots. A larger loan adds a chunk of slots of the next power of two for the latch, the loans and
  each subscriber's queue; the loan fails with `ResourceLimit` when they do not fit. hypha's own
  `~/state` is bounded to 64 KiB. A larger message is refused (`TooLarge`), not grown
  (`docs/cpp-api/qos.md` §7.1).
- Mappings: each port is up to 128 slot chunks and up to 64 region files, one per admitted
  subscriber. A publisher maps all of them;
  a subscriber maps its region and each chunk its frames came from. A host with many topics and
  endpoints can reach `vm.max_map_count` (65530 by default): 300 topics with 5 endpoints each take
  about 6,300 mappings. A mapping the kernel refuses fails the growth or the receive with
  `ResourceLimit`, logged; raise `vm.max_map_count` on such a host.
- The `size=` of a tmpfs volume is a cap, not a reservation.
- Memory limits: a tmpfs page counts against the memory limit (`mem_limit`)
  of the container whose process reserved it. That is the publisher, for its
  chunks. Include all of its ports in that limit.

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
maps the slot chunks of a publisher read-only in every subscriber, so another
hypha node cannot make such a change. But nothing locks the files: any process
with the domain's UID, or root, can open a chunk for writing. One UID is one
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
| `the publisher cannot admit subscriber slot <j>: the shared memory file system, or the memory limit …, has no room`, with `cannot reserve <n> bytes of /dev/shm` or `does not fit the memory limit of <m> bytes` (`ResourceLimit`) | `hypha-shm` is full, or the publisher's container is at its memory limit | enlarge `size=` or `mem_limit`, or lower the topic's payload limit or its subscribers' queues; a waiting subscriber is admitted at the next try |
| `a file of <n> bytes can never fit …` | one subscriber's queue is larger than the whole volume or the memory limit | lower that subscriber's queue or the topic's payload limit; it is tried again when a subscriber joins or leaves |
| `topic '<t>': a queue of <n> samples is refused` (`InvalidArgument`) | a subscriber asks for a queue deeper than 256 | use a depth of 1 to 256, or 0 for the default 32 |
| `topic '<t>' holds the 64 subscribers a topic admits` (`ResourceLimit`) | the stream has 64 subscribers | close a subscriber; tools and bridges count too |
| `topic '<t>' refused a frame: CRC mismatch` | something writes into `hypha-shm` | see §5 |
| `refuses loans although this publisher is below its loan limit` | the publisher's pool is exhausted or corrupted | restart that node |
| `another hypha build or a stale domain made it (run hypha clean …)` | containers run different hypha builds, or a chunk is damaged | use one hypha build in all containers; reset the bus (§4) |
| `another process held the registry lock of … for … ms` | a node stopped while it held the domain's registry lock | find the stopped process; otherwise reset the bus (§4) |

## 7. Setups that do not work across projects

- `tmpfs:`, `--tmpfs` or `shm_size:` on each service. Every container gets
  its own private tmpfs, so nothing is shared.
- `ipc: shareable` with `ipc: container:<x>`. This shares `/dev/shm`
  through one container's IPC namespace. Every other project then depends on
  that container.
- The host's `/dev/shm` as a bind mount. This works, but it exposes the bus to
  every host process with the UID. Prefer the tmpfs volume.
